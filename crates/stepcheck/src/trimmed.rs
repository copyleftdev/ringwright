//! Flux through a trimmed B-spline face, from its bounds in the surface's
//! own parameter plane.
//!
//! The flux of the position vector is the integral of F(u, v) = S . (S_u x S_v)
//! over the region D the bounds enclose. With H(u, v) the integral of F in
//! `v` from the bottom of the surface's domain, Green's theorem gives
//!
//!   flux = - closed integral of H du
//!
//! A spline has no closed form for H, so it is integrated numerically: Gauss
//! quadrature on each knot span below `v`, where F is smooth. The boundary
//! integral is Simpson's rule on the sampled bounds.

use crate::geometry::{cross, dot, gauss_legendre, NurbsSurface};

/// Gauss points per knot span of the inner integral.
const GAUSS_POINTS: usize = 10;

struct Integrand<'a> {
    surface: &'a NurbsSurface,
    /// Knot spans in `v`, in order.
    spans: Vec<(f64, f64)>,
    gauss: Vec<(f64, f64)>,
}

impl Integrand<'_> {
    fn f(&self, u: f64, v: f64) -> f64 {
        let (s, su, sv) = self.surface.eval(u, v);
        dot(s, cross(su, sv))
    }

    /// The integral of F(u, w) for w from the bottom of the domain to `v`.
    fn h(&self, u: f64, v: f64) -> f64 {
        let mut total = 0.0;
        for (a, b) in &self.spans {
            if v <= *a {
                break;
            }
            let top = v.min(*b);
            let (mid, half) = (0.5 * (a + top), 0.5 * (top - a));
            total +=
                half * self.gauss.iter().map(|(x, w)| w * self.f(u, mid + half * x)).sum::<f64>();
        }
        total
    }
}

