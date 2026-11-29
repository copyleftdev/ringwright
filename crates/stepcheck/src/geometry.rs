//! Geometry evaluation over parsed STEP entities.

use crate::parse::{Instance, StepFile, Val};
use crate::revolved::{Frame, Kind, Meridian};
use crate::{Res, StepError};

pub type V3 = [f64; 3];

pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: V3) -> V3 {
    let n = norm(a);
    if n == 0.0 {
        a
    } else {
        scale(a, 1.0 / n)
    }
}

/// Area vector of a closed polyline: 1/2 * sum(p_i x p_{i+1}).
pub fn area_vector(l: &[V3]) -> V3 {
    let mut a = [0.0; 3];
    for (p, q) in l.iter().zip(l.iter().cycle().skip(1)) {
        a = add(a, cross(*p, *q));
    }
    scale(a, 0.5)
}

/// Fits a circle to a closed loop. Returns `None` unless every sample lies on it.
pub fn fit_circle(l: &[V3]) -> Option<(V3, f64)> {
    if l.len() < 8 {
        return None;
    }
    let (a, b, c) = (l[0], l[l.len() / 3], l[2 * l.len() / 3]);
    let ab = sub(b, a);
    let ac = sub(c, a);
    let n = cross(ab, ac);
    let n2 = dot(n, n);
    if n2 < 1e-18 {
        return None;
    }
    // Circumcentre of the triangle a, b, c.
    let t = add(scale(cross(n, ab), dot(ac, ac)), scale(cross(ac, n), dot(ab, ab)));
    let center = add(a, scale(t, 1.0 / (2.0 * n2)));
    let r = norm(sub(a, center));
    let tol = 1e-7 * (1.0 + r);
    l.iter().all(|p| (norm(sub(*p, center)) - r).abs() < tol).then_some((center, r))
}

pub struct NurbsCurve {
    degree: usize,
    cps: Vec<V3>,
    weights: Vec<f64>,
    knots: Vec<f64>,
}

pub struct NurbsSurface {
    du: usize,
    dv: usize,
    cps: Vec<Vec<V3>>,
    weights: Vec<Vec<f64>>,
    ku: Vec<f64>,
    kv: Vec<f64>,
}

pub enum Curve {
    Line,
    Circle {
        c: V3,
        z: V3,
        x: V3,
        r: f64,
    },
    /// Semi-axis `a` along `x`, `b` along `z` cross `x`.
    Ellipse {
        c: V3,
        z: V3,
        x: V3,
        a: f64,
        b: f64,
    },
    /// One branch: `c + a cosh(t) x + b sinh(t) (z cross x)`. OCCT writes one where a
    /// plane cuts a cone along a line parallel to the cone's axis.
    Hyperbola {
        c: V3,
        z: V3,
        x: V3,
        a: f64,
        b: f64,
    },
    Nurbs(NurbsCurve),
}

/// A curve swept about an axis: the axis as a frame, the meridian, and the
/// meridian's rate of change at each of its samples.
type Sweep = (Frame, Meridian, Vec<(f64, f64)>);

/// About how many pieces the meridian of a swept surface is held as.
const MERIDIAN_PIECES: usize = 2048;

pub enum Surface {
    Plane {
        z: V3,
    },
    /// A cylinder, cone, sphere or torus.
    Revolved {
        frame: Frame,
        kind: Kind,
    },
    /// Any curve swept about an axis, or a surface a fixed distance off one.
    Swept {
        frame: Frame,
        meridian: Meridian,
    },
    Nurbs(NurbsSurface),
}

impl Surface {
    pub fn kind(&self) -> &'static str {
        match self {
            Surface::Plane { .. } => "plane",
            Surface::Revolved { kind, .. } => kind.name(),
            Surface::Swept { .. } => "surface_of_revolution",
            Surface::Nurbs(_) => "b_spline",
        }
    }
}

pub struct Face {
    pub surface: Surface,
    pub same_sense: bool,
    /// Closed polylines, one per face bound.
    pub loops: Vec<Vec<V3>>,
    /// The same bounds in the surface's parameter plane, for a spline face.
    pub spline: SplineBounds,
}

/// The bounds of a spline face in the parameter plane of its surface.
#[derive(Default)]
pub struct SplineBounds {
    pub loops: Option<Vec<Vec<[f64; 2]>>>,
    /// Why there are none, when there are none.
    pub note: Option<String>,
    /// The surface closes on itself in the direction the bounds call u.
    pub periodic: bool,
    /// The bounds are in the transposed surface's parameters: (v, u).
    pub transposed: bool,
}

/// Pieces per edge when a bound is projected onto a spline surface.
const PROJECTED_PIECES_PER_EDGE: usize = 256;

/// `pieces + 1` points along a polyline, by index: its ends, and points evenly
/// spread between them. A two-point polyline is a straight edge and is
/// subdivided.
fn resample(points: &[V3], pieces: usize) -> Vec<V3> {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return Vec::new();
    };
    if points.len() == 2 {
        let step = scale(sub(*last, *first), 1.0 / pieces as f64);
        return (0..=pieces).map(|k| add(*first, scale(step, k as f64))).collect();
    }
    if points.len() <= pieces + 1 {
        return points.to_vec();
    }
    (0..=pieces).map(|k| points[k * (points.len() - 1) / pieces]).collect()
}

/// Bounds on what one file may ask the reader to compute.
pub const DEGREE_MAX: usize = 32;
pub const KNOTS_MAX: usize = 1 << 16;
pub const LOOP_POINTS_MAX: usize = 1 << 22;
/// `SURFACE_CURVE` and `SEAM_CURVE` wrappers around one basis curve.
const WRAPPER_DEPTH_MAX: usize = 8;

/// A count read from a STEP real: a whole number from 0 to `max`.
fn to_count(v: f64, max: usize, id: u64, what: &str) -> Res<usize> {
    let whole = v.is_finite() && v >= 0.0 && v.fract() == 0.0 && v <= max as f64;
    if !whole {
        return Err(StepError::Unsupported(format!(
            "#{id}: {what} is {v}, expected a whole number up to {max}"
        )));
    }
    // The checks above make this cast exact.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(v as usize)
}

