//! Projection of a face's bounds onto its spline surface.
//!
//! Where a file gives an edge only as a curve in space, its place in the
//! surface's parameter plane is found by projecting samples of the edge onto
//! the surface: Gauss-Newton on the distance, started from the previous
//! sample's answer. Marching along the edge is what makes this robust; a
//! cold start per point is where a naive projection picks the wrong fold.
//! Only the first sample of a bound, or one the march loses, is found by a
//! search over the whole domain.

use crate::geometry::{dot, norm, sub, NurbsSurface, V3};
use crate::{Res, StepError};

type Uv = [f64; 2];

/// Newton steps before a projection is given up.
const NEWTON_STEPS: usize = 40;
/// Halvings of a step that does not reduce the distance.
const BACKTRACKS: usize = 12;
/// Seeds per knot span, each way, when a point is searched for from scratch.
const SEEDS_PER_SPAN: usize = 4;
/// Seeds each way at most, however many spans a surface has.
const SEEDS_MAX: usize = 96;
/// A projected sample may be this far from its edge sample, relative to the
/// extent of the bound.
const DISTANCE_TOLERANCE: f64 = 1e-3;
/// Opposite edges of the domain closer than this, relative to the surface's
/// size, mean the surface closes on itself.
const CLOSED_TOLERANCE: f64 = 1e-7;

struct Domain {
    u: (f64, f64),
    v: (f64, f64),
    /// The surface closes on itself in u: a march may leave one end of the
    /// domain and carry on from the other, with u running on unwrapped.
    periodic_u: bool,
}

impl Domain {
    /// A candidate kept where the surface is defined: free in a periodic u.
    fn clamp(&self, uv: Uv) -> Uv {
        let u = if self.periodic_u { uv[0] } else { uv[0].clamp(self.u.0, self.u.1) };
        [u, uv[1].clamp(self.v.0, self.v.1)]
    }

    /// The surface at a possibly unwrapped parameter.
    fn eval(&self, surface: &NurbsSurface, uv: Uv) -> (V3, V3, V3) {
        let period = self.u.1 - self.u.0;
        let u =
            if self.periodic_u { self.u.0 + (uv[0] - self.u.0).rem_euclid(period) } else { uv[0] };
        surface.eval(u, uv[1])
    }
}

/// Gauss-Newton from `start` towards the point of the surface nearest to
/// `target`. Returns where it stopped and how far that is from the target.
fn newton(surface: &NurbsSurface, domain: &Domain, target: V3, start: Uv) -> (Uv, f64) {
    let mut uv = domain.clamp(start);
    let mut distance = norm(sub(domain.eval(surface, uv).0, target));
    for _ in 0..NEWTON_STEPS {
        let (s, su, sv) = domain.eval(surface, uv);
        let g = sub(s, target);
        let (a, b, c) = (dot(su, su), dot(su, sv), dot(sv, sv));
        let (ru, rv) = (dot(su, g), dot(sv, g));
        let det = a * c - b * b;
        if det.abs() <= 1e-300 {
            break;
        }
        let step = [-(c * ru - b * rv) / det, -(a * rv - b * ru) / det];
        // Take the full step, or as much of it as brings the surface nearer.
        let mut fraction = 1.0;
        let mut moved = false;
        for _ in 0..BACKTRACKS {
            let next = domain.clamp([uv[0] + fraction * step[0], uv[1] + fraction * step[1]]);
            let next_distance = norm(sub(domain.eval(surface, next).0, target));
            if next_distance < distance {
                (uv, distance, moved) = (next, next_distance, true);
                break;
            }
            fraction *= 0.5;
        }
        if !moved {
            break;
        }
    }
    (uv, distance)
}

/// The best of a grid of starting points over the whole domain.
fn search(surface: &NurbsSurface, domain: &Domain, target: V3) -> (Uv, f64) {
    let count = |spans: usize| (spans * SEEDS_PER_SPAN).clamp(8, SEEDS_MAX);
    let (nu, nv) = (count(surface.u_spans().len()), count(surface.v_spans().len()));
    let at =
        |range: (f64, f64), k: usize, n: usize| range.0 + (range.1 - range.0) * k as f64 / n as f64;
    let mut best = ([domain.u.0, domain.v.0], f64::INFINITY);
    for i in 0..=nu {
        for j in 0..=nv {
            let uv = [at(domain.u, i, nu), at(domain.v, j, nv)];
            let distance = norm(sub(surface.eval(uv[0], uv[1]).0, target));
            if distance < best.1 {
                best = (uv, distance);
            }
        }
    }
    newton(surface, domain, target, best.0)
}

