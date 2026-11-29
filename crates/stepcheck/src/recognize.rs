//! Recognition of canonical surfaces written as B-splines.
//!
//! A CAD system may export a cylinder, cone, sphere or torus as a rational
//! B-spline. Such a surface is found here by sampling points and normals and
//! fitting, and is then treated as what it is: exactly, and with any trimming.
//! A surface is recognised only when every sample fits to `FIT_TOLERANCE` of
//! the surface's size; a spline that merely approximates a cylinder stays a
//! spline.

use crate::geometry::{add, cross, dot, norm, scale, sub, NurbsSurface, Surface, V3};
use crate::revolved::{Frame, Kind};

/// Samples per parameter direction.
const GRID: usize = 8;
/// A sample may be this far from the fitted surface, relative to its size.
const FIT_TOLERANCE: f64 = 1e-8;
/// Jacobi sweeps before the eigen-solver gives up; it converges in under ten.
const SWEEPS_MAX: usize = 60;
/// Largest system solved here: the six Pluecker coordinates of an axis.
const N_MAX: usize = 6;

type Matrix = [[f64; N_MAX]; N_MAX];

struct Sample {
    p: V3,
    /// Unit normal, S_u x S_v.
    n: V3,
}

fn unit(v: V3) -> Option<V3> {
    let len = norm(v);
    (len > 0.0 && len.is_finite()).then(|| scale(v, 1.0 / len))
}

fn samples(s: &NurbsSurface) -> Vec<Sample> {
    let ((u0, u1), (v0, v1)) = (s.u_range(), s.v_range());
    let at = |lo: f64, hi: f64, k: usize| lo + (hi - lo) * (k as f64 + 0.5) / GRID as f64;
    let mut out = Vec::with_capacity(GRID * GRID);
    for i in 0..GRID {
        for j in 0..GRID {
            let (p, su, sv) = s.eval(at(u0, u1, i), at(v0, v1, j));
            // A pole or an apex has no normal; the fit does without it.
            if let Some(n) = unit(cross(su, sv)) {
                out.push(Sample { p, n });
            }
        }
    }
    out
}

/// Eigenvalues (ascending) and eigenvectors of a symmetric matrix of order
/// `n`, by cyclic Jacobi rotations.
fn eigen(mut a: Matrix, n: usize) -> Vec<(f64, [f64; N_MAX])> {
    let mut v: Matrix = [[0.0; N_MAX]; N_MAX];
    for (i, row) in v.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    for _ in 0..SWEEPS_MAX {
        let off: f64 = (0..n)
            .flat_map(|i| (0..n).filter(move |j| *j != i).map(move |j| (i, j)))
            .map(|(i, j)| a[i][j].abs())
            .sum();
        let diagonal: f64 = (0..n).map(|i| a[i][i].abs()).sum();
        if off <= 1e-15 * diagonal {
            break;
        }
        for p in 0..n {
            for q in p + 1..n {
                if a[p][q] == 0.0 {
                    continue;
                }
                let theta = 0.5 * (2.0 * a[p][q]).atan2(a[q][q] - a[p][p]);
                let (s, c) = theta.sin_cos();
                // Rotate columns p and q, then rows p and q.
                for row in a.iter_mut().take(n) {
                    (row[p], row[q]) = (c * row[p] - s * row[q], s * row[p] + c * row[q]);
                }
                let (row_p, row_q) = (a[p], a[q]);
                for (k, (x, y)) in row_p.iter().zip(&row_q).enumerate().take(n) {
                    (a[p][k], a[q][k]) = (c * x - s * y, s * x + c * y);
                }
                for row in v.iter_mut().take(n) {
                    (row[p], row[q]) = (c * row[p] - s * row[q], s * row[p] + c * row[q]);
                }
            }
        }
    }
    let mut pairs: Vec<(f64, [f64; N_MAX])> = (0..n)
        .map(|k| {
            let mut vector = [0.0; N_MAX];
            for (i, slot) in vector.iter_mut().enumerate().take(n) {
                *slot = v[i][k];
            }
            (a[k][k], vector)
        })
        .collect();
    pairs.sort_by(|x, y| x.0.total_cmp(&y.0));
    pairs
}