/// The knot vector written out in full. Knots must be finite and increasing,
/// and the vector no longer than `KNOTS_MAX`.
fn expand_knots(mults: &[f64], knots: &[f64], id: u64) -> Res<Vec<f64>> {
    if mults.len() != knots.len() || !knots.iter().all(|k| k.is_finite()) || !knots.is_sorted() {
        return Err(bad(id, "knot vector"));
    }
    let mut out = Vec::new();
    for (m, k) in mults.iter().zip(knots) {
        let repeat = to_count(*m, DEGREE_MAX + 1, id, "knot multiplicity")?;
        if out.len() + repeat > KNOTS_MAX {
            return Err(StepError::Unsupported(format!("#{id}: more than {KNOTS_MAX} knots")));
        }
        out.extend(std::iter::repeat_n(*k, repeat));
    }
    Ok(out)
}

/// Cox-de Boor basis function N_{i,p}(t) with the last span closed on the
/// right, by the triangular scheme: row d holds the degree-d functions
/// N_{i,d} … N_{i+p-d,d}, and each row is built in place from the one before.
///
/// Requires `i + p + 1 < knots.len()`, which holds for every control point of
/// a validated spline.
fn basis(knots: &[f64], i: usize, p: usize, t: f64) -> f64 {
    assert!(i + p + 1 < knots.len(), "basis index outside the knot vector");
    let last = knots[knots.len() - 1];
    // A fixed array, not a Vec: this runs millions of times per file.
    assert!(p <= DEGREE_MAX, "degree above DEGREE_MAX");
    let mut row = [0.0f64; DEGREE_MAX + 1];
    for (j, slot) in row.iter_mut().enumerate().take(p + 1) {
        let k = i + j;
        let inside = knots[k] <= t && t < knots[k + 1];
        let at_end = t >= last && knots[k] < knots[k + 1] && knots[k + 1] == last;
        *slot = if inside || at_end { 1.0 } else { 0.0 };
    }
    for d in 1..=p {
        for j in 0..=p - d {
            let k = i + j;
            let mut v = 0.0;
            let left = knots[k + d] - knots[k];
            if left > 0.0 {
                v += (t - knots[k]) / left * row[j];
            }
            let right = knots[k + d + 1] - knots[k + 1];
            if right > 0.0 {
                v += (knots[k + d + 1] - t) / right * row[j + 1];
            }
            row[j] = v;
        }
    }
    row[0]
}

fn basis_deriv(knots: &[f64], i: usize, p: usize, t: f64) -> f64 {
    if p == 0 {
        return 0.0;
    }
    let mut v = 0.0;
    let d1 = knots[i + p] - knots[i];
    if d1 > 0.0 {
        v += p as f64 / d1 * basis(knots, i, p - 1, t);
    }
    let d2 = knots[i + p + 1] - knots[i + 1];
    if d2 > 0.0 {
        v -= p as f64 / d2 * basis(knots, i + 1, p - 1, t);
    }
    v
}

fn spans(knots: &[f64], degree: usize) -> Vec<(f64, f64)> {
    let lo = knots[degree];
    let hi = knots[knots.len() - 1 - degree];
    knots
        .windows(2)
        .filter(|w| w[1] > w[0] && w[0] >= lo && w[1] <= hi)
        .map(|w| (w[0], w[1]))
        .collect()
}

impl NurbsCurve {
    /// The parameter range the curve is defined on.
    pub(crate) fn range(&self) -> (f64, f64) {
        (self.knots[self.degree], self.knots[self.knots.len() - 1 - self.degree])
    }

    /// The first two coordinates of the point at `t`, for a curve in a plane.
    pub(crate) fn point_2d(&self, t: f64) -> [f64; 2] {
        let p = self.eval(t);
        [p[0], p[1]]
    }

    /// Checks everything evaluation relies on, so that it cannot index out of
    /// range or divide by a zero weight.
    fn new(
        id: u64,
        degree: usize,
        cps: Vec<V3>,
        weights: Vec<f64>,
        knots: Vec<f64>,
    ) -> Res<NurbsCurve> {
        let consistent = degree >= 1
            && cps.len() > degree
            && knots.len() == cps.len() + degree + 1
            && weights.len() == cps.len()
            && weights.iter().all(|w| w.is_finite() && *w > 0.0);
        if !consistent {
            return Err(bad(id, "B-spline curve"));
        }
        Ok(NurbsCurve { degree, cps, weights, knots })
    }

    fn eval(&self, t: f64) -> V3 {
        let mut p = [0.0; 3];
        let mut w = 0.0;
        for i in 0..self.cps.len() {
            let b = basis(&self.knots, i, self.degree, t) * self.weights[i];
            if b != 0.0 {
                p = add(p, scale(self.cps[i], b));
                w += b;
            }
        }
        scale(p, 1.0 / w)
    }
    fn sample(&self) -> Vec<V3> {
        self.sample_with(crate::sample_counts().1)
    }

    /// Points along the curve as `sample_with` gives them, each with the
    /// curve's rate of change there, from two points close either side.
    pub(crate) fn sample_with_slopes(&self, per_span: usize) -> Vec<(V3, V3)> {
        let (lo, hi) = self.range();
        let step = (hi - lo) * 1e-6;
        let slope = |t: f64| {
            let (a, b) = ((t - step).max(lo), (t + step).min(hi));
            scale(sub(self.eval(b), self.eval(a)), 1.0 / (b - a))
        };
        let mut out = Vec::new();
        for (a, b) in spans(&self.knots, self.degree) {
            for k in 0..per_span {
                let t = a + (b - a) * k as f64 / per_span as f64;
                out.push((self.eval(t), slope(t)));
            }
        }
        out.push((self.eval(hi), slope(hi)));
        out
    }

    fn span_count(&self) -> usize {
        spans(&self.knots, self.degree).len()
    }

    /// Points along the curve, `per_span` to each knot span, and its end.
    pub(crate) fn sample_with(&self, per_span: usize) -> Vec<V3> {
        let mut out = Vec::new();
        for (a, b) in spans(&self.knots, self.degree) {
            for k in 0..per_span {
                out.push(self.eval(a + (b - a) * k as f64 / per_span as f64));
            }
        }
        out.push(self.eval(self.knots[self.knots.len() - 1 - self.degree]));
        out
    }
}

/// Gauss-Legendre nodes and weights on [-1, 1].
pub(crate) fn gauss_legendre(n: usize) -> Vec<(f64, f64)> {
    (0..n)
        .map(|i| {
            let mut x = (std::f64::consts::PI * (i as f64 + 0.75) / (n as f64 + 0.5)).cos();
            let mut dp = 1.0;
            for _ in 0..100 {
                let (mut p0, mut p1) = (1.0, x);
                for k in 2..=n {
                    let p2 = ((2 * k - 1) as f64 * x * p1 - (k - 1) as f64 * p0) / k as f64;
                    p0 = p1;
                    p1 = p2;
                }
                dp = n as f64 * (x * p1 - p0) / (x * x - 1.0);
                let dx = p1 / dp;
                x -= dx;
                if dx.abs() < 1e-15 {
                    break;
                }
            }
            (x, 2.0 / ((1.0 - x * x) * dp * dp))
        })
        .collect()
}

