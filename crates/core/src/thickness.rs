//! Wall thickness, measured on the mesh the kernel made.
//!
//! From points spread over the whole surface a ray goes straight into the
//! material, and the thickness there is how far it travels before it comes
//! out again. Only walls count. The surface the ray leaves through must face
//! roughly the opposite way to the one it entered, and, where the kernel says
//! which face each triangle belongs to, the two must not be faces that meet
//! along an edge. Where two faces do meet, as at a chamfer or the tip of a
//! ramp, the material tapers to nothing by design, and such a place is
//! counted as tapered, not as thin.
//!
//! The mesh is binned into a grid and each ray walks the cells it crosses, so
//! the cost is bounded by the samples and the grid, not samples times
//! triangles.

use crate::geom_api::Mesh;
use crate::measure::weld_vertices;
use std::collections::{HashMap, HashSet};

type V3 = [f64; 3];

/// About how many points the surface is sampled at.
pub const SAMPLES_TARGET: usize = 20_000;
/// The most points the surface is ever sampled at.
pub const SAMPLES_MAX: usize = 200_000;
/// The most pieces one triangle's edge is divided into.
const DIVISIONS_MAX: usize = 256;
/// The most cells the grid has along one axis.
const GRID_CELLS_MAX: usize = 64;
/// Two surfaces are opposed, the two sides of a wall, when the angle between
/// one's outward direction and the reverse of the other's is within this.
pub const OPPOSED_WITHIN_DEG: f64 = 30.0;

pub(crate) fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub(crate) fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(crate) fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub(crate) fn along(o: V3, d: V3, t: f64) -> V3 {
    [o[0] + d[0] * t, o[1] + d[1] * t, o[2] + d[2] * t]
}

/// A count as a float. Counts here are far below 2^53, so nothing is lost.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn float(n: usize) -> f64 {
    n as f64
}

/// The whole number at or below `v`, held to `0..=max`.
pub(crate) fn whole(v: f64, max: usize) -> usize {
    let held = v.floor().clamp(0.0, float(max));
    // In range by the clamp above; a NaN becomes 0.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        held as usize
    }
}

/// One triangle with what a ray needs of it. `normal` points out of the body.
pub(crate) struct Facet {
    pub(crate) a: V3,
    pub(crate) e1: V3,
    pub(crate) e2: V3,
    pub(crate) normal: V3,
    pub(crate) area: f64,
}

pub(crate) fn facets(mesh: &Mesh) -> Vec<Option<Facet>> {
    let corner = |i: u32| mesh.positions.get(i as usize).copied();
    mesh.triangles
        .iter()
        .map(|t| {
            let (a, b, c) = (corner(t[0])?, corner(t[1])?, corner(t[2])?);
            let (e1, e2) = (sub(b, a), sub(c, a));
            let n = cross(e1, e2);
            let twice = dot(n, n).sqrt();
            // A sliver has no direction to measure along.
            (twice > 1e-12).then(|| Facet {
                a,
                e1,
                e2,
                normal: n.map(|v| v / twice),
                area: twice / 2.0,
            })
        })
        .collect()
}

/// Triangles binned by the grid cells their bounding boxes touch.
pub(crate) struct Grid {
    pub(crate) lo: V3,
    pub(crate) size: V3,
    pub(crate) n: [usize; 3],
    pub(crate) cells: Vec<Vec<u32>>,
}

impl Grid {
    pub(crate) fn cell_of(&self, p: V3) -> [usize; 3] {
        [0, 1, 2].map(|k| whole((p[k] - self.lo[k]) / self.size[k], self.n[k] - 1))
    }
    pub(crate) fn index(&self, c: [usize; 3]) -> usize {
        (c[2] * self.n[1] + c[1]) * self.n[0] + c[0]
    }