/// The sum of `row^T row` over rows of length `n`.
fn gram(rows: impl Iterator<Item = [f64; N_MAX]>, n: usize) -> Matrix {
    let mut m: Matrix = [[0.0; N_MAX]; N_MAX];
    for row in rows {
        for i in 0..n {
            for j in 0..n {
                m[i][j] += row[i] * row[j];
            }
        }
    }
    m
}

/// Least-squares circle or sphere through points of dimension `dim`: centre
/// and radius, from |q|^2 = 2 c.q + k. `None` when the points do not
/// determine one.
fn fit_round(points: &[[f64; 3]], dim: usize) -> Option<([f64; 3], f64)> {
    // Solve the normal equations of [2q, 1] (c, k) = |q|^2 by elimination.
    let n = dim + 1;
    let mut m = [[0.0; 5]; 4];
    for q in points {
        let mut row = [0.0; 5];
        for k in 0..dim {
            row[k] = 2.0 * q[k];
        }
        row[dim] = 1.0;
        row[4] = (0..dim).map(|k| q[k] * q[k]).sum();
        for i in 0..n {
            for j in 0..n {
                m[i][j] += row[i] * row[j];
            }
            m[i][4] += row[i] * row[4];
        }
    }
    for col in 0..n {
        let pivot = (col..n).max_by(|a, b| m[*a][col].abs().total_cmp(&m[*b][col].abs()))?;
        m.swap(col, pivot);
        if m[col][col].abs() < 1e-12 * m[0][0].abs().max(1.0) {
            return None;
        }
        for row in 0..n {
            if row != col {
                let factor = m[row][col] / m[col][col];
                let pivot_row = m[col];
                for (cell, above) in m[row].iter_mut().zip(&pivot_row).skip(col) {
                    *cell -= factor * above;
                }
            }
        }
    }
    let mut centre = [0.0; 3];
    for k in 0..dim {
        centre[k] = m[k][4] / m[k][k];
    }
    let squared = m[dim][4] / m[dim][dim] + centre.iter().map(|c| c * c).sum::<f64>();
    (squared > 0.0).then(|| (centre, squared.sqrt()))
}

/// Any unit vector perpendicular to `z`.
fn perpendicular(z: V3) -> V3 {
    let least = (0..3).min_by(|a, b| z[*a].abs().total_cmp(&z[*b].abs())).unwrap_or(0);
    let mut e = [0.0; 3];
    e[least] = 1.0;
    unit(cross(z, e)).unwrap_or([1.0, 0.0, 0.0])
}

/// Whether the spline's normals point against `outward` at every sample.
/// `None` when they do not agree among themselves.
fn reversed(samples: &[Sample], outward: impl Fn(&Sample) -> V3) -> Option<bool> {
    let against = samples.iter().filter(|s| dot(s.n, outward(s)) < 0.0).count();
    match against {
        0 => Some(false),
        n if n == samples.len() => Some(true),
        _ => None,
    }
}

fn plane(samples: &[Sample], tol: f64) -> Option<(Surface, bool)> {
    let first = samples.first()?;
    let flat = samples
        .iter()
        .all(|s| norm(sub(s.n, first.n)) < 1e-9 && dot(sub(s.p, first.p), first.n).abs() < tol);
    flat.then_some((Surface::Plane { z: first.n }, false))
}

fn sphere(samples: &[Sample], tol: f64) -> Option<(Surface, bool)> {
    let points: Vec<V3> = samples.iter().map(|s| s.p).collect();
    let (c, r) = fit_round(&points, 3)?;
    if !samples.iter().all(|s| (norm(sub(s.p, c)) - r).abs() < tol) {
        return None;
    }
    let flip = reversed(samples, |s| sub(s.p, c))?;
    let frame = Frame { o: c, z: [0.0, 0.0, 1.0], x: [1.0, 0.0, 0.0] };
    Some((Surface::Revolved { frame, kind: Kind::Sphere { r } }, flip))
}