impl NurbsSurface {
    /// Checks everything evaluation relies on: a full rectangular net, matching
    /// positive weights and knot vectors of the right length.
    pub(crate) fn new(
        id: u64,
        degrees: (usize, usize),
        cps: Vec<Vec<V3>>,
        weights: Vec<Vec<f64>>,
        knots: (Vec<f64>, Vec<f64>),
    ) -> Res<NurbsSurface> {
        let (du, dv) = degrees;
        let (ku, kv) = knots;
        let columns = cps.first().map_or(0, Vec::len);
        let consistent = du >= 1
            && dv >= 1
            && cps.len() > du
            && columns > dv
            && cps.iter().all(|row| row.len() == columns)
            && weights.len() == cps.len()
            && weights
                .iter()
                .all(|row| row.len() == columns && row.iter().all(|w| w.is_finite() && *w > 0.0))
            && ku.len() == cps.len() + du + 1
            && kv.len() == columns + dv + 1;
        if !consistent {
            return Err(bad(id, "B-spline surface"));
        }
        Ok(NurbsSurface { du, dv, cps, weights, ku, kv })
    }

    /// The same surface with its two parameters exchanged: S'(a, b) = S(b, a).
    /// Its normal is the opposite of this one's, and a bound runs the other way
    /// round in its parameter plane, so the flux through a face is unchanged.
    pub fn transposed(&self) -> Res<NurbsSurface> {
        let columns = self.cps.first().map_or(0, Vec::len);
        let turn = |j: usize| self.cps.iter().filter_map(|row| row.get(j).copied()).collect();
        let turn_weights =
            |j: usize| self.weights.iter().filter_map(|row| row.get(j).copied()).collect();
        let cps = (0..columns).map(turn).collect();
        let weights = (0..columns).map(turn_weights).collect();
        NurbsSurface::new(0, (self.dv, self.du), cps, weights, (self.kv.clone(), self.ku.clone()))
    }

    /// The knot spans of the `u` direction, in order.
    pub fn u_spans(&self) -> Vec<(f64, f64)> {
        spans(&self.ku, self.du)
    }

    /// The knot spans of the `v` direction, in order.
    pub fn v_spans(&self) -> Vec<(f64, f64)> {
        spans(&self.kv, self.dv)
    }

    pub fn u_range(&self) -> (f64, f64) {
        (self.ku[self.du], self.ku[self.ku.len() - 1 - self.du])
    }
    pub fn v_range(&self) -> (f64, f64) {
        (self.kv[self.dv], self.kv[self.kv.len() - 1 - self.dv])
    }

    /// Point and the two first partial derivatives.
    pub fn eval(&self, u: f64, v: f64) -> (V3, V3, V3) {
        let nu: Vec<(f64, f64)> = (0..self.cps.len())
            .map(|i| (basis(&self.ku, i, self.du, u), basis_deriv(&self.ku, i, self.du, u)))
            .collect();
        let nv: Vec<(f64, f64)> = (0..self.cps[0].len())
            .map(|j| (basis(&self.kv, j, self.dv, v), basis_deriv(&self.kv, j, self.dv, v)))
            .collect();
        let (mut a, mut au, mut av) = ([0.0; 3], [0.0; 3], [0.0; 3]);
        let (mut w, mut wu, mut wv) = (0.0, 0.0, 0.0);
        for (i, (bu, dbu)) in nu.iter().enumerate() {
            for (j, (bv, dbv)) in nv.iter().enumerate() {
                let wt = self.weights[i][j];
                let p = self.cps[i][j];
                a = add(a, scale(p, bu * bv * wt));
                au = add(au, scale(p, dbu * bv * wt));
                av = add(av, scale(p, bu * dbv * wt));
                w += bu * bv * wt;
                wu += dbu * bv * wt;
                wv += bu * dbv * wt;
            }
        }
        let s = scale(a, 1.0 / w);
        let su = scale(sub(au, scale(s, wu)), 1.0 / w);
        let sv = scale(sub(av, scale(s, wv)), 1.0 / w);
        (s, su, sv)
    }

    /// Integral of x . (S_u x S_v) over the full parameter domain.
    pub fn flux(&self) -> f64 {
        let gl = gauss_legendre(10);
        let mut total = 0.0;
        for (ua, ub) in spans(&self.ku, self.du) {
            for (va, vb) in spans(&self.kv, self.dv) {
                for (xu, wu) in &gl {
                    for (xv, wv) in &gl {
                        let u = 0.5 * (ua + ub) + 0.5 * (ub - ua) * xu;
                        let v = 0.5 * (va + vb) + 0.5 * (vb - va) * xv;
                        let (s, su, sv) = self.eval(u, v);
                        total += wu * wv * 0.25 * (ub - ua) * (vb - va) * dot(s, cross(su, sv));
                    }
                }
            }
        }
        total
    }
}

/// The units of one kind (`LENGTH_UNIT`, `PLANE_ANGLE_UNIT`) assigned to the
/// context of each representation that holds a solid. A file may declare other
/// units for other purposes; only these govern the solid's geometry.
pub fn solid_units<'a>(file: &'a StepFile, unit: &str) -> Vec<&'a Instance> {
    assigned_to_solids(file, "GLOBAL_UNIT_ASSIGNED_CONTEXT")
        .into_iter()
        .filter(|u| u.part(unit).is_some())
        .collect()
}

/// What the context of each representation that holds a solid assigns under
/// `assignment`: its units, or its uncertainties.
fn assigned_to_solids<'a>(file: &'a StepFile, assignment: &str) -> Vec<&'a Instance> {
    let is_solid =
        |id: &u64| file.data.get(id).is_some_and(|i| i.part("MANIFOLD_SOLID_BREP").is_some());
    let mut found = Vec::new();
    // A representation is `(name, (items), context)`, whatever its subtype.
    for (_, args) in file.data.values().flat_map(|i| &i.parts) {
        let (Some(items), Some(context)) =
            (args.get(1).and_then(Val::as_refs), args.get(2).and_then(Val::as_ref_id))
        else {
            continue;
        };
        if args.len() != 3 || !items.iter().any(is_solid) {
            continue;
        }
        let assigned = file
            .data
            .get(&context)
            .and_then(|c| c.part(assignment))
            .and_then(|a| a.first())
            .and_then(Val::as_refs)
            .unwrap_or_default();
        found.extend(assigned.iter().filter_map(|id| file.data.get(id)));
    }
    found
}