    pub(crate) fn new(tris: &[Option<Facet>]) -> Grid {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        let corners = |f: &Facet| [f.a, along(f.a, f.e1, 1.0), along(f.a, f.e2, 1.0)];
        for p in tris.iter().flatten().flat_map(corners) {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        // A margin, so that no triangle lies on the grid's own boundary.
        let span = [0, 1, 2].map(|k| (hi[k] - lo[k]).max(1e-9));
        let pad = span.iter().fold(0.0_f64, |m, s| m.max(*s)) * 1e-6;
        let lo = lo.map(|v| v - pad);
        let span = span.map(|s| s + 2.0 * pad);
        // About one triangle to a cell.
        let edge = (span[0] * span[1] * span[2] / float(tris.len().max(1))).cbrt();
        let n = span.map(|s| whole((s / edge).ceil(), GRID_CELLS_MAX).max(1));
        let size = [0, 1, 2].map(|k| span[k] / float(n[k]));
        let mut grid = Grid { lo, size, n, cells: vec![Vec::new(); n[0] * n[1] * n[2]] };
        for (i, f) in tris.iter().enumerate() {
            let Some(f) = f else { continue };
            let (mut from, mut to) = ([usize::MAX; 3], [0; 3]);
            for p in corners(f) {
                let c = grid.cell_of(p);
                for k in 0..3 {
                    from[k] = from[k].min(c[k]);
                    to[k] = to[k].max(c[k]);
                }
            }
            let Ok(i) = u32::try_from(i) else { continue };
            for z in from[2]..=to[2] {
                for y in from[1]..=to[1] {
                    for x in from[0]..=to[0] {
                        let at = grid.index([x, y, z]);
                        grid.cells[at].push(i);
                    }
                }
            }
        }
        grid
    }
}

/// Distance along the ray to where it crosses the triangle, if it does.
fn crossing(o: V3, d: V3, f: &Facet) -> Option<f64> {
    let p = cross(d, f.e2);
    let det = dot(f.e1, p);
    if det.abs() < 1e-14 {
        return None;
    }
    let s = sub(o, f.a);
    let u = dot(s, p) / det;
    let q = cross(s, f.e1);
    let v = dot(d, q) / det;
    let inside = u >= -1e-9 && v >= -1e-9 && u + v <= 1.0 + 1e-9;
    inside.then(|| dot(f.e2, q) / det)
}

/// The nearest triangle a ray meets beyond `near`, other than `own`: the
/// distance and the triangle. Walks the grid cell by cell.
pub(crate) fn first_hit(
    grid: &Grid,
    tris: &[Option<Facet>],
    ray: (V3, V3),
    own: usize,
    near: f64,
) -> Option<(f64, usize)> {
    let (o, d) = ray;
    let mut cell = grid.cell_of(o);
    // For each axis: the distance at which the ray leaves the current cell,
    // and how much further each cell after that takes.
    let mut leave = [f64::INFINITY; 3];
    let mut stride = [f64::INFINITY; 3];
    for k in 0..3 {
        if d[k].abs() > 1e-14 {
            let edge = grid.lo[k] + grid.size[k] * float(cell[k] + usize::from(d[k] > 0.0));
            leave[k] = (edge - o[k]) / d[k];
            stride[k] = grid.size[k] / d[k].abs();
        }
    }
    let mut best: Option<(f64, usize)> = None;
    // A ray crosses at most this many cells before it is out of the grid.
    for _ in 0..grid.n[0] + grid.n[1] + grid.n[2] + 3 {
        for &i in &grid.cells[grid.index(cell)] {
            let i = i as usize;
            let Some(f) = tris.get(i).and_then(Option::as_ref) else { continue };
            if i == own {
                continue;
            }
            if let Some(t) = crossing(o, d, f) {
                if t > near && best.is_none_or(|(b, _)| t < b) {
                    best = Some((t, i));
                }
            }
        }
        let k = if leave[0] <= leave[1] && leave[0] <= leave[2] {
            0
        } else if leave[1] <= leave[2] {
            1
        } else {
            2
        };
        // A hit inside the cell just searched cannot be beaten by a later cell.
        if best.is_some_and(|(t, _)| t <= leave[k]) {
            return best;
        }
        let out = if d[k] > 0.0 { cell[k] + 1 >= grid.n[k] } else { cell[k] == 0 };
        if out {
            return best;
        }
        cell[k] = if d[k] > 0.0 { cell[k] + 1 } else { cell[k] - 1 };
        leave[k] += stride[k];
    }
    best
}

/// How many pieces one triangle's edges are cut into so that samples are
/// about `spacing` apart.
pub(crate) fn pieces(f: &Facet, spacing: f64) -> usize {
    let third = sub(f.e2, f.e1);
    let longest = [f.e1, f.e2, third].iter().fold(0.0_f64, |m, e| m.max(dot(*e, *e)));
    whole((longest.sqrt() / spacing).ceil(), DIVISIONS_MAX).max(1)
}

/// How many pieces each triangle's edges are cut into so that samples are
/// about `spacing` apart, and how many samples that makes in all.
pub(crate) fn divisions(tris: &[Option<Facet>], spacing: f64) -> (Vec<usize>, usize) {
    let per: Vec<usize> =
        tris.iter().map(|f| f.as_ref().map_or(0, |f| pieces(f, spacing))).collect();
    let total = per.iter().map(|k| k * k).sum();
    (per, total)
}

/// How finely to cut each triangle when there are more triangles than
/// samples allowed. Walking the triangles in order, the area walked passes
/// `SAMPLES_MAX` equal steps of the whole; a triangle that passes `c` of them
/// is cut `floor(sqrt(c))` ways, so it gets at most `c` points, and one that
/// passes none gets no point. The points follow the area, small triangles
/// sharing them and large ones keeping their share, and there are never
/// more than `SAMPLES_MAX` of them.
pub(crate) fn spread_by_area(tris: &[Option<Facet>], area: f64) -> (Vec<usize>, usize) {
    let step = area / float(SAMPLES_MAX);
    let (mut walked, mut next, mut total) = (0.0, step / 2.0, 0_usize);
    let per = tris
        .iter()
        .map(|f| {
            let Some(f) = f else { return 0 };
            walked += f.area;
            let mut passed = 0_usize;
            while next <= walked {
                next += step;
                passed += 1;
            }
            let room = SAMPLES_MAX - total;
            let k = whole(float(passed.min(room)).sqrt(), DIVISIONS_MAX);
            total += k * k;
            k
        })
        .collect();
    (per, total)
}

/// The sample points of one triangle cut `k` ways: the centre of every small
/// triangle, those that point the same way as the whole and those between.
pub(crate) fn samples(f: &Facet, k: usize, out: &mut Vec<V3>) {
    out.clear();
    let at = |u: f64, v: f64| along(along(f.a, f.e1, u / float(k)), f.e2, v / float(k));
    for i in 0..k {
        for j in 0..k - i {
            out.push(at(float(i) + 1.0 / 3.0, float(j) + 1.0 / 3.0));
            if j + 1 < k - i {
                out.push(at(float(i) + 2.0 / 3.0, float(j) + 2.0 / 3.0));
            }
        }
    }
}

/// Which face each triangle belongs to, and which pairs of faces share an edge.
struct Faces {
    of: Vec<u32>,
    meet: HashSet<(u32, u32)>,
}

impl Faces {
    /// `counts`: how many triangles each face has, in the mesh's order.
    /// `None` when they do not add up to the mesh.
    fn new(mesh: &Mesh, counts: &[u32], weld: f64) -> Option<Faces> {
        let mut of = Vec::with_capacity(mesh.triangles.len());
        for (face, n) in counts.iter().enumerate() {
            of.extend(std::iter::repeat_n(u32::try_from(face).ok()?, *n as usize));
        }
        if of.len() != mesh.triangles.len() {
            return None;
        }
        let (group, _) = weld_vertices(&mesh.positions, weld);
        let mut first: HashMap<(usize, usize), u32> = HashMap::new();
        let mut meet = HashSet::new();
        for (t, face) in mesh.triangles.iter().zip(&of) {
            for k in 0..3 {
                let (a, b) = (*group.get(t[k] as usize)?, *group.get(t[(k + 1) % 3] as usize)?);
                let other = *first.entry((a.min(b), a.max(b))).or_insert(*face);
                if other != *face {
                    meet.insert((other.min(*face), other.max(*face)));
                }
            }
        }
        Some(Faces { of, meet })
    }

