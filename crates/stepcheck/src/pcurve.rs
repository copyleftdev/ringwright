//! The bounds of a spline face in its surface's parameter plane, taken from
//! the file's own parameter-space curves (PCURVE).
//!
//! A STEP file may give each edge of a face twice: as a curve in space and as
//! a curve in the (u, v) plane of the face's surface. With the second form a
//! trimmed spline face can be integrated without projecting points onto it.
//! Where a file does not carry them, this module reports that and the face
//! is handled, or refused, some other way.

use crate::geometry::{norm, sub, Model, NurbsSurface, V3};
use crate::parse::Val;
use crate::{Res, StepError};

/// Samples along one edge in the parameter plane.
const SAMPLES_PER_CURVE: usize = 512;
/// Steps of the coarse scan and of the refinement when a vertex is located
/// on a parameter-space curve.
const SCAN_STEPS: usize = 256;
const REFINE_STEPS: usize = 60;
/// A parameter-space curve's ends must map to the edge's vertices this
/// closely, relative to the model's size.
const VERTEX_TOLERANCE: f64 = 1e-4;
/// Consecutive edges must meet this closely in the parameter plane, relative
/// to the size of the surface's domain.
const JOINT_TOLERANCE: f64 = 1e-3;
/// Samples in all the bounds of one face.
const FACE_SAMPLES_MAX: usize = 1 << 20;

type Uv = [f64; 2];

fn gap(a: Uv, b: Uv) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// A curve in the parameter plane, with the parameter range worth searching.
struct Curve2d {
    at: Box<dyn Fn(f64) -> Uv>,
    range: (f64, f64),
}

/// The parameter in `range` where `distance` is least: a coarse scan, then a
/// golden-section search around the best sample.
fn least(range: (f64, f64), distance: &dyn Fn(f64) -> f64) -> f64 {
    const GOLDEN: f64 = 0.618_033_988_749_894_9;
    let step = (range.1 - range.0) / SCAN_STEPS as f64;
    let best = (0..=SCAN_STEPS)
        .map(|k| range.0 + step * k as f64)
        .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
        .unwrap_or(range.0);
    let (mut lo, mut hi) = ((best - step).max(range.0), (best + step).min(range.1));
    for _ in 0..REFINE_STEPS {
        let (a, b) = (hi - GOLDEN * (hi - lo), lo + GOLDEN * (hi - lo));
        if distance(a) < distance(b) {
            hi = b;
        } else {
            lo = a;
        }
    }
    0.5 * (lo + hi)
}