/// Height along the axis and distance from it, for a point and an axis
/// through `a` with unit direction `d`.
fn profile(p: V3, a: V3, d: V3) -> (f64, f64, V3) {
    let rel = sub(p, a);
    let h = dot(rel, d);
    let radial = sub(rel, scale(d, h));
    (h, norm(radial), radial)
}

fn cylinder(samples: &[Sample], tol: f64) -> Option<(Surface, bool)> {
    // Every normal of a cylinder is perpendicular to its axis.
    let rows = samples.iter().map(|s| [s.n[0], s.n[1], s.n[2], 0.0, 0.0, 0.0]);
    let pairs = eigen(gram(rows, 3), 3);
    let (least, axis) = pairs.first()?;
    if *least > 1e-18 * samples.len() as f64 {
        return None;
    }
    let d = unit([axis[0], axis[1], axis[2]])?;
    let x = perpendicular(d);
    let y = cross(d, x);
    let flat: Vec<V3> = samples.iter().map(|s| [dot(s.p, x), dot(s.p, y), 0.0]).collect();
    let (c, r) = fit_round(&flat, 2)?;
    let o = add(scale(x, c[0]), scale(y, c[1]));
    if !samples.iter().all(|s| (profile(s.p, o, d).1 - r).abs() < tol) {
        return None;
    }
    let flip = reversed(samples, |s| profile(s.p, o, d).2)?;
    Some((Surface::Revolved { frame: Frame { o, z: d, x }, kind: Kind::Cylinder { r } }, flip))
}

/// The axis that every normal line of a surface of revolution meets, as a
/// point on it and a unit direction. `None` when no single axis fits.
fn revolution_axis(samples: &[Sample]) -> Option<(V3, V3)> {
    // A line with direction d and moment m = a x d meets the line through p
    // along n when n.m + (p x n).d = 0: linear in (d, m).
    let rows = samples.iter().map(|s| {
        let moment = cross(s.p, s.n);
        [moment[0], moment[1], moment[2], s.n[0], s.n[1], s.n[2]]
    });
    let pairs = eigen(gram(rows, 6), 6);
    let (least, line) = pairs.first()?;
    let (second, _) = pairs.get(1)?;
    // One axis, and only one: a single eigenvalue at zero.
    let total: f64 = pairs.iter().map(|p| p.0).sum();
    if *least > 1e-14 * total || *second < 1e-9 * total {
        return None;
    }
    let (d, m) = ([line[0], line[1], line[2]], [line[3], line[4], line[5]]);
    let len = norm(d);
    if len < 1e-9 {
        return None;
    }
    let d = scale(d, 1.0 / len);
    Some((cross(d, scale(m, 1.0 / len)), d))
}

fn cone(samples: &[Sample], axis: (V3, V3), tol: f64) -> Option<(Surface, bool)> {
    let (a, mut d) = axis;
    // Least-squares line rho = r0 + t h.
    let hr: Vec<(f64, f64)> =
        samples.iter().map(|s| profile(s.p, a, d)).map(|(h, rho, _)| (h, rho)).collect();
    let n = hr.len() as f64;
    let (sh, sr) = hr.iter().fold((0.0, 0.0), |(x, y), q| (x + q.0, y + q.1));
    let (shh, shr) = hr.iter().fold((0.0, 0.0), |(x, y), q| (x + q.0 * q.0, y + q.0 * q.1));
    let spread = n * shh - sh * sh;
    if spread.abs() < 1e-12 * shh.abs().max(1.0) {
        return None;
    }
    let mut t = (n * shr - sh * sr) / spread;
    let r0 = (sr - t * sh) / n;
    if t.abs() < 1e-9 || !hr.iter().all(|(h, rho)| (rho - (r0 + t * h)).abs() < tol) {
        return None;
    }
    // The radius grows along +z in the canonical form. Start at the lowest sample.
    let mut lowest = hr.iter().map(|q| q.0).fold(f64::INFINITY, f64::min);
    let mut r = r0 + t * lowest;
    if t < 0.0 {
        let highest = hr.iter().map(|q| q.0).fold(f64::NEG_INFINITY, f64::max);
        r = r0 + t * highest;
        (d, t, lowest) = (scale(d, -1.0), -t, -highest);
    }
    if r < 0.0 {
        return None;
    }
    let o = add(a, scale(d, lowest));
    let flip = reversed(samples, |s| profile(s.p, o, d).2)?;
    let frame = Frame { o, z: d, x: perpendicular(d) };
    Some((Surface::Revolved { frame, kind: Kind::Cone { r, t } }, flip))
}

