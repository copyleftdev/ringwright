//! Geometry of a closed profile: straight edges and circular arcs.
//!
//! Edge `i` of a profile runs from point `i` to point `i + 1`. It is a
//! straight line unless an arc is given for it; an arc is part of the circle
//! about its centre through both end points, counter-clockwise from the
//! first to the second unless marked clockwise.

use crate::geom_api::ProfileArc;
use std::f64::consts::TAU;

type P2 = [f64; 2];

/// The two ends of edge `i`.
fn ends(points: &[P2], i: usize) -> Option<(P2, P2)> {
    Some((*points.get(i)?, *points.get((i + 1) % points.len())?))
}

/// The angle an arc turns through, positive counter-clockwise, and its radius.
/// An arc whose ends coincide is a full circle.
pub fn sweep(from: P2, to: P2, arc: &ProfileArc) -> (f64, f64) {
    let c = arc.center;
    let start = (from[1] - c[1]).atan2(from[0] - c[0]);
    let end = (to[1] - c[1]).atan2(to[0] - c[0]);
    let mut turn = (end - start).rem_euclid(TAU);
    if turn == 0.0 {
        turn = TAU;
    }
    let radius = (from[0] - c[0]).hypot(from[1] - c[1]);
    (if arc.clockwise { turn - TAU } else { turn }, radius)
}

/// Signed area of the polygon through the points: positive counter-clockwise.
fn polygon_area(points: &[P2]) -> f64 {
    let mut a = 0.0;
    for (p, q) in points.iter().zip(points.iter().cycle().skip(1)) {
        a += p[0] * q[1] - q[0] * p[1];
    }
    0.5 * a
}

/// Signed area enclosed by the profile: positive when it runs counter-clockwise.
pub fn area(points: &[P2], arcs: &[ProfileArc]) -> f64 {
    let mut total = polygon_area(points);
    for arc in arcs {
        if let Some((from, to)) = ends(points, arc.edge) {
            // The sliver between the arc and its chord.
            let (turn, radius) = sweep(from, to, arc);
            total += 0.5 * radius * radius * (turn - turn.sin());
        }
    }
    total
}

/// Total length of the profile's arcs.
pub fn arc_length(points: &[P2], arcs: &[ProfileArc]) -> f64 {
    arcs.iter()
        .filter_map(|arc| ends(points, arc.edge).map(|(from, to)| sweep(from, to, arc)))
        .map(|(turn, radius)| turn.abs() * radius)
        .sum()
}

/// The profile as a polygon, each arc drawn with `per_turn` pieces to a full
/// circle (and at least two).
pub fn polyline(points: &[P2], arcs: &[ProfileArc], per_turn: usize) -> Vec<P2> {
    let mut out = Vec::with_capacity(points.len());
    for (i, p) in points.iter().enumerate() {
        out.push(*p);
        let Some(arc) = arcs.iter().find(|a| a.edge == i) else { continue };
        let Some((from, to)) = ends(points, i) else { continue };
        let (turn, radius) = sweep(from, to, arc);
        let pieces =
            ((turn.abs() / TAU * per_turn as f64).ceil()).clamp(2.0, per_turn.max(2) as f64);
        let start = (from[1] - arc.center[1]).atan2(from[0] - arc.center[0]);
        let mut k = 1.0;
        while k < pieces {
            let angle = start + turn * k / pieces;
            out.push([arc.center[0] + radius * angle.cos(), arc.center[1] + radius * angle.sin()]);
            k += 1.0;
        }
    }
    out
}

/// The smallest box that holds the profile, arcs included.
pub fn extents(points: &[P2], arcs: &[ProfileArc]) -> (P2, P2) {
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    let mut include = |p: P2| {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    };
    points.iter().for_each(|p| include(*p));
    for arc in arcs {
        let Some((from, to)) = ends(points, arc.edge) else { continue };
        let (turn, radius) = sweep(from, to, arc);
        let start = (from[1] - arc.center[1]).atan2(from[0] - arc.center[0]);
        // The arc reaches furthest where it crosses a compass direction.
        for quarter in -4..=8 {
            let compass = f64::from(quarter) * TAU / 4.0;
            let along = if turn >= 0.0 { compass - start } else { start - compass };
            if along > 0.0 && along < turn.abs() {
                include([
                    arc.center[0] + radius * compass.cos(),
                    arc.center[1] + radius * compass.sin(),
                ]);
            }
        }
    }
    (lo, hi)
}

/// The same profile run the other way: edge `k` of the result is edge
/// `n - 2 - k` of the original, reversed.
pub fn reversed(points: &[P2], arcs: &[ProfileArc]) -> (Vec<P2>, Vec<ProfileArc>) {
    let n = points.len();
    let back: Vec<P2> = points.iter().rev().copied().collect();
    let arcs = arcs
        .iter()
        .filter(|a| a.edge < n)
        .map(|a| ProfileArc {
            edge: (2 * n - 2 - a.edge) % n,
            center: a.center,
            clockwise: !a.clockwise,
        })
        .collect();
    (back, arcs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    /// A stadium: a 10 x 4 rectangle with a half disc of radius 2 on each end.
    fn stadium() -> (Vec<P2>, Vec<ProfileArc>) {
        let points = vec![[-5.0, -2.0], [5.0, -2.0], [5.0, 2.0], [-5.0, 2.0]];
        let arcs = vec![
            ProfileArc { edge: 1, center: [5.0, 0.0], clockwise: false },
            ProfileArc { edge: 3, center: [-5.0, 0.0], clockwise: false },
        ];
        (points, arcs)
    }

    #[test]
    fn area_length_and_extents_of_a_stadium() {
        let (points, arcs) = stadium();
        assert!((area(&points, &arcs) - (40.0 + PI * 4.0)).abs() < 1e-12);
        assert!((arc_length(&points, &arcs) - TAU * 2.0).abs() < 1e-12);
        let (lo, hi) = extents(&points, &arcs);
        assert!((lo[0] + 7.0).abs() < 1e-12 && (hi[0] - 7.0).abs() < 1e-12, "{lo:?} {hi:?}");
        assert_eq!((lo[1], hi[1]), (-2.0, 2.0));
        // Drawn finely, the polygon has the same area.
        let drawn = polyline(&points, &arcs, 4000);
        assert!((polygon_area(&drawn) - area(&points, &arcs)).abs() < 1e-4);
    }

    #[test]
    fn a_clockwise_arc_bites_into_the_outline() {
        // The same rectangle with the right end scooped out, not rounded.
        let (points, mut arcs) = stadium();
        arcs.truncate(1);
        arcs[0].clockwise = true;
        assert!((area(&points, &arcs) - (40.0 - PI * 2.0)).abs() < 1e-12);
        assert_eq!(extents(&points, &arcs).1[0], 5.0);
    }

    #[test]
    fn reversing_a_profile_negates_its_area_and_nothing_else() {
        let (points, arcs) = stadium();
        let (back, back_arcs) = reversed(&points, &arcs);
        assert!((area(&back, &back_arcs) + area(&points, &arcs)).abs() < 1e-12);
        assert_eq!(extents(&back, &back_arcs), extents(&points, &arcs));
        let (again, again_arcs) = reversed(&back, &back_arcs);
        assert_eq!(again, points);
        assert!((area(&again, &again_arcs) - area(&points, &arcs)).abs() < 1e-12);
    }
}