impl Model<'_> {
    /// A line in the parameter plane: point, direction and magnitude. It is
    /// unbounded as written; only the part over the surface's domain matters.
    fn line_2d(&self, id: u64, surface: &NurbsSurface) -> Res<Option<Curve2d>> {
        let Some(args) = self.file.get(id)?.part("LINE") else { return Ok(None) };
        let reference = |i: usize| args.get(i).and_then(Val::as_ref_id);
        let (Some(point), Some(vector)) = (reference(1), reference(2)) else { return Ok(None) };
        let vector_args = self.file.get(vector)?.part("VECTOR");
        let direction = vector_args.and_then(|a| a.get(1)).and_then(Val::as_ref_id);
        let magnitude = vector_args.and_then(|a| a.get(2)).and_then(Val::as_num);
        let (Some(direction), Some(magnitude)) = (direction, magnitude) else { return Ok(None) };
        let (p, d) = (self.point(point)?, self.direction(direction)?);
        let (du, dv) = (d[0] * magnitude, d[1] * magnitude);
        // The stretch of the line that lies over the domain, with a margin.
        let ((u0, u1), (v0, v1)) = (surface.u_range(), surface.v_range());
        let mut range = (f64::NEG_INFINITY, f64::INFINITY);
        for (origin, rate, lo, hi) in [(p[0], du, u0, u1), (p[1], dv, v0, v1)] {
            if rate != 0.0 {
                let margin = 0.01 * (hi - lo);
                let (a, b) = ((lo - margin - origin) / rate, (hi + margin - origin) / rate);
                range = (range.0.max(a.min(b)), range.1.min(a.max(b)));
            }
        }
        if !(range.0.is_finite() && range.1.is_finite() && range.0 < range.1) {
            return Ok(None);
        }
        Ok(Some(Curve2d { at: Box::new(move |t| [p[0] + du * t, p[1] + dv * t]), range }))
    }

    /// The 2D curves this edge has on the given surface.
    fn parameter_curves(&self, geometry: u64, surface: (u64, &NurbsSurface)) -> Res<Vec<Curve2d>> {
        let inst = self.file.get(geometry)?;
        let Some(args) = inst.part("SURFACE_CURVE").or_else(|| inst.part("SEAM_CURVE")) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for associated in args.get(2).and_then(Val::as_refs).unwrap_or_default() {
            let Some(pcurve) = self.file.get(associated)?.part("PCURVE") else { continue };
            if pcurve.get(1).and_then(Val::as_ref_id) != Some(surface.0) {
                continue;
            }
            // PCURVE -> DEFINITIONAL_REPRESENTATION -> its one 2D curve.
            let Some(representation) = pcurve.get(2).and_then(Val::as_ref_id) else { continue };
            let items = self
                .file
                .get(representation)?
                .part("DEFINITIONAL_REPRESENTATION")
                .and_then(|a| a.get(1));
            let Some(curve) = items.and_then(Val::as_refs).and_then(|refs| refs.first().copied())
            else {
                continue;
            };
            let curve_inst = self.file.get(curve)?;
            if curve_inst.part("B_SPLINE_CURVE_WITH_KNOTS").is_some() {
                let spline = self.nurbs_curve(curve, curve_inst)?;
                let range = spline.range();
                out.push(Curve2d { at: Box::new(move |t| spline.point_2d(t)), range });
            } else if let Some(line) = self.line_2d(curve, surface.1)? {
                out.push(line);
            } else {
                // Conics in the parameter plane are not read yet.
                return Ok(Vec::new());
            }
        }
        Ok(out)
    }

    /// Every way this edge can be drawn in the parameter plane, each from the
    /// edge's start vertex to its end vertex. A seam has two.
    fn edge_in_parameters(&self, edge: u64, surface: (u64, &NurbsSurface)) -> Res<Vec<Vec<Uv>>> {
        let a = self
            .file
            .get(edge)?
            .part("EDGE_CURVE")
            .ok_or_else(|| StepError::Parse(format!("#{edge}: EDGE_CURVE")))?;
        let reference = |i: usize| a.get(i).and_then(Val::as_ref_id);
        let (Some(start), Some(end), Some(geometry)) = (reference(1), reference(2), reference(3))
        else {
            return Err(StepError::Parse(format!("#{edge}: malformed EDGE_CURVE")));
        };
        let ends = (self.vertex(start)?, self.vertex(end)?);
        let same = a.get(4).and_then(Val::as_bool).unwrap_or(true);
        let tol = VERTEX_TOLERANCE * (1.0 + norm(ends.0) + norm(ends.1));
        let closed = norm(sub(ends.0, ends.1)) <= tol;
        let mut out = Vec::new();
        for curve in self.parameter_curves(geometry, surface)? {
            // A parameter-space curve may stray a hair outside the surface's
            // domain, where the surface is not defined.
            let ((u0, u1), (v0, v1)) = (surface.1.u_range(), surface.1.v_range());
            let on_domain = |t: f64| {
                let uv = (curve.at)(t);
                [uv[0].clamp(u0, u1), uv[1].clamp(v0, v1)]
            };
            // More than a hair outside means the curve is drawn on a
            // neighbouring period of a closed surface; projection handles that.
            let margin = 1e-6 * (u1 - u0).hypot(v1 - v0);
            let strays = (0..=SCAN_STEPS).any(|k| {
                let t =
                    curve.range.0 + (curve.range.1 - curve.range.0) * k as f64 / SCAN_STEPS as f64;
                gap((curve.at)(t), on_domain(t)) > margin
            });
            if strays {
                continue;
            }
            let miss = |t: f64, to: V3| {
                let uv = on_domain(t);
                norm(sub(surface.1.eval(uv[0], uv[1]).0, to))
            };
            // A curve may run past the edge: find where each vertex is on it.
            let (from, to) = if closed {
                if same {
                    curve.range
                } else {
                    (curve.range.1, curve.range.0)
                }
            } else {
                (least(curve.range, &|t| miss(t, ends.0)), least(curve.range, &|t| miss(t, ends.1)))
            };
            if miss(from, ends.0) > tol || miss(to, ends.1) > tol {
                continue;
            }
            let pieces = SAMPLES_PER_CURVE;
            out.push(
                (0..=pieces)
                    .map(|k| on_domain(from + (to - from) * k as f64 / pieces as f64))
                    .collect(),
            );
        }
        Ok(out)
    }

    /// One bound as a closed polyline in the parameter plane, or `None` when
    /// an edge has no usable parameter-space curve or the edges do not meet.
    fn bound_in_parameters(
        &self,
        edge_loop: u64,
        surface: (u64, &NurbsSurface),
    ) -> Res<Option<Vec<Uv>>> {
        let Some(edges) = self
            .file
            .get(edge_loop)?
            .part("EDGE_LOOP")
            .and_then(|a| a.get(1))
            .and_then(Val::as_refs)
        else {
            return Ok(None);
        };
        let mut options: Vec<Vec<Vec<Uv>>> = Vec::with_capacity(edges.len());
        for oriented in edges {
            let a = self.file.get(oriented)?.part("ORIENTED_EDGE");
            let (Some(edge), Some(along)) = (
                a.and_then(|a| a.get(3)).and_then(Val::as_ref_id),
                a.and_then(|a| a.get(4)).and_then(Val::as_bool),
            ) else {
                return Ok(None);
            };
            let mut ways = self.edge_in_parameters(edge, surface)?;
            if !along {
                ways.iter_mut().for_each(|w| w.reverse());
            }
            if ways.is_empty() {
                return Ok(None);
            }
            options.push(ways);
        }
        Ok(join(&options, surface.1))
    }

    /// The bounds of a spline face in its parameter plane, each given as the
    /// edge loop and whether the bound runs along it. `None` when the file
    /// does not carry what is needed.
    pub(crate) fn bounds_in_parameters(
        &self,
        bounds: &[(u64, bool)],
        surface: (u64, &NurbsSurface),
    ) -> Res<Option<Vec<Vec<Uv>>>> {
        let mut loops = Vec::with_capacity(bounds.len());
        let mut samples = 0;
        for (edge_loop, along) in bounds {
            let Some(mut uv) = self.bound_in_parameters(*edge_loop, surface)? else {
                return Ok(None);
            };
            if !along {
                uv.reverse();
            }
            samples += uv.len();
            if samples > FACE_SAMPLES_MAX {
                return Err(StepError::Unsupported(format!(
                    "face bound with more than {FACE_SAMPLES_MAX} samples"
                )));
            }
            loops.push(uv);
        }
        Ok(Some(loops))
    }
}