/// The distance within which the file itself says its geometry coincides:
/// the largest length uncertainty its solids' contexts declare, or zero.
/// A vertex may sit that far from its edge's curve and still be on it.
fn declared_uncertainty(file: &StepFile) -> f64 {
    assigned_to_solids(file, "GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT")
        .into_iter()
        .filter_map(|u| match u.part("UNCERTAINTY_MEASURE_WITH_UNIT")?.first()? {
            Val::Typed(kind, value) if kind == "LENGTH_MEASURE" => value.first()?.as_num(),
            _ => None,
        })
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(0.0, f64::max)
}

pub struct Model<'a> {
    pub(crate) file: &'a StepFile,
    /// See `declared_uncertainty`.
    uncertainty: f64,
}

fn bad(id: u64, what: &str) -> StepError {
    StepError::Parse(format!("#{id}: malformed {what}"))
}

impl<'a> Model<'a> {
    pub fn new(file: &'a StepFile) -> Self {
        Model { file, uncertainty: declared_uncertainty(file) }
    }

    fn triple(&self, id: u64, part: &str) -> Res<V3> {
        let inst = self.file.get(id)?;
        let nums = inst
            .part(part)
            .and_then(|a| a.get(1))
            .and_then(Val::as_nums)
            .ok_or_else(|| bad(id, part))?;
        Ok([
            nums.first().copied().unwrap_or(0.0),
            nums.get(1).copied().unwrap_or(0.0),
            nums.get(2).copied().unwrap_or(0.0),
        ])
    }
    pub(crate) fn point(&self, id: u64) -> Res<V3> {
        self.triple(id, "CARTESIAN_POINT")
    }
    pub(crate) fn direction(&self, id: u64) -> Res<V3> {
        Ok(unit(self.triple(id, "DIRECTION")?))
    }
    pub(crate) fn vertex(&self, id: u64) -> Res<V3> {
        self.point(self.file.arg_ref(id, "VERTEX_POINT", 1)?)
    }

    /// Returns (origin, z axis, x axis) of an AXIS2_PLACEMENT_3D.
    fn axis2(&self, id: u64) -> Res<(V3, V3, V3)> {
        let args = self
            .file
            .get(id)?
            .part("AXIS2_PLACEMENT_3D")
            .ok_or_else(|| bad(id, "AXIS2_PLACEMENT_3D"))?;
        let o = self.point(
            args.get(1).and_then(Val::as_ref_id).ok_or_else(|| bad(id, "placement location"))?,
        )?;
        let z = match args.get(2).and_then(Val::as_ref_id) {
            Some(r) => self.direction(r)?,
            None => [0.0, 0.0, 1.0],
        };
        let xr = match args.get(3).and_then(Val::as_ref_id) {
            Some(r) => self.direction(r)?,
            None if z[0].abs() < 0.9 => [1.0, 0.0, 0.0],
            None => [0.0, 1.0, 0.0],
        };
        let x = unit(sub(xr, scale(z, dot(xr, z))));
        Ok((o, z, x))
    }

    /// The basis curve of an edge, looking through `SURFACE_CURVE` and
    /// `SEAM_CURVE` wrappers. A chain longer than `WRAPPER_DEPTH_MAX`, which
    /// includes a wrapper that refers to itself, is refused.
    fn curve(&self, id: u64) -> Res<Curve> {
        let mut id = id;
        for _ in 0..=WRAPPER_DEPTH_MAX {
            let inst = self.file.get(id)?;
            let wrapped =
                ["SURFACE_CURVE", "SEAM_CURVE"].iter().find_map(|w| inst.part(w).map(|a| (*w, a)));
            let Some((wrapper, args)) = wrapped else {
                return self.basis_curve(id, inst);
            };
            id = args.get(1).and_then(Val::as_ref_id).ok_or_else(|| bad(id, wrapper))?;
        }
        Err(StepError::Unsupported(format!(
            "#{id}: curve wrapped more than {WRAPPER_DEPTH_MAX} times"
        )))
    }

    fn basis_curve(&self, id: u64, inst: &Instance) -> Res<Curve> {
        if inst.part("LINE").is_some() {
            return Ok(Curve::Line);
        }
        if let Some(a) = inst.part("CIRCLE") {
            let (c, z, x) =
                self.axis2(a.get(1).and_then(Val::as_ref_id).ok_or_else(|| bad(id, "CIRCLE"))?)?;
            let r = a.get(2).and_then(Val::as_num).ok_or_else(|| bad(id, "CIRCLE radius"))?;
            if !(r.is_finite() && r > 0.0) {
                return Err(bad(id, "CIRCLE radius"));
            }
            return Ok(Curve::Circle { c, z, x, r });
        }
        if let Some(a) = inst.part("ELLIPSE") {
            let (c, z, x) =
                self.axis2(a.get(1).and_then(Val::as_ref_id).ok_or_else(|| bad(id, "ELLIPSE"))?)?;
            let axis =
                |i: usize| a.get(i).and_then(Val::as_num).filter(|v| v.is_finite() && *v > 0.0);
            let (a, b) = axis(2).zip(axis(3)).ok_or_else(|| bad(id, "ELLIPSE semi-axes"))?;
            return Ok(Curve::Ellipse { c, z, x, a, b });
        }
        if let Some(a) = inst.part("HYPERBOLA") {
            let (c, z, x) = self
                .axis2(a.get(1).and_then(Val::as_ref_id).ok_or_else(|| bad(id, "HYPERBOLA"))?)?;
            let axis =
                |i: usize| a.get(i).and_then(Val::as_num).filter(|v| v.is_finite() && *v > 0.0);
            let (a, b) = axis(2).zip(axis(3)).ok_or_else(|| bad(id, "HYPERBOLA semi-axes"))?;
            return Ok(Curve::Hyperbola { c, z, x, a, b });
        }
        if inst.part("B_SPLINE_CURVE_WITH_KNOTS").is_some() {
            return self.nurbs_curve(id, inst).map(Curve::Nurbs);
        }
        Err(StepError::Unsupported(format!(
            "#{id}: curve type {:?}",
            inst.parts.iter().map(|p| &p.0).collect::<Vec<_>>()
        )))
    }