fn torus(samples: &[Sample], axis: (V3, V3), tol: f64) -> Option<(Surface, bool)> {
    let (a, d) = axis;
    let hr: Vec<V3> =
        samples.iter().map(|s| profile(s.p, a, d)).map(|(h, rho, _)| [h, rho, 0.0]).collect();
    let (c, minor) = fit_round(&hr, 2)?;
    let (height, major) = (c[0], c[1]);
    let on_tube = |q: &V3| ((q[0] - height).hypot(q[1] - major) - minor).abs() < tol;
    if major <= minor || !hr.iter().all(on_tube) {
        return None;
    }
    let o = add(a, scale(d, height));
    let flip = reversed(samples, |s| {
        let (h, rho, radial) = profile(s.p, o, d);
        // Away from the tube's centre circle.
        add(scale(radial, (rho - major) / rho.max(f64::MIN_POSITIVE)), scale(d, h))
    })?;
    let frame = Frame { o, z: d, x: perpendicular(d) };
    Some((Surface::Revolved { frame, kind: Kind::Torus { major, minor } }, flip))
}

/// The canonical surface a B-spline is, if it is one, and whether the
/// spline's normal is opposite to the canonical one.
pub fn canonical(s: &NurbsSurface) -> Option<(Surface, bool)> {
    let samples = samples(s);
    if samples.len() < GRID * GRID / 2 {
        return None;
    }
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for sample in &samples {
        for k in 0..3 {
            lo[k] = lo[k].min(sample.p[k]);
            hi[k] = hi[k].max(sample.p[k]);
        }
    }
    let tol = FIT_TOLERANCE * norm(sub(hi, lo)).max(f64::MIN_POSITIVE);
    plane(&samples, tol)
        .or_else(|| sphere(&samples, tol))
        .or_else(|| cylinder(&samples, tol))
        .or_else(|| {
            let axis = revolution_axis(&samples)?;
            cone(&samples, axis, tol).or_else(|| torus(&samples, axis, tol))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f64 = std::f64::consts::FRAC_1_SQRT_2;
    /// Control points and weights of a quarter circle of radius 1.
    const ARC: [([f64; 2], f64); 3] = [([1.0, 0.0], 1.0), ([1.0, 1.0], W), ([0.0, 1.0], 1.0)];
    const MOVE: V3 = [3.0, -2.0, 5.0];

    /// A surface of revolution about an axis through `MOVE` along a tilted
    /// direction: the profile's control points are (distance, height, weight).
    fn revolve(profile: &[(f64, f64, f64)], degree_v: usize, knots_v: Vec<f64>) -> NurbsSurface {
        let z = unit([1.0, 2.0, 2.0]).unwrap();
        let x = perpendicular(z);
        let y = cross(z, x);
        let place = |r: f64, h: f64, a: [f64; 2]| {
            add(MOVE, add(add(scale(x, r * a[0]), scale(y, r * a[1])), scale(z, h)))
        };
        let cps = ARC
            .iter()
            .map(|(a, _)| profile.iter().map(|(r, h, _)| place(*r, *h, *a)).collect())
            .collect();
        let weights =
            ARC.iter().map(|(_, wa)| profile.iter().map(|(_, _, wp)| wa * wp).collect()).collect();
        let knots_u = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        NurbsSurface::new(0, (2, degree_v), cps, weights, (knots_u, knots_v)).unwrap()
    }

    fn line() -> Vec<f64> {
        vec![0.0, 0.0, 1.0, 1.0]
    }

    fn arc() -> Vec<f64> {
        vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
    }

    fn kind_of(s: &NurbsSurface) -> Option<Kind> {
        match canonical(s)? {
            (Surface::Revolved { kind, .. }, _) => Some(kind),
            _ => None,
        }
    }

    #[test]
    fn exact_conics_written_as_splines_are_recognised() {
        let cylinder = revolve(&[(3.0, 0.0, 1.0), (3.0, 4.0, 1.0)], 1, line());
        assert!(matches!(kind_of(&cylinder), Some(Kind::Cylinder { r }) if (r - 3.0).abs() < 1e-9));

        let cone = revolve(&[(5.0, 1.0, 1.0), (2.0, 7.0, 1.0)], 1, line());
        let Some(Kind::Cone { r, t }) = kind_of(&cone) else { panic!("not a cone") };
        // Narrowing upwards as written, so the canonical axis points the other
        // way, and its origin is at the sample nearest the narrow end.
        assert!((t - 0.5).abs() < 1e-9 && r > 2.0 && r < 2.5, "r {r} t {t}");

        let sphere = revolve(&[(4.0, 0.0, 1.0), (4.0, 4.0, W), (0.0, 4.0, 1.0)], 2, arc());
        assert!(matches!(kind_of(&sphere), Some(Kind::Sphere { r }) if (r - 4.0).abs() < 1e-9));

        let torus = revolve(&[(8.0, 0.0, 1.0), (8.0, 2.0, W), (6.0, 2.0, 1.0)], 2, arc());
        let Some(Kind::Torus { major, minor }) = kind_of(&torus) else { panic!("not a torus") };
        assert!((major - 6.0).abs() < 1e-9 && (minor - 2.0).abs() < 1e-9, "{major} {minor}");
    }

    #[test]
    fn the_recognised_frame_puts_the_samples_on_the_surface() {
        let torus = revolve(&[(8.0, 0.0, 1.0), (8.0, 2.0, W), (6.0, 2.0, 1.0)], 2, arc());
        let Some((Surface::Revolved { frame, kind: Kind::Torus { major, minor } }, flip)) =
            canonical(&torus)
        else {
            panic!("not a torus")
        };
        assert!(!flip, "u about the axis, v up the tube: the normal points out of the tube");
        assert!(norm(sub(frame.o, MOVE)) < 1e-9, "centre {:?}", frame.o);
        for s in samples(&torus) {
            let (h, rho, _) = profile(s.p, frame.o, frame.z);
            assert!(((rho - major).hypot(h) - minor).abs() < 1e-9);
        }
    }

    #[test]
    fn planes_and_freeform_patches() {
        let flat = |heights: [[f64; 2]; 2]| {
            let cps = (0..2)
                .map(|i| (0..2).map(|j| [i as f64 * 4.0, j as f64 * 3.0, heights[i][j]]).collect())
                .collect();
            NurbsSurface::new(0, (1, 1), cps, vec![vec![1.0; 2]; 2], (line(), line())).unwrap()
        };
        assert!(matches!(
            canonical(&flat([[1.0, 1.0], [1.0, 1.0]])),
            Some((Surface::Plane { .. }, false))
        ));
        // One corner lifted: a doubly ruled saddle, which is none of the five.
        assert!(canonical(&flat([[0.0, 0.0], [0.0, 1.0]])).is_none());
        // A cylinder that is only nearly one stays a spline.
        let nearly = revolve(&[(3.0, 0.0, 1.0), (3.0 + 1e-5, 4.0, 1.0)], 1, line());
        assert!(!matches!(kind_of(&nearly), Some(Kind::Cylinder { .. })));
    }
}