/// Chooses one drawing of each edge so that consecutive edges meet, and
/// joins them. `None` when they do not close.
fn join(options: &[Vec<Vec<Uv>>], surface: &NurbsSurface) -> Option<Vec<Uv>> {
    let ((u0, u1), (v0, v1)) = (surface.u_range(), surface.v_range());
    let tol = JOINT_TOLERANCE * (u1 - u0).hypot(v1 - v0);
    let ends = |way: &Vec<Uv>| Some((*way.first()?, *way.last()?));
    // The first edge is fixed last, once it is known where the loop returns to.
    let mut chosen: Vec<&Vec<Uv>> = Vec::with_capacity(options.len());
    for start in options.first()? {
        chosen.clear();
        chosen.push(start);
        let mut at = ends(start)?.1;
        for ways in options.iter().skip(1) {
            let best = ways.iter().min_by(|a, b| {
                let (da, db) = (
                    ends(a).map_or(f64::INFINITY, |e| gap(e.0, at)),
                    ends(b).map_or(f64::INFINITY, |e| gap(e.0, at)),
                );
                da.total_cmp(&db)
            })?;
            if gap(ends(best)?.0, at) > tol {
                chosen.clear();
                break;
            }
            at = ends(best)?.1;
            chosen.push(best);
        }
        if chosen.len() == options.len() && gap(at, ends(start)?.0) <= tol {
            // Consecutive edges share their joint; keep it once.
            return Some(
                chosen.iter().flat_map(|way| way.iter().take(way.len() - 1).copied()).collect(),
            );
        }
    }
    None
}