    pub(crate) fn nurbs_curve(&self, id: u64, inst: &Instance) -> Res<NurbsCurve> {
        let e = || bad(id, "B-spline curve");
        // Simple form carries everything in one part; complex form splits it.
        let (degree, cps, mults, knots) = if inst.parts.len() == 1 {
            let a = inst.part("B_SPLINE_CURVE_WITH_KNOTS").ok_or_else(e)?;
            (a.get(1), a.get(2), a.get(6), a.get(7))
        } else {
            let b = inst.part("B_SPLINE_CURVE").ok_or_else(e)?;
            let k = inst.part("B_SPLINE_CURVE_WITH_KNOTS").ok_or_else(e)?;
            (b.first(), b.get(1), k.first(), k.get(1))
        };
        let degree =
            to_count(degree.and_then(Val::as_num).ok_or_else(e)?, DEGREE_MAX, id, "degree")?;
        let cps: Vec<V3> = cps
            .and_then(Val::as_refs)
            .ok_or_else(e)?
            .into_iter()
            .map(|r| self.point(r))
            .collect::<Res<_>>()?;
        let knots = expand_knots(
            &mults.and_then(Val::as_nums).ok_or_else(e)?,
            &knots.and_then(Val::as_nums).ok_or_else(e)?,
            id,
        )?;
        let weights = match inst.part("RATIONAL_B_SPLINE_CURVE") {
            Some(w) => w.first().and_then(Val::as_nums).ok_or_else(e)?,
            None => vec![1.0; cps.len()],
        };
        NurbsCurve::new(id, degree, cps, weights, knots)
    }

    /// Radians per unit of plane angle in the context of the solid: 1 for
    /// radians, pi/180 where the file declares degrees.
    fn plane_angle_factor(&self) -> Res<f64> {
        let mut units = solid_units(self.file, "PLANE_ANGLE_UNIT");
        if units.is_empty() {
            // No representation context to go by: every angle unit in the file must agree.
            units =
                self.file.data.values().filter(|i| i.part("PLANE_ANGLE_UNIT").is_some()).collect();
        }
        let mut degrees = None;
        for unit in units {
            let is_degree = match unit.part("CONVERSION_BASED_UNIT").and_then(|a| a.first()) {
                Some(Val::Str(name)) => name.to_ascii_uppercase().starts_with("DEG"),
                Some(_) => {
                    return Err(StepError::Unsupported("plane angle unit without a name".into()))
                }
                None => false,
            };
            if degrees.is_some_and(|d| d != is_degree) {
                return Err(StepError::Unsupported("file mixes radians and degrees".into()));
            }
            degrees = Some(is_degree);
        }
        Ok(if degrees == Some(true) { std::f64::consts::PI / 180.0 } else { 1.0 })
    }

    /// A cylinder, cone, sphere or torus: its placement and its dimensions.
    fn revolved(&self, id: u64, inst: &Instance) -> Res<Option<Surface>> {
        let names =
            ["CYLINDRICAL_SURFACE", "CONICAL_SURFACE", "SPHERICAL_SURFACE", "TOROIDAL_SURFACE"];
        let Some((name, a)) = names.iter().find_map(|n| inst.part(n).map(|a| (*n, a))) else {
            return Ok(None);
        };
        let number = |i: usize| {
            a.get(i).and_then(Val::as_num).filter(|v| v.is_finite()).ok_or_else(|| bad(id, name))
        };
        let (o, z, x) =
            self.axis2(a.get(1).and_then(Val::as_ref_id).ok_or_else(|| bad(id, name))?)?;
        let positive = |v: f64| if v > 0.0 { Ok(v) } else { Err(bad(id, name)) };
        let kind = match name {
            "CYLINDRICAL_SURFACE" => Kind::Cylinder { r: positive(number(2)?)? },
            "SPHERICAL_SURFACE" => Kind::Sphere { r: positive(number(2)?)? },
            "TOROIDAL_SURFACE" => {
                let (major, minor) = (positive(number(2)?)?, positive(number(3)?)?);
                if minor >= major {
                    return Err(StepError::Unsupported(format!(
                        "#{id}: torus that meets its own axis"
                    )));
                }
                Kind::Torus { major, minor }
            }
            _ => {
                let half_angle = number(3)? * self.plane_angle_factor()?;
                if !(half_angle > 0.0 && half_angle < std::f64::consts::FRAC_PI_2)
                    || number(2)? < 0.0
                {
                    return Err(bad(id, name));
                }
                Kind::Cone { r: number(2)?, t: half_angle.tan() }
            }
        };
        Ok(Some(Surface::Revolved { frame: Frame { o, z, x }, kind }))
    }

