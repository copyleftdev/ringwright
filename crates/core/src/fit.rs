//! How two solids sit against each other, measured on their meshes.
//!
//! Two questions are answered. Do they overlap, and how deeply: points spread
//! over each one's surface are tested for being inside the other, and the
//! depth of one that is inside is how far it is from the other's surface.
//! And how close do they come: the least distance from the points and
//! corners of each to the surface of the other.
//!
//! Both are sampled, like the wall thickness: an overlap or a near approach
//! smaller across than the spacing of the points can fall between them.

use crate::geom_api::Mesh;
use crate::thickness::{
    along, cross, dot, facets, first_hit, float, pieces, samples, sub, Facet, Grid, SAMPLES_MAX,
    SAMPLES_TARGET,
};

type V3 = [f64; 3];

/// Directions a ray is sent to ask whether a point is inside: skewed, so
/// that none runs along a face or through an edge of an ordinary part.
const ASKING: [V3; 3] = [
    [0.531_726_1, 0.297_114_3, 0.793_112_7],
    [-0.412_903_3, 0.862_117_9, -0.293_660_1],
    [0.207_331_9, -0.573_908_1, -0.792_245_4],
];

/// A closed mesh, facing outward, ready to be asked about points.
pub struct Solid {
    tris: Vec<Option<Facet>>,
    grid: Grid,
    lo: V3,
    hi: V3,
}

