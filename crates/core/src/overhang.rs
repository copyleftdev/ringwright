//! Overhang, measured on the mesh the kernel made.
//!
//! A printer that lays material down in layers can build a surface that
//! leans outward only so far before it has nothing underneath to rest on.
//! Given which way is up, every triangle that faces downward is measured by
//! how far it leans from upright: 0 is an upright wall, 90 a flat ceiling.
//! What leans past the given angle is overhang, and its area is the measure.
//!
//! The part's lowest flat, the surface it stands on, faces straight down and
//! is not overhang: it rests on the bed. It is reported apart, as contact.
//!
//! Not all overhang is alike. A ceiling held up on two opposite sides is a
//! bridge, which a printer strings across; one held on one side only hangs
//! free. From points spread over the overhang, just under it, a line is sent
//! level each way in four directions: where both ends of a line meet the
//! body, the overhang there is a bridge of that span.

use crate::geom_api::Mesh;
use crate::thickness::{facets, first_hit, float, pieces, samples, Facet, Grid};

type V3 = [f64; 3];

/// An angle this much past the limit still counts as at the limit, so that a
/// surface drawn at exactly the limit is not called overhang by rounding.
pub const ANGLE_SLACK_DEG: f64 = 1e-6;

/// What facing downward was found on a body.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Overhang {
    /// The area that leans past the limit, clear of the bed.
    pub area: f64,
    /// The area that rests on the bed.
    pub contact: f64,
    /// How far the most leaning surface clear of the bed leans, in degrees.
    pub steepest_deg: f64,
    /// The middle of the largest triangle that leans past the limit.
    pub at: Option<V3>,
    /// The lowest and highest overhang, along up.
    pub span: Option<[f64; 2]>,
    /// How many triangles lean past the limit.
    pub triangles: usize,
}

/// How much of the overhang is bridged.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bridged {
    /// The overhanging area held up on two opposite sides no further apart than asked.
    pub area: f64,
    /// The longest such span found.
    pub longest: f64,
    /// About how far apart the points were.
    pub spacing: f64,
}

/// The four level lines a bridge is looked for along, as their directions: `up` is left out.
fn level_lines(up: usize) -> [V3; 4] {
    let (u, v) = ((up + 1) % 3, (up + 2) % 3);
    let h = std::f64::consts::FRAC_1_SQRT_2;
    let dir = |a: f64, b: f64| {
        let mut d = [0.0; 3];
        d[u] = a;
        d[v] = b;
        d
    };
    [dir(1.0, 0.0), dir(0.0, 1.0), dir(h, h), dir(h, -h)]
}

/// What a bridge is looked for in: the body, which way is up, and what counts as overhang.
struct Under<'a> {
    grid: &'a Grid,
    tris: &'a [Option<Facet>],
    up: usize,
    sign: f64,
    floor: f64,
    skin: f64,
    /// The sine of the lean past which a surface is overhang.
    lean: f64,
}

impl Under<'_> {
    /// Whether a triangle is overhang clear of the bed.
    fn hangs(&self, f: &Facet) -> bool {
        let corners =
            [f.a, [0, 1, 2].map(|k| f.a[k] + f.e1[k]), [0, 1, 2].map(|k| f.a[k] + f.e2[k])];
        -self.sign * f.normal[self.up] > self.lean
            && corners.iter().any(|c| self.sign * c[self.up] - self.floor > self.skin)
    }

    /// How far from `p` along `d` the body is met by something to bridge from: material
    /// that, followed straight down, ends on the bed, or on a surface that is not
    /// overhang, or on one that is held up on two sides in its turn. A lip hanging from
    /// the ceiling is met, but its own underside hangs free, so it is nothing to bridge
    /// from. `deeper` is how many times more this is asked; after that, what is met is
    /// taken as standing, which is what lets the side of an arch carry its top.
    fn support(&self, p: V3, d: V3, step: f64, deeper: usize) -> Option<f64> {
        let (t, _) = first_hit(self.grid, self.tris, (p, d), usize::MAX, 0.0)?;
        if deeper == 0 {
            return Some(t);
        }
        let inside = [0, 1, 2].map(|k| p[k] + d[k] * (t + step));
        let mut down = [0.0; 3];
        down[self.up] = -self.sign;
        let (fall, below) = first_hit(self.grid, self.tris, (inside, down), usize::MAX, 0.0)?;
        let stands = match self.tris.get(below)?.as_ref() {
            Some(f) if !self.hangs(f) => true,
            Some(_) => {
                let foot = [0, 1, 2].map(|k| inside[k] + down[k] * (fall + step));
                self.span_at(foot, step, deeper - 1).is_some()
            }
            None => false,
        };
        stands.then_some(t)
    }

    /// The shortest span between two supports under `p`, if a level line through it meets one both ways.
    fn span_at(&self, p: V3, step: f64, deeper: usize) -> Option<f64> {
        level_lines(self.up)
            .iter()
            .filter_map(|d| {
                let back = d.map(|c| -c);
                Some(self.support(p, *d, step, deeper)? + self.support(p, back, step, deeper)?)
            })
            .reduce(f64::min)
    }
}