/// Whether the surface meets itself along opposite edges of its domain, in u
/// and in v. Such a surface has a seam, where a point has two places in the
/// parameter plane; a march has to be allowed to run across it.
pub fn closes_on_itself(surface: &NurbsSurface) -> (bool, bool) {
    const CHECKS: usize = 8;
    let (u, v) = (surface.u_range(), surface.v_range());
    let at = |range: (f64, f64), k: usize| {
        range.0 + (range.1 - range.0) * (k as f64 + 0.5) / CHECKS as f64
    };
    let size = norm(sub(surface.eval(u.0, v.0).0, surface.eval(u.1, v.1).0)).max(f64::MIN_POSITIVE);
    let apart =
        |a: Uv, b: Uv| norm(sub(surface.eval(a[0], a[1]).0, surface.eval(b[0], b[1]).0)) / size;
    let in_u = (0..CHECKS).all(|k| apart([u.0, at(v, k)], [u.1, at(v, k)]) < CLOSED_TOLERANCE);
    let in_v = (0..CHECKS).all(|k| apart([at(u, k), v.0], [at(u, k), v.1]) < CLOSED_TOLERANCE);
    (in_u, in_v)
}

/// The bound, given as samples in space, in the surface's parameter plane.
/// On a surface closed in u (`periodic_u`) the answer's u runs on past the
/// ends of the domain, so that the bound stays in one piece.
pub fn bound(surface: &NurbsSurface, points: &[V3], periodic_u: bool) -> Res<Vec<Uv>> {
    let domain = Domain { u: surface.u_range(), v: surface.v_range(), periodic_u };
    let extent = (0..3)
        .map(|k| {
            let (lo, hi) = points.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| {
                (lo.min(p[k]), hi.max(p[k]))
            });
            hi - lo
        })
        .fold(0.0, f64::max);
    // A bound of one point has no extent; the surface's own size sets a floor.
    let across =
        sub(surface.eval(domain.u.0, domain.v.0).0, surface.eval(domain.u.1, domain.v.1).0);
    let tol = (DISTANCE_TOLERANCE * extent).max(1e-9 * norm(across));
    let mut out = Vec::with_capacity(points.len());
    let mut last: Option<Uv> = None;
    for p in points {
        // March from the previous answer; search afresh if that loses the surface.
        let mut found = match last {
            Some(start) => newton(surface, &domain, *p, start),
            None => search(surface, &domain, *p),
        };
        if found.1 > tol && last.is_some() {
            found = search(surface, &domain, *p);
        }
        if found.1 > tol {
            return Err(StepError::Unsupported(format!(
                "B-spline face with a bound {:e} away from its surface",
                found.1
            )));
        }
        out.push(found.0);
        last = Some(found.0);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bicubic bump over the unit square of parameters.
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

    fn circle(n: usize) -> Vec<Uv> {
        (0..n)
            .map(|k| {
                let a = std::f64::consts::TAU * k as f64 / n as f64;
                [0.55 + 0.3 * a.cos(), 0.45 + 0.3 * a.sin()]
            })
            .collect()
    }

    #[test]
    fn a_curve_on_the_surface_comes_back_where_it_was_drawn() {
        let s = bump();
        let drawn = circle(500);
        let in_space: Vec<V3> = drawn.iter().map(|uv| s.eval(uv[0], uv[1]).0).collect();
        let found = bound(&s, &in_space, false).unwrap();
        for (want, got) in drawn.iter().zip(&found) {
            assert!((want[0] - got[0]).hypot(want[1] - got[1]) < 1e-9, "{want:?} vs {got:?}");
        }
        // The domain's own edges and corners project onto themselves.
        for uv in [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.37], [0.61, 1.0]] {
            let got = bound(&s, &[s.eval(uv[0], uv[1]).0], false).unwrap()[0];
            assert!((uv[0] - got[0]).hypot(uv[1] - got[1]) < 1e-9, "{uv:?} vs {got:?}");
        }
    }

    #[test]
    fn projected_bounds_integrate_like_the_bounds_themselves() {
        let s = bump();
        let drawn = circle(7200);
        let in_space: Vec<V3> = drawn.iter().map(|uv| s.eval(uv[0], uv[1]).0).collect();
        let direct = crate::trimmed::flux(&s, std::slice::from_ref(&drawn), false);
        let projected = crate::trimmed::flux(&s, &[bound(&s, &in_space, false).unwrap()], false);
        assert!((direct - projected).abs() < 1e-9 * direct.abs(), "{direct} vs {projected}");
    }

    #[test]
    fn a_point_off_the_surface_is_refused_and_a_closed_surface_is_noticed() {
        let s = bump();
        let mut in_space: Vec<V3> = circle(50).iter().map(|uv| s.eval(uv[0], uv[1]).0).collect();
        in_space[10][2] += 5.0;
        assert!(matches!(bound(&s, &in_space, false), Err(StepError::Unsupported(_))));
        assert_eq!(closes_on_itself(&s), (false, false));
        // A tube: the first and last rows of control points coincide.
        let knots = || vec![0.0, 0.0, 0.0, 0.25, 0.5, 0.75, 1.0, 1.0, 1.0];
        let ring = [[1.0, 0.0], [1.0, 1.0], [-1.0, 1.0], [-1.0, -1.0], [1.0, -1.0], [1.0, 0.0]];
        let cps = ring.iter().map(|p| vec![[p[0], p[1], 0.0], [p[0], p[1], 3.0]]).collect();
        let line = vec![0.0, 0.0, 1.0, 1.0];
        let tube =
            NurbsSurface::new(0, (2, 1), cps, vec![vec![1.0; 2]; 6], (knots(), line)).unwrap();
        assert_eq!(closes_on_itself(&tube), (true, false));
    }

    /// A tube closed in u: a rounded square swept 3 along z, off the origin.
    fn tube() -> NurbsSurface {
        let knots = vec![0.0, 0.0, 0.0, 0.25, 0.5, 0.75, 1.0, 1.0, 1.0];
        let ring = [[1.0, 0.0], [1.0, 1.0], [-1.0, 1.0], [-1.0, -1.0], [1.0, -1.0], [1.0, 0.0]];
        let cps = ring
            .iter()
            .map(|p| vec![[p[0] + 4.0, p[1] - 2.0, 1.0], [p[0] + 4.0, p[1] - 2.0, 4.0]])
            .collect();
        NurbsSurface::new(0, (2, 1), cps, vec![vec![1.0; 2]; 6], (knots, vec![0.0, 0.0, 1.0, 1.0]))
            .unwrap()
    }

    fn ring_in_space(s: &NurbsSurface, v: f64, forward: bool) -> Vec<V3> {
        let n = 4000;
        (0..n).map(|k| s.eval((if forward { k } else { n - k }) as f64 / n as f64, v).0).collect()
    }

    #[test]
    fn a_closed_surface_is_marched_round_its_seam() {
        let s = tube();
        // The whole tube, as two rims: each goes all the way round.
        let rims = [
            bound(&s, &ring_in_space(&s, 0.0, true), true).unwrap(),
            bound(&s, &ring_in_space(&s, 1.0, false), true).unwrap(),
        ];
        let travel = rims[0].last().unwrap()[0] - rims[0][0][0];
        assert!((travel - 1.0).abs() < 1e-2, "the bottom rim goes once round: {travel}");
        let whole = crate::trimmed::flux(&s, &rims, true);
        assert!((whole - s.flux()).abs() < 1e-6 * s.flux().abs(), "{whole} vs {}", s.flux());

        // A patch across the seam equals its two halves either side of it.
        let n = 400;
        let side = |from: Uv, to: Uv| {
            (0..n).map(move |k| {
                let t = k as f64 / n as f64;
                [from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t]
            })
        };
        let rectangle = |u: (f64, f64)| -> Vec<Uv> {
            let corners = [[u.0, 0.2], [u.1, 0.2], [u.1, 0.9], [u.0, 0.9]];
            (0..4).flat_map(|k| side(corners[k], corners[(k + 1) % 4])).collect()
        };
        let across: Vec<V3> =
            rectangle((0.8, 1.2)).iter().map(|uv| s.eval(uv[0].rem_euclid(1.0), uv[1]).0).collect();
        let marched = crate::trimmed::flux(&s, &[bound(&s, &across, true).unwrap()], true);
        let halves = crate::trimmed::flux(&s, &[rectangle((0.8, 1.0))], false)
            + crate::trimmed::flux(&s, &[rectangle((0.0, 0.2))], false);
        assert!((marched - halves).abs() < 1e-7 * halves.abs(), "{marched} vs {halves}");
    }

    #[test]
    fn a_transposed_surface_carries_the_same_flux() {
        let s = bump();
        let turned = s.transposed().unwrap();
        let (p, q) = (s.eval(0.3, 0.8).0, turned.eval(0.8, 0.3).0);
        assert!(norm(sub(p, q)) < 1e-12);
        let drawn = circle(3600);
        let mirrored: Vec<Uv> = drawn.iter().map(|uv| [uv[1], uv[0]]).collect();
        let direct = crate::trimmed::flux(&s, std::slice::from_ref(&drawn), false);
        let other = crate::trimmed::flux(&turned, &[mirrored], false);
        // The normal is reversed and so is the loop: two reversals, no change.
        assert!((direct - other).abs() < 1e-7 * direct.abs(), "{direct} vs {other}");
    }
}