/// The point of a triangle nearest to `p`.
fn nearest_on(f: &Facet, p: V3) -> V3 {
    let (ab, ac, ap) = (f.e1, f.e2, sub(p, f.a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return f.a;
    }
    let b = along(f.a, ab, 1.0);
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return along(f.a, ab, d1 / (d1 - d3));
    }
    let c = along(f.a, ac, 1.0);
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return along(f.a, ac, d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return along(b, sub(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let sum = va + vb + vc;
    along(along(f.a, ab, vb / sum), ac, vc / sum)
}

impl Solid {
    pub fn new(mesh: &Mesh) -> Solid {
        let tris = facets(mesh);
        let grid = Grid::new(&tris);
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for p in &mesh.positions {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        Solid { tris, grid, lo, hi }
    }

    /// The box around the solid.
    pub fn bounds(&self) -> (V3, V3) {
        (self.lo, self.hi)
    }

    /// Whether the two solids' boxes come within `gap` of each other.
    pub fn near(&self, other: &Solid, gap: f64) -> bool {
        (0..3).all(|k| self.lo[k] <= other.hi[k] + gap && other.lo[k] <= self.hi[k] + gap)
    }

    /// Whether `p` is inside. A ray that leaves through a surface facing its
    /// way started inside; three rays vote.
    pub fn inside(&self, p: V3) -> bool {
        if (0..3).any(|k| p[k] < self.lo[k] || p[k] > self.hi[k]) {
            return false;
        }
        let votes = ASKING
            .iter()
            .filter(|d| {
                let hit = first_hit(&self.grid, &self.tris, (p, **d), usize::MAX, 0.0);
                hit.and_then(|(_, j)| self.tris.get(j)?.as_ref())
                    .is_some_and(|f| dot(f.normal, **d) > 0.0)
            })
            .count();
        votes >= 2
    }

    /// The distance from `p` to the surface, or `cap` when it is at least that.
    /// The grid is searched outward from the point's cell, one shell of cells
    /// at a time, until no cell further out could hold anything nearer.
    pub fn distance(&self, p: V3, cap: f64) -> f64 {
        let g = &self.grid;
        let home = g.cell_of(p);
        let step = g.size.iter().fold(f64::INFINITY, |m, s| m.min(*s));
        let mut best = cap;
        let reach = g.n.iter().fold(0, |m, n| m.max(*n));
        for ring in 0..=reach {
            // Everything in shells not yet searched is at least this far away.
            if float(ring.saturating_sub(1)) * step >= best {
                break;
            }
            self.shell(home, ring, p, &mut best);
        }
        best
    }

    /// Lowers `best` to the distance of anything nearer in the cells exactly `ring` from `home`.
    fn shell(&self, home: [usize; 3], ring: usize, p: V3, best: &mut f64) {
        let g = &self.grid;
        let from = home.map(|c| c.saturating_sub(ring));
        let to = [0, 1, 2].map(|k| (home[k] + ring).min(g.n[k] - 1));
        for z in from[2]..=to[2] {
            for y in from[1]..=to[1] {
                for x in from[0]..=to[0] {
                    let cell = [x, y, z];
                    let far = (0..3).map(|k| cell[k].abs_diff(home[k])).max().unwrap_or(0);
                    if far != ring {
                        continue;
                    }
                    for i in &g.cells[g.index(cell)] {
                        let at = usize::try_from(*i).ok().and_then(|i| self.tris.get(i)?.as_ref());
                        let Some(f) = at else { continue };
                        let d = sub(p, nearest_on(f, p));
                        *best = best.min(dot(d, d).sqrt());
                    }
                }
            }
        }
    }

    /// Whether a triangle's own box comes within `reach` of the box `lo` to `hi`.
    fn facet_near(f: &Facet, lo: V3, hi: V3, reach: f64) -> bool {
        let (b, c) = (along(f.a, f.e1, 1.0), along(f.a, f.e2, 1.0));
        (0..3).all(|k| {
            let (least, most) = (f.a[k].min(b[k]).min(c[k]), f.a[k].max(b[k]).max(c[k]));
            least <= hi[k] + reach && most >= lo[k] - reach
        })
    }

    /// The triangles that come within `reach` of `other`'s box: the only ones
    /// that can be inside it or nearest to it.
    fn facing(&self, other: &Solid, reach: f64) -> Vec<&Facet> {
        let near = |f: &&Facet| Solid::facet_near(f, other.lo, other.hi, reach);
        self.tris.iter().flatten().filter(near).collect()
    }
}

/// How far apart points are spread to put about the usual number on these triangles.
fn spacing_over(facets: &[&Facet], least: f64) -> f64 {
    let area: f64 = facets.iter().map(|f| f.area).sum();
    let mut spacing = (area / float(SAMPLES_TARGET)).sqrt().max(least);
    // Coarsen until the points are within their bound; each pass halves them at least.
    for _ in 0..64 {
        let total: usize = facets.iter().map(|f| pieces(f, spacing).pow(2)).sum();
        if total <= SAMPLES_MAX {
            break;
        }
        spacing *= 1.5;
    }
    spacing
}

/// Points spread over the triangles about `spacing` apart and along their
/// edges, corners included, each handed to `each`. Where one part first
/// enters another it does so with a corner or an edge, so those are where a
/// shallow overlap shows.
fn spread(facets: &[&Facet], spacing: f64, mut each: impl FnMut(V3)) {
    let mut points = Vec::new();
    for f in facets {
        let k = pieces(f, spacing);
        samples(f, k, &mut points);
        points.iter().for_each(|p| each(*p));
        let b = along(f.a, f.e1, 1.0);
        for (from, way) in [(f.a, f.e1), (f.a, f.e2), (b, sub(f.e2, f.e1))] {
            (0..=k).for_each(|i| each(along(from, way, float(i) / float(k))));
        }
    }
}

/// What a point inside the other part counts as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counts {
    /// It is overlap.
    Yes,
    /// It is in a place the caller said to leave out, and is counted apart.
    Ignored,
    /// It is outside the place the caller asked about.
    No,
}

/// How two solids overlap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Overlap {
    /// How deep the deepest point of one's surface is inside the other.
    pub depth: f64,
    /// That point.
    pub at: Option<V3>,
    /// How many points were inside deeper than the skin.
    pub points: usize,
    /// How many more were, in places left out.
    pub ignored: usize,
    /// About how far apart the points were.
    pub spacing: f64,
}

/// How deeply `a` and `b` overlap. A point inside by no more than `skin` is
/// touching, not overlapping. `counts` says which points are asked about.
/// Only the triangles of each that reach the other's box are spread with
/// points, so parts that meet in a small place are sampled finely there.
pub fn overlap(a: &Solid, b: &Solid, skin: f64, counts: &dyn Fn(V3) -> Counts) -> Overlap {
    let (of_a, of_b) = (a.facing(b, 0.0), b.facing(a, 0.0));
    let spacing = spacing_over(&of_a, skin).max(spacing_over(&of_b, skin));
    let mut found = Overlap { depth: 0.0, at: None, points: 0, ignored: 0, spacing };
    for (facets, into) in [(&of_a, b), (&of_b, a)] {
        spread(facets, spacing, |p| {
            let kind = counts(p);
            if kind == Counts::No || !into.inside(p) {
                return;
            }
            let depth = into.distance(p, f64::INFINITY);
            if depth <= skin {
                return;
            }
            if kind == Counts::Ignored {
                found.ignored += 1;
                return;
            }
            found.points += 1;
            if depth > found.depth {
                found.depth = depth;
                found.at = Some(p);
            }
        });
    }
    found
}

/// How close two solids come.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gap {
    /// The least distance found between the two surfaces.
    pub distance: f64,
    /// The point of one surface it was found from.
    pub at: Option<V3>,
    /// About how far apart the points were.
    pub spacing: f64,
}

/// The least distance from the corners and spread points of each solid to the
/// surface of the other.
pub fn gap(a: &Solid, b: &Solid, skin: f64) -> Gap {
    let (all_a, all_b): (Vec<&Facet>, Vec<&Facet>) =
        (a.tris.iter().flatten().collect(), b.tris.iter().flatten().collect());
    let spacing = spacing_over(&all_a, skin).max(spacing_over(&all_b, skin));
    let mut found = Gap { distance: f64::INFINITY, at: None, spacing };
    for (facets, to) in [(&all_a, b), (&all_b, a)] {
        spread(facets, spacing, |p| {
            let d = to.distance(p, found.distance);
            if d < found.distance {
                found.distance = d;
                found.at = Some(p);
            }
        });
    }
    found
}

/// Where a part is put: scaled into the assembly's unit, turned about the
/// frame's axes in order, then moved. A turn keeps triangles facing outward.
#[derive(Debug, Clone, Default)]
pub struct Placement {
    pub scale: f64,
    pub turns: Vec<[V3; 3]>,
    pub by: V3,
}

/// A turn about one axis of the frame, as the matrix that does it.
pub fn turn(axis: usize, degrees: f64) -> [V3; 3] {
    let (s, c) = degrees.to_radians().sin_cos();
    let (i, j) = ((axis + 1) % 3, (axis + 2) % 3);
    let mut m = [[0.0; 3]; 3];
    m[axis][axis] = 1.0;
    m[i][i] = c;
    m[j][j] = c;
    m[i][j] = -s;
    m[j][i] = s;
    m
}

impl Placement {
    pub fn point(&self, p: V3) -> V3 {
        let apply = |m: &[V3; 3], p: V3| [dot(m[0], p), dot(m[1], p), dot(m[2], p)];
        let turned = self.turns.iter().fold(p.map(|v| v * self.scale), |q, m| apply(m, q));
        along(turned, self.by, 1.0)
    }

    pub fn mesh(&self, mesh: &Mesh) -> Mesh {
        Mesh {
            positions: mesh.positions.iter().map(|p| self.point(*p)).collect(),
            triangles: mesh.triangles.clone(),
        }
    }
}

/// A triangle's outward direction times twice its area; used by tests and callers that need facing.
pub fn facing(a: V3, b: V3, c: V3) -> V3 {
    cross(sub(b, a), sub(c, a))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box from `lo` to `hi`, facing outward.
    fn block(lo: V3, hi: V3) -> Mesh {
        let p = |i: usize| [0, 1, 2].map(|k| if i >> k & 1 == 1 { hi[k] } else { lo[k] });
        let positions = (0..8).map(p).collect();
        let quads: [[u32; 4]; 6] =
            [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let triangles =
            quads.iter().flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]).collect();
        Mesh { positions, triangles }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn the_test_block_faces_outward_and_knows_its_inside() {
        let mesh = block([0.0; 3], [10.0, 20.0, 30.0]);
        for t in &mesh.triangles {
            let [a, b, c] = t.map(|i| mesh.positions[usize::try_from(i).unwrap()]);
            let mid = [0, 1, 2].map(|k| (a[k] + b[k] + c[k]) / 3.0);
            assert!(dot(facing(a, b, c), sub(mid, [5.0, 10.0, 15.0])) > 0.0, "{t:?}");
        }
        let solid = Solid::new(&mesh);
        assert!(solid.inside([5.0, 10.0, 15.0]) && solid.inside([0.1, 0.1, 0.1]));
        assert!(!solid.inside([-0.1, 10.0, 15.0]) && !solid.inside([5.0, 10.0, 31.0]));
        assert!(close(solid.distance([5.0, 10.0, 15.0], f64::INFINITY), 5.0));
        assert!(close(solid.distance([13.0, 24.0, 30.0], f64::INFINITY), 5.0));
        assert!(close(solid.distance([5.0, 10.0, 15.0], 2.0), 2.0));
    }

    #[test]
    fn blocks_apart_touching_and_overlapping_are_told_apart() {
        let a = Solid::new(&block([0.0; 3], [10.0, 10.0, 10.0]));
        let at = |z: f64| Solid::new(&block([2.0, 2.0, z], [8.0, 8.0, z + 5.0]));
        // Standing on it: nothing inside, and no gap.
        let (on, resting) =
            (overlap(&a, &at(10.0), 1e-6, &|_| Counts::Yes), gap(&a, &at(10.0), 1e-6));
        assert!(on.points == 0 && close(on.depth, 0.0) && close(resting.distance, 0.0), "{on:?}");
        // Held 3 above it.
        let (off, held) =
            (overlap(&a, &at(13.0), 1e-6, &|_| Counts::Yes), gap(&a, &at(13.0), 1e-6));
        assert!(off.points == 0 && close(held.distance, 3.0), "{held:?}");
        // Sunk 2 into it: the small block's bottom is 2 below the big one's top.
        let sunk = overlap(&a, &at(8.0), 1e-6, &|_| Counts::Yes);
        assert!(sunk.points > 0 && close(sunk.depth, 2.0), "{sunk:?}");
        // The deepest point is on one's bottom or the other's top: each is 2 inside the other.
        let z = sunk.at.unwrap()[2];
        assert!(close(z, 8.0) || close(z, 10.0), "{sunk:?}");
        // Wholly inside: every point of the small one is in, the deepest 2 from a face.
        let within = overlap(&a, &Solid::new(&block([2.0; 3], [8.0; 3])), 1e-6, &|_| Counts::Yes);
        assert!(close(within.depth, 2.0) && within.points > 1000, "{within:?}");
    }

    #[test]
    fn a_gap_is_found_from_a_corner_as_well_as_a_face() {
        let a = Solid::new(&block([0.0; 3], [10.0; 3]));
        let b = Solid::new(&block([13.0, 14.0, 0.0], [20.0, 20.0, 10.0]));
        assert!(close(gap(&a, &b, 1e-6).distance, 5.0));
    }

    #[test]
    fn a_part_is_turned_then_moved() {
        let mesh = block([0.0; 3], [10.0, 20.0, 30.0]);
        // Half a turn about x and back up: the same box, and still facing outward.
        let over = Placement { scale: 1.0, turns: vec![turn(0, 180.0)], by: [0.0, 20.0, 30.0] };
        let placed = over.mesh(&mesh);
        let solid = Solid::new(&placed);
        let (lo, hi) = solid.bounds();
        assert!((0..3).all(|k| close(lo[k], 0.0)) && close(hi[1], 20.0) && close(hi[2], 30.0));
        assert!(solid.inside([5.0, 10.0, 15.0]) && !solid.inside([5.0, 10.0, 31.0]));
        // A quarter turn about z carries +x to +y; scaled, it is ten times the size.
        let quarter =
            Placement { scale: 10.0, turns: vec![turn(2, 90.0)], by: [0.0; 3] }.mesh(&mesh);
        let (lo, hi) = Solid::new(&quarter).bounds();
        assert!(
            close(lo[0], -200.0) && close(hi[1], 100.0) && close(hi[2], 300.0),
            "{lo:?} {hi:?}"
        );
    }
}