/// The flux through the face, in the direction of S_u x S_v. `loops` are the
/// bounds as closed polylines in (u, v), counter-clockwise about that normal;
/// each is closed back to its first point.
///
/// With `periodic_u` the surface closes on itself in `u`: a bound may run
/// past the end of the domain and carry on from its start, and one that goes
/// all the way round is closed by that, not by a jump back.
pub fn flux(surface: &NurbsSurface, loops: &[Vec<[f64; 2]>], periodic_u: bool) -> f64 {
    let integrand =
        Integrand { surface, spans: surface.v_spans(), gauss: gauss_legendre(GAUSS_POINTS) };
    let (v_lo, v_hi) = surface.v_range();
    let (u_lo, u_hi) = surface.u_range();
    let period = u_hi - u_lo;
    // Where a sample is on the surface: wrapped round a closed one, and
    // otherwise brought back to the edge if it is a hair outside.
    let place = |u: f64, v: f64| {
        let u = if periodic_u { u_lo + (u - u_lo).rem_euclid(period) } else { u.clamp(u_lo, u_hi) };
        [u, v.clamp(v_lo, v_hi)]
    };
    let h = |u: f64, v: f64| {
        let at = place(u, v);
        integrand.h(at[0], at[1])
    };
    let mut h_du = 0.0;
    for bound in loops.iter().filter(|l| l.len() >= 2) {
        let mut previous = bound[bound.len() - 1];
        let mut h_previous = h(previous[0], previous[1]);
        for point in bound {
            let h_point = h(point[0], point[1]);
            let mut du = point[0] - previous[0];
            if periodic_u {
                // The step back to the start of a bound that went round.
                du -= period * (du / period).round();
            } else {
                du = place(point[0], point[1])[0] - place(previous[0], previous[1])[0];
            }
            // A step straight up or down the parameter plane contributes nothing.
            if du != 0.0 {
                let middle = h(previous[0] + 0.5 * du, 0.5 * (previous[1] + point[1]));
                h_du += du * (h_previous + 4.0 * middle + h_point) / 6.0;
            }
            (previous, h_previous) = (*point, h_point);
        }
    }
    -h_du
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests' surfaces are open: none closes on itself.
    fn flux(surface: &NurbsSurface, loops: &[Vec<[f64; 2]>]) -> f64 {
        super::flux(surface, loops, false)
    }

    /// A bicubic bump over [0, 4] x [0, 3], away from the origin.
    fn bump() -> NurbsSurface {
        let knots = || vec![0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0];
        let height = |i: usize, j: usize| 2.0 + ((i * 7 + j * 3) % 5) as f64 * 0.4;
        let cps = (0..5)
            .map(|i| {
                (0..5).map(|j| [i as f64 + 1.0, j as f64 * 0.75 - 2.0, height(i, j)]).collect()
            })
            .collect();
        NurbsSurface::new(0, (3, 3), cps, vec![vec![1.0; 5]; 5], (knots(), knots())).unwrap()
    }

    fn rectangle(u: (f64, f64), v: (f64, f64), n: usize) -> Vec<[f64; 2]> {
        let t = |k: usize| k as f64 / n as f64;
        let mut out = Vec::new();
        out.extend((0..n).map(|k| [u.0 + (u.1 - u.0) * t(k), v.0]));
        out.extend((0..n).map(|k| [u.1, v.0 + (v.1 - v.0) * t(k)]));
        out.extend((0..n).map(|k| [u.1 + (u.0 - u.1) * t(k), v.1]));
        out.extend((0..n).map(|k| [u.0, v.1 + (v.0 - v.1) * t(k)]));
        out
    }

    #[test]
    fn the_whole_domain_matches_direct_quadrature() {
        let s = bump();
        let whole = flux(&s, &[rectangle((0.0, 1.0), (0.0, 1.0), 200)]);
        assert!((whole - s.flux()).abs() < 1e-7 * s.flux().abs(), "{whole} vs {}", s.flux());
    }

    #[test]
    fn splitting_a_face_does_not_change_the_total() {
        let s = bump();
        let whole = s.flux();
        // Two pieces along a slanted line, which is not a parameter line.
        let n = 400;
        let cut: Vec<[f64; 2]> =
            (0..=n).map(|k| [0.3 + 0.4 * k as f64 / n as f64, k as f64 / n as f64]).collect();
        // Bounds must be sampled densely: straight edges too.
        let run = |from: [f64; 2], to: [f64; 2]| {
            (0..n).map(move |k| {
                let t = k as f64 / n as f64;
                [from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t]
            })
        };
        let mut left: Vec<[f64; 2]> = run([0.0, 0.0], [0.3, 0.0]).collect();
        left.extend(cut.iter().copied());
        left.extend(run([0.7, 1.0], [0.0, 1.0]).skip(1));
        left.extend(run([0.0, 1.0], [0.0, 0.0]));
        let mut right: Vec<[f64; 2]> = cut.iter().rev().copied().collect();
        right.extend(run([0.3, 0.0], [1.0, 0.0]).skip(1));
        right.extend(run([1.0, 0.0], [1.0, 1.0]));
        right.extend(run([1.0, 1.0], [0.7, 1.0]));
        let sum = flux(&s, &[left]) + flux(&s, &[right]);
        assert!((sum - whole).abs() < 1e-7 * whole.abs(), "{sum} vs {whole}");
    }

    #[test]
    fn a_disc_in_the_parameter_plane_matches_polar_integration() {
        let s = bump();
        let (cu, cv, r) = (0.55, 0.45, 0.3);
        // Dense enough that the polygon is the disc to better than 1e-6.
        let n = 7200;
        let circle: Vec<[f64; 2]> = (0..n)
            .map(|k| {
                let a = std::f64::consts::TAU * k as f64 / n as f64;
                [cu + r * a.cos(), cv + r * a.sin()]
            })
            .collect();
        let got = flux(&s, std::slice::from_ref(&circle));
        let steps = 900;
        let mut want = 0.0;
        for i in 0..steps {
            for j in 0..steps {
                let rho = r * (i as f64 + 0.5) / steps as f64;
                let a = std::f64::consts::TAU * (j as f64 + 0.5) / steps as f64;
                let (su, sv) = (cu + rho * a.cos(), cv + rho * a.sin());
                let (p, pu, pv) = s.eval(su, sv);
                want += dot(p, cross(pu, pv))
                    * rho
                    * (r / steps as f64)
                    * (std::f64::consts::TAU / steps as f64);
            }
        }
        assert!((got - want).abs() < 1e-5 * want.abs(), "{got} vs {want}");
        // A hole is the same loop the other way round.
        let hole: Vec<[f64; 2]> = circle.into_iter().rev().collect();
        let with_hole = flux(&s, &[rectangle((0.0, 1.0), (0.0, 1.0), 200), hole]);
        assert!((with_hole - (s.flux() - want)).abs() < 1e-5 * want.abs());
    }

    #[test]
    fn inserting_a_knot_does_not_change_the_result() {
        // The same bilinear patch with and without an extra knot in v.
        let corners = [[[1.0, 0.0, 1.0], [1.0, 3.0, 2.0]], [[5.0, 0.0, 1.5], [5.0, 3.0, 4.0]]];
        let plain_cps = corners.iter().map(|row| row.to_vec()).collect();
        let line = || vec![0.0, 0.0, 1.0, 1.0];
        let plain =
            NurbsSurface::new(0, (1, 1), plain_cps, vec![vec![1.0; 2]; 2], (line(), line()))
                .unwrap();
        let mid = |a: [f64; 3], b: [f64; 3]| {
            [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1]), 0.5 * (a[2] + b[2])]
        };
        let refined_cps =
            corners.iter().map(|row| vec![row[0], mid(row[0], row[1]), row[1]]).collect();
        let refined_knots = vec![0.0, 0.0, 0.5, 1.0, 1.0];
        let refined = NurbsSurface::new(
            0,
            (1, 1),
            refined_cps,
            vec![vec![1.0; 3]; 2],
            (line(), refined_knots),
        )
        .unwrap();
        let triangle = [[0.1, 0.1], [0.9, 0.2], [0.4, 0.95]];
        let dense: Vec<[f64; 2]> = (0..3)
            .flat_map(|k| {
                let (a, b) = (triangle[k], triangle[(k + 1) % 3]);
                (0..200).map(move |i| {
                    [
                        a[0] + (b[0] - a[0]) * i as f64 / 200.0,
                        a[1] + (b[1] - a[1]) * i as f64 / 200.0,
                    ]
                })
            })
            .collect();
        let (a, b) = (flux(&plain, std::slice::from_ref(&dense)), flux(&refined, &[dense]));
        assert!((a - b).abs() < 1e-9 * a.abs(), "{a} vs {b}");
    }
}