    /// Whether triangles `i` and `j` are on two faces that share an edge.
    fn meet(&self, i: usize, j: usize) -> bool {
        match (self.of.get(i), self.of.get(j)) {
            (Some(a), Some(b)) => a != b && self.meet.contains(&(*a.min(b), *a.max(b))),
            _ => false,
        }
    }
}

/// What the measurement found.
#[derive(Debug, Clone, PartialEq)]
pub struct Thickness {
    /// The thinnest wall, with the point on the surface it was measured from
    /// and the point opposite. `None`: no two surfaces of the body are opposed.
    pub thinnest: Option<(f64, V3, V3)>,
    /// Points measured through to an opposed surface.
    pub walls: usize,
    /// Points where the material tapers away between surfaces at an angle.
    pub tapered: usize,
    /// Points whose ray met nothing: grazing an edge exactly.
    pub missed: usize,
    /// About how far apart the points are. A thin place smaller than this
    /// across can fall between them.
    pub spacing: f64,
    /// Whether faces that meet along an edge were told apart from walls.
    /// Without it, only the angle between surfaces says what tapers.
    pub by_face: bool,
}

/// Measures the walls of a closed mesh whose triangles face outward.
/// `skin` is how far inside the surface each ray starts, to clear the
/// triangle it starts from and its neighbours; vertices nearer than that are
/// one. `face_triangles`: how many triangles each face has, where known.
pub fn measure(mesh: &Mesh, skin: f64, face_triangles: Option<&[u32]>) -> Thickness {
    assert!(skin > 0.0 && skin.is_finite(), "skin {skin} must be positive");
    let tris = facets(mesh);
    let area: f64 = tris.iter().flatten().map(|f| f.area).sum();
    let mut spacing = (area / float(SAMPLES_TARGET)).sqrt().max(skin);
    let (mut per, mut total) = divisions(&tris, spacing);
    // Coarsen until the samples are within their bound; each pass halves them at least.
    for _ in 0..64 {
        if total <= SAMPLES_MAX {
            break;
        }
        spacing *= 1.5;
        (per, total) = divisions(&tris, spacing);
    }
    if total > SAMPLES_MAX {
        // More triangles than samples allowed: points on a subset of them,
        // spread over the surface by area.
        (per, total) = spread_by_area(&tris, area);
        spacing = (area / float(total.max(1))).sqrt().max(skin);
    }
    let faces = face_triangles.and_then(|counts| Faces::new(mesh, counts, skin));
    let by_face = faces.is_some();
    let mut found = Thickness { thinnest: None, walls: 0, tapered: 0, missed: 0, spacing, by_face };
    let grid = Grid::new(&tris);
    let opposed = -OPPOSED_WITHIN_DEG.to_radians().cos();
    let mut points = Vec::new();
    for (i, f) in tris.iter().enumerate() {
        let Some(f) = f else { continue };
        samples(f, per[i], &mut points);
        let inward = f.normal.map(|v| -v);
        for p in &points {
            let origin = along(*p, inward, skin);
            let hit = first_hit(&grid, &tris, (origin, inward), i, 0.0);
            let Some((t, j)) = hit else {
                found.missed += 1;
                continue;
            };
            let Some(other) = tris.get(j).and_then(Option::as_ref) else { continue };
            let meet = faces.as_ref().is_some_and(|known| known.meet(i, j));
            if meet || dot(f.normal, other.normal) > opposed {
                found.tapered += 1;
                continue;
            }
            found.walls += 1;
            let through = t + skin;
            if found.thinnest.is_none_or(|(least, _, _)| through < least) {
                found.thinnest = Some((through, *p, along(origin, inward, t)));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A closed, outward-facing mesh of the convex prism over a polygon in
    /// XY (counter-clockwise), from z = 0 to `height`, and how many triangles
    /// each of its faces has: the bottom, the top, then each side.
    fn prism(outline: &[[f64; 2]], height: f64) -> (Mesh, Vec<u32>) {
        let n = outline.len();
        let mut positions = Vec::new();
        for z in [0.0, height] {
            positions.extend(outline.iter().map(|p| [p[0], p[1], z]));
        }
        let id = |i: usize, top: bool| u32::try_from(i % n + if top { n } else { 0 }).unwrap();
        let mut triangles = Vec::new();
        for i in 1..n - 1 {
            triangles.push([id(0, false), id(i + 1, false), id(i, false)]);
        }
        for i in 1..n - 1 {
            triangles.push([id(0, true), id(i, true), id(i + 1, true)]);
        }
        for i in 0..n {
            triangles.push([id(i, false), id(i + 1, false), id(i + 1, true)]);
            triangles.push([id(i, false), id(i + 1, true), id(i, true)]);
        }
        let cap = u32::try_from(n - 2).unwrap();
        let mut counts = vec![cap, cap];
        counts.extend(std::iter::repeat_n(2, n));
        (Mesh { positions, triangles }, counts)
    }

    #[test]
    fn a_block_is_as_thick_as_its_smallest_side() {
        let (block, faces) = prism(&[[0.0, 0.0], [40.0, 0.0], [40.0, 25.0], [0.0, 25.0]], 3.0);
        for known in [None, Some(faces.as_slice())] {
            let t = measure(&block, 1e-6, known);
            let (least, from, to) = t.thinnest.unwrap();
            assert!((least - 3.0).abs() < 1e-9, "{least}");
            // Measured straight through, between the two large faces.
            assert!((from[0] - to[0]).abs() < 1e-9 && (from[1] - to[1]).abs() < 1e-9);
            assert_eq!((t.tapered, t.missed, t.by_face), (0, 0, known.is_some()));
            assert!(t.walls > SAMPLES_TARGET / 2 && t.walls <= SAMPLES_MAX, "{}", t.walls);
        }
    }

    /// A slab `w` by `d` by `h` whose top and bottom are each cut into an
    /// `n` by `n` grid of squares, two triangles each, and how many triangles
    /// each face has: the bottom, the top, then the four sides.
    fn fine_slab(w: f64, d: f64, h: f64, n: u32) -> (Mesh, Vec<u32>) {
        let mut positions = Vec::new();
        for z in [0.0, h] {
            for j in 0..=n {
                for i in 0..=n {
                    positions.push([
                        w * f64::from(i) / f64::from(n),
                        d * f64::from(j) / f64::from(n),
                        z,
                    ]);
                }
            }
        }
        let at =
            |i: u32, j: u32, top: bool| j * (n + 1) + i + if top { (n + 1) * (n + 1) } else { 0 };
        let mut triangles = Vec::new();
        for top in [false, true] {
            for j in 0..n {
                for i in 0..n {
                    let (a, b, c, e) = (
                        at(i, j, top),
                        at(i + 1, j, top),
                        at(i + 1, j + 1, top),
                        at(i, j + 1, top),
                    );
                    if top {
                        triangles.extend([[a, b, c], [a, c, e]]);
                    } else {
                        triangles.extend([[a, c, b], [a, e, c]]);
                    }
                }
            }
        }
        let corners = [(0, 0), (n, 0), (n, n), (0, n)];
        for k in 0..4 {
            let ((i0, j0), (i1, j1)) = (corners[k], corners[(k + 1) % 4]);
            let (a, b) = (at(i0, j0, false), at(i1, j1, false));
            let (c, e) = (at(i1, j1, true), at(i0, j0, true));
            triangles.extend([[a, b, c], [a, c, e]]);
        }
        let cap = 2 * n * n;
        (Mesh { positions, triangles }, vec![cap, cap, 2, 2, 2, 2])
    }

    #[test]
    fn a_mesh_with_more_triangles_than_samples_is_still_measured() {
        let (slab, faces) = fine_slab(40.0, 25.0, 3.0, 320);
        assert!(slab.triangles.len() > SAMPLES_MAX, "{}", slab.triangles.len());
        for known in [None, Some(faces.as_slice())] {
            let t = measure(&slab, 1e-6, known);
            let (least, _, _) = t.thinnest.expect("a slab has a wall however fine its mesh");
            assert!((least - 3.0).abs() < 1e-9, "{least}");
            let points = t.walls + t.tapered + t.missed;
            assert!(points > SAMPLES_MAX / 2 && points <= SAMPLES_MAX, "{points}");
            // The reported spacing is what the points are actually spread at.
            let area = 2.0 * (40.0 * 25.0 + 40.0 * 3.0 + 25.0 * 3.0);
            assert!((t.spacing - (area / float(points)).sqrt()).abs() < 1e-9, "{}", t.spacing);
        }
    }

    #[test]
    fn spreading_by_area_never_exceeds_the_bound_and_follows_the_area() {
        let (slab, _) = fine_slab(40.0, 25.0, 3.0, 320);
        let tris = facets(&slab);
        let area: f64 = tris.iter().flatten().map(|f| f.area).sum();
        let (per, total) = spread_by_area(&tris, area);
        assert_eq!(per.iter().map(|k| k * k).sum::<usize>(), total);
        // The four sides are eight large triangles: they keep their share.
        let sides: usize = per[slab.triangles.len() - 8..].iter().map(|k| k * k).sum();
        let side_area = 2.0 * (40.0 * 3.0 + 25.0 * 3.0);
        assert!(float(sides) > 0.9 * side_area / area * float(SAMPLES_MAX), "{sides}");
        assert!(total <= SAMPLES_MAX && total > SAMPLES_MAX * 9 / 10, "{total}");
        // The top holds about as much area as the bottom, so about as many points.
        let half = slab.triangles.len() / 2 - 4;
        let bottom: usize = per[..half].iter().sum();
        let top: usize = per[half..2 * half].iter().sum();
        assert!(bottom.abs_diff(top) * 100 <= total, "{bottom} vs {top}");
    }

    #[test]
    fn a_ramp_tapers_and_is_not_called_thin() {
        // A ramp 20 long rising 10: its sloping face meets its floor at 26.6 degrees.
        let (ramp, faces) = prism(&[[0.0, 0.0], [20.0, 0.0], [0.0, 10.0]], 50.0);
        // The slope and the floor meet along the tip, so between them the material
        // tapers. The only wall is between the two ends, 50 apart.
        let t = measure(&ramp, 1e-6, Some(&faces));
        assert!((t.thinnest.unwrap().0 - 50.0).abs() < 1e-9, "{:?}", t.thinnest);
        assert!(t.tapered > 1000, "{}", t.tapered);
        // Without the faces only the angle is known, and a ramp this shallow is
        // within it: the tip is then reported, and the result says by_face is false.
        let blind = measure(&ramp, 1e-6, None);
        assert!(blind.thinnest.unwrap().0 < 1.0 && !blind.by_face);
        // A steeper ramp is told from a wall by its angle alone.
        let (steep, _) = prism(&[[0.0, 0.0], [10.0, 0.0], [0.0, 10.0]], 50.0);
        assert!((measure(&steep, 1e-6, None).thinnest.unwrap().0 - 50.0).abs() < 1e-9);
    }

    #[test]
    fn a_thin_fin_is_found_whichever_way_it_is_asked() {
        // 0.4 wide, 300 long and 80 tall: its two sides do not meet, so it is a wall.
        let (fin, faces) = prism(&[[0.0, 0.0], [300.0, 0.0], [300.0, 0.4], [0.0, 0.4]], 80.0);
        for known in [None, Some(faces.as_slice())] {
            assert!((measure(&fin, 1e-6, known).thinnest.unwrap().0 - 0.4).abs() < 1e-9);
        }
    }

    #[test]
    fn an_empty_or_degenerate_mesh_measures_nothing() {
        let none = measure(&Mesh::default(), 1e-6, None);
        assert_eq!((none.thinnest, none.walls), (None, 0));
        let flat = Mesh {
            positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
            triangles: vec![[0, 1, 2]],
        };
        assert_eq!(measure(&flat, 1e-6, None).walls, 0);
        // Face counts that do not add up to the mesh are not used.
        let (block, _) = prism(&[[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]], 4.0);
        assert!(!measure(&block, 1e-6, Some(&[1, 2, 3])).by_face);
    }
}