/// About how many points the overhang is asked at. Each sends some dozens of lines.
const BRIDGE_POINTS: usize = 4_000;

/// How many times a support is followed down to see what it stands on.
const BRIDGES_DEEP: usize = 1;

/// How much of the overhang measured by `measure` is a bridge no longer than
/// `bridge_max`. `drop` is how far under the overhang the level lines run:
/// about a layer, so that what they meet is there to be bridged from.
pub fn bridged(
    mesh: &Mesh,
    up: (usize, bool),
    beyond_deg: f64,
    limits: (f64, f64, f64),
) -> Bridged {
    let ((up, flipped), (skin, drop, bridge_max)) = (up, limits);
    let sign = if flipped { -1.0 } else { 1.0 };
    let tris = facets(mesh);
    let grid = Grid::new(&tris);
    let floor = mesh.positions.iter().map(|p| sign * p[up]).fold(f64::INFINITY, f64::min);
    let lean = (beyond_deg + ANGLE_SLACK_DEG).to_radians().sin();
    let body = Under { grid: &grid, tris: &tris, up, sign, floor, skin, lean };
    let over: Vec<&Facet> = tris.iter().flatten().filter(|f| body.hangs(f)).collect();
    let area: f64 = over.iter().map(|f| f.area).sum();
    let spacing = (area / float(BRIDGE_POINTS)).sqrt().max(skin);
    let mut found = Bridged { area: 0.0, longest: 0.0, spacing };
    let mut points = Vec::new();
    for f in over {
        samples(f, pieces(f, spacing), &mut points);
        let each = f.area / float(points.len().max(1));
        for p in &points {
            let mut under = *p;
            under[up] -= sign * drop;
            if let Some(span) = body.span_at(under, drop, BRIDGES_DEEP).filter(|s| *s <= bridge_max)
            {
                found.area += each;
                found.longest = found.longest.max(span);
            }
        }
    }
    found
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// A triangle's corners, when all three are in the mesh.
fn corners(mesh: &Mesh, t: [u32; 3]) -> Option<[V3; 3]> {
    let at = |i: u32| mesh.positions.get(usize::try_from(i).ok()?).copied();
    Some([at(t[0])?, at(t[1])?, at(t[2])?])
}

/// Measures what faces downward. `up` is the axis that points up, or down when flipped, `beyond_deg`
/// the lean from upright past which a surface is overhang, and `skin` how far
/// above the body's lowest point still counts as on the bed.
pub fn measure(mesh: &Mesh, up: (usize, bool), beyond_deg: f64, skin: f64) -> Overhang {
    // `flipped` makes the axis point down: every height and facing is then read the other way.
    let (up, flipped) = up;
    let sign = if flipped { -1.0 } else { 1.0 };
    let mut found =
        Overhang { area: 0.0, contact: 0.0, steepest_deg: 0.0, at: None, span: None, triangles: 0 };
    let Some(floor) = mesh.positions.iter().map(|p| sign * p[up]).reduce(f64::min) else {
        return found;
    };
    let mut largest = 0.0;
    for t in &mesh.triangles {
        let Some([a, b, c]) = corners(mesh, *t) else { continue };
        let n = cross(sub(b, a), sub(c, a));
        let twice = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        // A triangle of no area has no direction; one that faces up or sideways is not overhang.
        if !(twice > 0.0 && sign * n[up] < 0.0) {
            continue;
        }
        let area = twice / 2.0;
        let lean = (-sign * n[up] / twice).clamp(0.0, 1.0).asin().to_degrees();
        let heights = [a[up], b[up], c[up]].map(|h| sign * h);
        if heights.iter().all(|h| h - floor <= skin) {
            found.contact += area;
            continue;
        }
        found.steepest_deg = found.steepest_deg.max(lean);
        if lean <= beyond_deg + ANGLE_SLACK_DEG {
            continue;
        }
        found.area += area;
        found.triangles += 1;
        let (lo, hi) =
            heights.iter().fold((f64::MAX, f64::MIN), |(lo, hi), h| (lo.min(*h), hi.max(*h)));
        found.span = Some(found.span.map_or([lo, hi], |s| [s[0].min(lo), s[1].max(hi)]));
        if area > largest {
            largest = area;
            found.at = Some([0, 1, 2].map(|k| (a[k] + b[k] + c[k]) / 3.0));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A solid whose outline in x and z is `outline`, 10 deep along y, facing outward.
    fn slab(outline: &[[f64; 2]]) -> Mesh {
        let n = u32::try_from(outline.len()).unwrap();
        let mut positions = Vec::new();
        for y in [0.0, 10.0] {
            positions.extend(outline.iter().map(|p| [p[0], y, p[1]]));
        }
        let mut triangles = Vec::new();
        for i in 0..n {
            let j = (i + 1) % n;
            // The outline runs anticlockwise seen from -y, so these face outward.
            triangles.push([i, n + j, j]);
            triangles.push([i, n + i, n + j]);
        }
        for i in 1..n - 1 {
            triangles.push([0, i, i + 1]);
            triangles.push([n, n + i + 1, n + i]);
        }
        Mesh { positions, triangles }
    }

    /// The same solid with its two ends closed by the triangles given, for an outline
    /// with a hollow in it, which a fan from one corner would wrongly cover.
    fn slab_closed_by(outline: &[[f64; 2]], ends: &[[u32; 3]]) -> Mesh {
        let n = u32::try_from(outline.len()).unwrap();
        let mut mesh = slab(outline);
        mesh.triangles.truncate(outline.len() * 2);
        for [a, b, c] in ends {
            mesh.triangles.push([*a, *b, *c]);
            mesh.triangles.push([n + a, n + c, n + b]);
        }
        mesh
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn a_block_on_the_bed_has_contact_and_no_overhang() {
        let block = slab(&[[0.0, 0.0], [20.0, 0.0], [20.0, 5.0], [0.0, 5.0]]);
        let found = measure(&block, (2, false), 45.0, 1e-9);
        assert!(close(found.contact, 200.0) && close(found.area, 0.0), "{found:?}");
        assert!(found.at.is_none() && found.span.is_none() && found.triangles == 0);
        // Stood on its end it rests on a smaller face and still overhangs nothing.
        let on_end = measure(&block, (0, false), 45.0, 1e-9);
        assert!(close(on_end.contact, 50.0) && close(on_end.area, 0.0), "{on_end:?}");
    }

    #[test]
    fn a_ledge_is_overhang_and_says_where() {
        // A T: a 4 wide stem 10 tall under a 20 wide cap 2 thick. Each side of the cap
        // sticks out 8, flat, over nothing.
        let tee = slab(&[
            [8.0, 0.0],
            [12.0, 0.0],
            [12.0, 10.0],
            [20.0, 10.0],
            [20.0, 12.0],
            [0.0, 12.0],
            [0.0, 10.0],
            [8.0, 10.0],
        ]);
        let found = measure(&tee, (2, false), 45.0, 1e-9);
        assert!(close(found.area, 160.0) && close(found.contact, 40.0), "{found:?}");
        assert!(close(found.steepest_deg, 90.0) && found.span == Some([10.0, 10.0]));
        assert!(close(found.at.unwrap()[2], 10.0));
    }

    #[test]
    fn a_lean_counts_only_past_the_limit() {
        // A wall that leans out 10 across for every 10 up: 45 degrees from upright.
        let lean = slab(&[[0.0, 0.0], [10.0, 0.0], [20.0, 10.0], [10.0, 10.0]]);
        let face = 10.0 * 200.0_f64.sqrt();
        let found = measure(&lean, (2, false), 45.0, 1e-9);
        assert!(close(found.area, 0.0) && close(found.steepest_deg, 45.0), "{found:?}");
        let strict = measure(&lean, (2, false), 40.0, 1e-9);
        assert!(close(strict.area, face) && strict.span == Some([0.0, 10.0]), "{strict:?}");
        // Turned over, the other side leans, by the same amount.
        let flipped = slab(&[[10.0, 0.0], [20.0, 0.0], [10.0, 10.0], [0.0, 10.0]]);
        assert!(close(measure(&flipped, (2, false), 40.0, 1e-9).area, face));
    }

    #[test]
    fn a_ceiling_held_on_two_sides_is_a_bridge_and_a_ledge_is_not() {
        // A table: two legs 4 wide and 10 tall, 12 apart, under a top 20 wide and 2 thick.
        let table = slab_closed_by(
            &[
                [0.0, 0.0],
                [4.0, 0.0],
                [4.0, 10.0],
                [16.0, 10.0],
                [16.0, 0.0],
                [20.0, 0.0],
                [20.0, 12.0],
                [0.0, 12.0],
            ],
            &[[0, 1, 2], [0, 2, 7], [7, 2, 3], [7, 3, 6], [3, 4, 5], [3, 5, 6]],
        );
        let all = measure(&table, (2, false), 45.0, 1e-9);
        assert!(close(all.area, 120.0), "{all:?}");
        let held = bridged(&table, (2, false), 45.0, (1e-9, 0.2, 15.0));
        assert!((held.area - 120.0).abs() < 1e-6 && close(held.longest, 12.0), "{held:?}");
        // Asked for bridges of 10 at most, a span of 12 is not one.
        assert!(close(bridged(&table, (2, false), 45.0, (1e-9, 0.2, 10.0)).area, 0.0));
        // The T's cap is held on one side only, wherever it is looked at from.
        let tee = slab_closed_by(
            &[
                [8.0, 0.0],
                [12.0, 0.0],
                [12.0, 10.0],
                [20.0, 10.0],
                [20.0, 12.0],
                [0.0, 12.0],
                [0.0, 10.0],
                [8.0, 10.0],
            ],
            &[[0, 1, 2], [0, 2, 7], [6, 3, 4], [6, 4, 5]],
        );
        assert!(close(bridged(&tee, (2, false), 45.0, (1e-9, 0.2, 50.0)).area, 0.0));
        // A ledge with a lip hanging from its edge: the lip is met, but hangs, so the ledge is not bridged to it.
        let lipped = slab_closed_by(
            &[
                [0.0, 0.0],
                [4.0, 0.0],
                [4.0, 10.0],
                [10.0, 10.0],
                [10.0, 8.0],
                [12.0, 8.0],
                [12.0, 12.0],
                [0.0, 12.0],
            ],
            &[[0, 1, 2], [0, 2, 7], [7, 2, 3], [7, 3, 6], [3, 4, 5], [3, 5, 6]],
        );
        let hung = bridged(&lipped, (2, false), 45.0, (1e-9, 0.2, 50.0));
        assert!(close(hung.area, 0.0), "{hung:?}");
    }

    #[test]
    fn flipped_the_top_is_the_bed() {
        // The T on its head stands on its 20 wide cap and overhangs nothing.
        let tee = slab(&[
            [8.0, 0.0],
            [12.0, 0.0],
            [12.0, 10.0],
            [20.0, 10.0],
            [20.0, 12.0],
            [0.0, 12.0],
            [0.0, 10.0],
            [8.0, 10.0],
        ]);
        let found = measure(&tee, (2, true), 45.0, 1e-9);
        assert!(close(found.contact, 200.0) && close(found.area, 0.0), "{found:?}");
    }

    #[test]
    fn an_empty_or_broken_mesh_measures_nothing() {
        let empty = Mesh { positions: vec![], triangles: vec![] };
        assert!(close(measure(&empty, (2, false), 45.0, 1e-9).area, 0.0));
        let broken = Mesh { positions: vec![[0.0; 3]], triangles: vec![[0, 1, 2], [0, 0, 0]] };
        let found = measure(&broken, (2, false), 45.0, 1e-9);
        assert!(close(found.area, 0.0) && close(found.contact, 0.0));
    }
}