    /// A curve swept about an axis (`SURFACE_OF_REVOLUTION`): its axis as a
    /// frame, its meridian, and the meridian's rate of change at each sample.
    fn swept(&self, id: u64, inst: &Instance) -> Res<Option<Sweep>> {
        let Some(a) = inst.part("SURFACE_OF_REVOLUTION") else { return Ok(None) };
        let name = "SURFACE_OF_REVOLUTION";
        let reference = |i: usize| a.get(i).and_then(Val::as_ref_id).ok_or_else(|| bad(id, name));
        let axis = self.file.get(reference(2)?)?;
        let placed = axis.part("AXIS1_PLACEMENT").ok_or_else(|| bad(id, "AXIS1_PLACEMENT"))?;
        let o = self.point(placed.get(1).and_then(Val::as_ref_id).ok_or_else(|| bad(id, name))?)?;
        let z = match placed.get(2).and_then(Val::as_ref_id) {
            Some(r) => self.direction(r)?,
            None => [0.0, 0.0, 1.0],
        };
        let across = if z[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let x = unit(sub(across, scale(z, dot(across, z))));
        let Curve::Nurbs(curve) = self.curve(reference(1)?)? else {
            return Err(StepError::Unsupported(format!(
                "#{id}: surface of revolution swept from a curve that is not a B-spline"
            )));
        };
        // About MERIDIAN_PIECES pieces in all, two samples to a piece.
        let per_span = 2 * MERIDIAN_PIECES.div_ceil(curve.span_count().max(1));
        let mut at = Vec::new();
        let mut slopes = Vec::new();
        for (p, d) in curve.sample_with_slopes(per_span) {
            let from = sub(p, o);
            let height = dot(from, z);
            let radial = sub(from, scale(z, height));
            let rho = norm(radial);
            // On the axis there is no way out from it; the curve's own way across stands in.
            let out = if rho > 1e-12 {
                scale(radial, 1.0 / rho)
            } else {
                unit(sub(d, scale(z, dot(d, z))))
            };
            at.push((rho, height));
            slopes.push((dot(d, out), dot(d, z)));
        }
        let meridian = Meridian::new(at).ok_or_else(|| bad(id, name))?;
        Ok(Some((Frame { o, z, x }, meridian, slopes)))
    }

    /// A surface a fixed distance off another (`OFFSET_SURFACE`), where the
    /// other is a curve swept about an axis: it is the sweep of that curve's
    /// meridian set off by the same distance.
    fn offset(&self, id: u64, inst: &Instance) -> Res<Option<Surface>> {
        let Some(a) = inst.part("OFFSET_SURFACE") else { return Ok(None) };
        let basis = a.get(1).and_then(Val::as_ref_id).ok_or_else(|| bad(id, "OFFSET_SURFACE"))?;
        let distance = a
            .get(2)
            .and_then(Val::as_num)
            .filter(|d| d.is_finite())
            .ok_or_else(|| bad(id, "OFFSET_SURFACE distance"))?;
        let Some((frame, meridian, slopes)) = self.swept(basis, self.file.get(basis)?)? else {
            return Err(StepError::Unsupported(format!(
                "#{id}: offset of a surface that is not a surface of revolution"
            )));
        };
        let meridian =
            meridian.offset(&slopes, distance).ok_or_else(|| bad(id, "OFFSET_SURFACE"))?;
        Ok(Some(Surface::Swept { frame, meridian }))
    }

    /// The surface of a face, and whether its normal is opposite to the one
    /// the file's surface has. That happens when a B-spline is recognised as a
    /// canonical surface whose own normal points the other way.
    fn surface(&self, id: u64) -> Res<(Surface, bool)> {
        match self.surface_as_written(id)? {
            Surface::Nurbs(spline) => Ok(match crate::recognize::canonical(&spline) {
                Some(recognised) => recognised,
                None => (Surface::Nurbs(spline), false),
            }),
            other => Ok((other, false)),
        }
    }

    fn surface_as_written(&self, id: u64) -> Res<Surface> {
        let inst = self.file.get(id)?;
        if let Some(a) = inst.part("PLANE") {
            let (_, z, _) =
                self.axis2(a.get(1).and_then(Val::as_ref_id).ok_or_else(|| bad(id, "PLANE"))?)?;
            return Ok(Surface::Plane { z });
        }
        if let Some(surface) = self.revolved(id, inst)? {
            return Ok(surface);
        }
        if inst.part("B_SPLINE_SURFACE_WITH_KNOTS").is_some() {
            return self.nurbs_surface(id, inst).map(Surface::Nurbs);
        }
        if let Some((frame, meridian, _)) = self.swept(id, inst)? {
            return Ok(Surface::Swept { frame, meridian });
        }
        if let Some(surface) = self.offset(id, inst)? {
            return Ok(surface);
        }
        Err(StepError::Unsupported(format!(
            "#{id}: surface type {:?}",
            inst.parts.iter().map(|p| &p.0).collect::<Vec<_>>()
        )))
    }

    fn nurbs_surface(&self, id: u64, inst: &Instance) -> Res<NurbsSurface> {
        let e = || bad(id, "B-spline surface");
        // Simple form carries everything in one part; complex form splits it.
        let (du, dv, cps, mu, mv, ku, kv) = if inst.parts.len() == 1 {
            let a = inst.part("B_SPLINE_SURFACE_WITH_KNOTS").ok_or_else(e)?;
            (a.get(1), a.get(2), a.get(3), a.get(8), a.get(9), a.get(10), a.get(11))
        } else {
            let b = inst.part("B_SPLINE_SURFACE").ok_or_else(e)?;
            let k = inst.part("B_SPLINE_SURFACE_WITH_KNOTS").ok_or_else(e)?;
            (b.first(), b.get(1), b.get(2), k.first(), k.get(1), k.get(2), k.get(3))
        };
        let du = to_count(du.and_then(Val::as_num).ok_or_else(e)?, DEGREE_MAX, id, "degree")?;
        let dv = to_count(dv.and_then(Val::as_num).ok_or_else(e)?, DEGREE_MAX, id, "degree")?;
        let cps: Vec<Vec<V3>> = cps
            .and_then(Val::as_list)
            .ok_or_else(e)?
            .iter()
            .map(|row| row.as_refs().ok_or_else(e)?.into_iter().map(|r| self.point(r)).collect())
            .collect::<Res<_>>()?;
        let nums = |v: Option<&Val>| v.and_then(Val::as_nums).ok_or_else(e);
        let ku = expand_knots(&nums(mu)?, &nums(ku)?, id)?;
        let kv = expand_knots(&nums(mv)?, &nums(kv)?, id)?;
        let weights: Vec<Vec<f64>> = match inst.part("RATIONAL_B_SPLINE_SURFACE") {
            Some(w) => w
                .first()
                .and_then(Val::as_list)
                .ok_or_else(e)?
                .iter()
                .map(|r| r.as_nums().ok_or_else(e))
                .collect::<Res<_>>()?,
            None => cps.iter().map(|r| vec![1.0; r.len()]).collect(),
        };
        NurbsSurface::new(id, (du, dv), cps, weights, (ku, kv))
    }

    /// Samples a circle or an ellipse (semi-axes `a` along x, `b` along y)
    /// from `v1` to `v2`, in the curve's direction when `same`.
    fn conic_arc(
        &self,
        id: u64,
        frame: (V3, V3, V3),
        axes: (f64, f64),
        ends: (V3, V3),
        same: bool,
    ) -> Res<Vec<V3>> {
        let (c, z, x) = frame;
        let (a, b) = axes;
        let y = cross(z, x);
        let angle = |p: V3| (dot(sub(p, c), y) / b).atan2(dot(sub(p, c), x) / a);
        let t1 = angle(ends.0);
        let mut t2 = angle(ends.1);
        let tau = std::f64::consts::TAU;
        if same {
            if t2 <= t1 + 1e-12 {
                t2 += tau;
            }
        } else if t2 >= t1 - 1e-12 {
            t2 -= tau;
        }
        let full = crate::sample_counts().0;
        let turns = ((t2 - t1).abs() / tau).min(1.0);
        let n = to_count((full as f64 * turns).ceil(), full, id, "arc sample count")?.max(8);
        Ok((0..=n)
            .map(|k| {
                let t = t1 + (t2 - t1) * k as f64 / n as f64;
                add(c, add(scale(x, a * t.cos()), scale(y, b * t.sin())))
            })
            .collect())
    }

    /// The part of a sampled B-spline curve between two vertices. An edge may
    /// use only a stretch of its curve; a closed curve may be entered anywhere.
    fn spline_stretch(
        &self,
        id: u64,
        curve: &NurbsCurve,
        ends: (V3, V3),
        same: bool,
    ) -> Res<Vec<V3>> {
        let mut pts = curve.sample();
        if !same {
            pts.reverse();
        }
        let tol = (1e-5 * (1.0 + norm(ends.0) + norm(ends.1))).max(self.uncertainty);
        let nearest = |to: V3| {
            let best = pts
                .iter()
                .enumerate()
                .min_by(|a, b| norm(sub(*a.1, to)).total_cmp(&norm(sub(*b.1, to))));
            best.filter(|(_, p)| norm(sub(**p, to)) <= tol).map(|(i, _)| i)
        };
        let off_curve =
            || StepError::Unsupported(format!("#{id}: edge vertex is not on its B-spline curve"));
        let (start, end) =
            (nearest(ends.0).ok_or_else(off_curve)?, nearest(ends.1).ok_or_else(off_curve)?);
        let closed = match (pts.first(), pts.last()) {
            (Some(first), Some(last)) => norm(sub(*first, *last)) <= tol,
            _ => false,
        };
        let mut out: Vec<V3> = if start < end {
            pts.iter().skip(start).take(end - start + 1).copied().collect()
        } else if closed {
            // Through the curve's own start: drop its repeated closing sample.
            pts.iter().skip(start).chain(pts.iter().skip(1).take(end)).copied().collect()
        } else {
            return Err(StepError::Unsupported(format!(
                "#{id}: edge runs against its B-spline curve"
            )));
        };
        // The vertices are exact; the samples next to them are only near.
        if let Some(first) = out.first_mut() {
            *first = ends.0;
        }
        if let Some(last) = out.last_mut() {
            *last = ends.1;
        }
        Ok(out)
    }

    /// Samples an EDGE_CURVE from its start vertex to its end vertex.
    fn edge(&self, id: u64) -> Res<Vec<V3>> {
        let a = self.file.get(id)?.part("EDGE_CURVE").ok_or_else(|| bad(id, "EDGE_CURVE"))?;
        let r = |i: usize| a.get(i).and_then(Val::as_ref_id).ok_or_else(|| bad(id, "EDGE_CURVE"));
        let ends = (self.vertex(r(1)?)?, self.vertex(r(2)?)?);
        let same = a.get(4).and_then(Val::as_bool).ok_or_else(|| bad(id, "EDGE_CURVE sense"))?;
        match self.curve(r(3)?)? {
            Curve::Line => Ok(vec![ends.0, ends.1]),
            Curve::Circle { c, z, x, r } => self.conic_arc(id, (c, z, x), (r, r), ends, same),
            Curve::Ellipse { c, z, x, a, b } => self.conic_arc(id, (c, z, x), (a, b), ends, same),
            Curve::Hyperbola { c, z, x, a, b } => {
                let tol = (1e-6 * (1.0 + norm(ends.0) + norm(ends.1))).max(self.uncertainty);
                let n = (crate::sample_counts().0 / 4).max(8);
                hyperbola_arc((c, z, x), (a, b), ends, n, tol).ok_or_else(|| {
                    StepError::Unsupported(format!("#{id}: edge vertex is not on its hyperbola"))
                })
            }
            Curve::Nurbs(curve) => self.spline_stretch(id, &curve, ends, same),
        }
    }

    /// A bound as a closed polyline. With `per_edge`, every edge is resampled
    /// to that many pieces: a straight edge gains interior points, a densely
    /// sampled one loses some.
    fn edge_loop(&self, id: u64, per_edge: Option<usize>) -> Res<Vec<V3>> {
        let inst = self.file.get(id)?;
        let edges = inst
            .part("EDGE_LOOP")
            .ok_or_else(|| {
                StepError::Unsupported(format!("#{id}: face bound that is not an EDGE_LOOP"))
            })?
            .get(1)
            .and_then(Val::as_refs)
            .ok_or_else(|| bad(id, "EDGE_LOOP"))?;
        let mut out: Vec<V3> = Vec::new();
        for oe in edges {
            let a =
                self.file.get(oe)?.part("ORIENTED_EDGE").ok_or_else(|| bad(oe, "ORIENTED_EDGE"))?;
            let mut pts = self
                .edge(a.get(3).and_then(Val::as_ref_id).ok_or_else(|| bad(oe, "ORIENTED_EDGE"))?)?;
            if let Some(pieces) = per_edge {
                pts = resample(&pts, pieces);
            }
            if !a.get(4).and_then(Val::as_bool).ok_or_else(|| bad(oe, "ORIENTED_EDGE sense"))? {
                pts.reverse();
            }
            // Consecutive edges share their joint; keep it once.
            pts.pop();
            if out.len() + pts.len() > LOOP_POINTS_MAX {
                return Err(StepError::Unsupported(format!(
                    "#{id}: loop with more than {LOOP_POINTS_MAX} samples"
                )));
            }
            out.extend(pts);
        }
        Ok(out)
    }

    /// The bounds of a spline face in its parameter plane: from the file's
    /// parameter-space curves where it has them, and otherwise by projecting
    /// the edges onto the surface. When neither works, the reason.
    fn spline_bounds(
        &self,
        edge_loops: &[(u64, bool)],
        surface: (u64, &NurbsSurface),
    ) -> Res<SplineBounds> {
        if let Some(from_file) = self.bounds_in_parameters(edge_loops, surface)? {
            return Ok(SplineBounds { loops: Some(from_file), ..SplineBounds::default() });
        }
        // A surface that closes on itself is marched round its seam. The
        // integral runs along v, so a surface closed in v is turned over.
        let (in_u, in_v) = crate::project::closes_on_itself(surface.1);
        if in_u && in_v {
            let why = "a B-spline surface closed both ways, with no parameter-space curves";
            return Ok(SplineBounds { note: Some(why.into()), ..SplineBounds::default() });
        }
        let turned = if in_v { Some(surface.1.transposed()?) } else { None };
        let working = turned.as_ref().unwrap_or(surface.1);
        let mut found =
            SplineBounds { periodic: in_u || in_v, transposed: in_v, ..SplineBounds::default() };
        let mut loops = Vec::with_capacity(edge_loops.len());
        for (edge_loop, along) in edge_loops {
            let mut points = self.edge_loop(*edge_loop, Some(PROJECTED_PIECES_PER_EDGE))?;
            if !along {
                points.reverse();
            }
            match crate::project::bound(working, &points, found.periodic) {
                Ok(uv) => loops.push(uv),
                Err(e) => {
                    found.note = Some(e.to_string());
                    return Ok(found);
                }
            }
        }
        found.loops = Some(loops);
        Ok(found)
    }

    pub fn face(&self, id: u64) -> Res<Face> {
        let inst = self.file.get(id)?;
        let a =
            inst.part("ADVANCED_FACE").or_else(|| inst.part("FACE_SURFACE")).ok_or_else(|| {
                StepError::Unsupported(format!(
                    "#{id}: face type {:?}",
                    inst.parts.first().map(|p| &p.0)
                ))
            })?;
        let bounds = a.get(1).and_then(Val::as_refs).ok_or_else(|| bad(id, "face bounds"))?;
        let surface_id =
            a.get(2).and_then(Val::as_ref_id).ok_or_else(|| bad(id, "face surface"))?;
        let (surface, reversed) = self.surface(surface_id)?;
        let written_sense = a.get(3).and_then(Val::as_bool).ok_or_else(|| bad(id, "face sense"))?;
        let same_sense = written_sense != reversed;
        let mut loops = Vec::new();
        let mut edge_loops = Vec::new();
        for b in bounds {
            let bi = self.file.get(b)?;
            let ba = bi
                .part("FACE_BOUND")
                .or_else(|| bi.part("FACE_OUTER_BOUND"))
                .ok_or_else(|| bad(b, "FACE_BOUND"))?;
            let bound = ba.get(1).and_then(Val::as_ref_id).ok_or_else(|| bad(b, "FACE_BOUND"))?;
            // A vertex loop marks a pole or an apex; it bounds nothing.
            if self.file.get(bound)?.part("VERTEX_LOOP").is_some() {
                continue;
            }
            let along = ba.get(2).and_then(Val::as_bool) != Some(false);
            edge_loops.push((bound, along));
            let mut points = self.edge_loop(bound, None)?;
            if !along {
                points.reverse();
            }
            loops.push(points);
        }
        let spline = match &surface {
            Surface::Nurbs(spline) => self.spline_bounds(&edge_loops, (surface_id, spline))?,
            _ => SplineBounds::default(),
        };
        Ok(Face { surface, same_sense, loops, spline })
    }
}

/// Samples one branch of a hyperbola from `ends.0` to `ends.1`, n pieces even in the
/// curve parameter. The branch is open, so the edge's sense cannot change which part is
/// meant: it runs from vertex to vertex. None if a vertex is not on the branch.
fn hyperbola_arc(
    frame: (V3, V3, V3),
    axes: (f64, f64),
    ends: (V3, V3),
    n: usize,
    tol: f64,
) -> Option<Vec<V3>> {
    let (c, z, x) = frame;
    let (a, b) = axes;
    let y = cross(z, x);
    let at = |t: f64| add(c, add(scale(x, a * t.cosh()), scale(y, b * t.sinh())));
    let param = |p: V3| {
        let t = (dot(sub(p, c), y) / b).asinh();
        (norm(sub(at(t), p)) <= tol).then_some(t)
    };
    let (t1, t2) = (param(ends.0)?, param(ends.1)?);
    debug_assert!(n >= 1);
    let mut out: Vec<V3> =
        (0..=n).map(|k| at(t1 + (t2 - t1) * k as f64 / n as f64)).collect();
    // The vertices are exact; keep them as they are written.
    if let Some(first) = out.first_mut() {
        *first = ends.0;
    }
    if let Some(last) = out.last_mut() {
        *last = ends.1;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyperbola_arc_runs_vertex_to_vertex_on_the_branch() {
        let frame = ([1.0, 2.0, 3.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
        let (a, b) = (2.0, 0.5);
        let on = |t: f64| [1.0 + a * t.cosh(), 2.0 + b * t.sinh(), 3.0];
        let pts = hyperbola_arc(frame, (a, b), (on(-0.7), on(1.2)), 64, 1e-9).unwrap();
        assert_eq!(pts.len(), 65);
        assert_eq!(pts[0], on(-0.7));
        assert_eq!(pts[64], on(1.2));
        for p in &pts {
            // Every sample satisfies (u/a)^2 - (v/b)^2 = 1 on the right-hand branch.
            let (u, v) = ((p[0] - 1.0) / a, (p[1] - 2.0) / b);
            assert!((u * u - v * v - 1.0).abs() < 1e-12 && u > 0.0 && (p[2] - 3.0).abs() < 1e-12);
        }
        // Reversed ends give the same points the other way round.
        let back = hyperbola_arc(frame, (a, b), (on(1.2), on(-0.7)), 64, 1e-9).unwrap();
        assert!(norm(sub(back[32], pts[32])) < 1e-12);
        // A vertex off the branch (on the other branch) is refused.
        let other = [1.0 - a * 0.3f64.cosh(), 2.0 + b * 0.3f64.sinh(), 3.0];
        assert!(hyperbola_arc(frame, (a, b), (on(0.0), other), 64, 1e-9).is_none());
    }

    #[test]
    fn gauss_legendre_integrates_polynomials() {
        let gl = gauss_legendre(6);
        let s: f64 = gl.iter().map(|(x, w)| w * x.powi(10)).sum();
        assert!((s - 2.0 / 11.0).abs() < 1e-13);
    }

    #[test]
    fn circle_fit_rejects_squares() {
        // Points along the sides of a square, not just its corners.
        let sq: Vec<V3> = (0..16)
            .map(|i| {
                let t = (i % 4) as f64 / 2.0 - 1.0;
                match i / 4 {
                    0 => [t, -1.0, 0.0],
                    1 => [1.0, t, 0.0],
                    2 => [-t, 1.0, 0.0],
                    _ => [-1.0, -t, 0.0],
                }
            })
            .collect();
        assert!(fit_circle(&sq).is_none());
        let c: Vec<V3> = (0..64)
            .map(|i| {
                let t = i as f64 / 64.0 * std::f64::consts::TAU;
                [2.0 + 3.0 * t.cos(), 1.0 + 3.0 * t.sin(), 5.0]
            })
            .collect();
        let (ctr, r) = fit_circle(&c).unwrap();
        assert!((r - 3.0).abs() < 1e-12 && norm(sub(ctr, [2.0, 1.0, 5.0])) < 1e-12);
    }
}
