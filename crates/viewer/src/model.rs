//! Turns a scene into what the graphics card draws: corners with normals,
//! and edge segments.

use ringwright_core::geom_api::Mesh;
use ringwright_core::review;
use ringwright_core::view::{self, FaceLabel, Scene};
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

/// Largest file the viewer reads.
const FILE_BYTES_MAX: u64 = 1 << 30;
/// Faces meeting at less than this angle are shaded as one curved surface;
/// 40 degrees keeps a chamfer sharp and a tessellated cylinder round.
const CREASE_COS: f32 = 0.766;
/// Most neighbours looked at around one corner when smoothing.
const NEIGHBOURS_MAX: usize = 256;
/// Floats in one corner: position, normal, and the number of its face, or
/// -1 when the scene does not say.
pub const CORNER_FLOATS: usize = 7;
/// Floats in one triangle.
const TRIANGLE_FLOATS: usize = 3 * CORNER_FLOATS;
/// Floats in one segment: start, end, colour.
pub const SEGMENT_FLOATS: usize = 10;

const EDGE_COLOUR: [f32; 4] = [0.02, 0.03, 0.04, 1.0];

pub type V3 = [f32; 3];

pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn scale(a: V3, k: f32) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}
pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
/// The unit vector along `a`, or `None` when `a` has no length to speak of.
pub fn unit(a: V3) -> Option<V3> {
    let len = dot(a, a).sqrt();
    (len > f32::MIN_POSITIVE && len.is_finite()).then(|| scale(a, 1.0 / len))
}

/// A body ready for the graphics card.
#[derive(Debug, Clone, Default)]
pub struct Model {
    pub title: String,
    /// `CORNER_FLOATS` for each corner of each triangle.
    pub corners: Vec<f32>,
    /// `SEGMENT_FLOATS` for each piece of each edge.
    pub segments: Vec<f32>,
    pub center: V3,
    /// Radius of the sphere around `center` that holds the body; never zero.
    pub radius: f32,
    /// Opposite corners of the box that holds the body.
    pub low: V3,
    pub high: V3,
    pub triangles: usize,
    pub edges: usize,
    /// The faces that can be picked; empty when the scene has none.
    pub faces: Vec<FaceLabel>,
}

/// Where a line of sight first meets the body.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// The face that was met, when the scene says which face it is.
    pub face: Option<usize>,
    pub point: V3,
}

impl Model {
    /// The nearest place the line from `origin` along `along` meets a
    /// triangle, front or back. Every triangle is tried: a few milliseconds
    /// for millions, once for each click.
    pub fn pick(&self, origin: V3, along: V3) -> Option<Hit> {
        let mut best: Option<(f32, &[f32; TRIANGLE_FLOATS])> = None;
        for tri in self.corners.as_chunks::<TRIANGLE_FLOATS>().0 {
            let corner = |k: usize| {
                [tri[k * CORNER_FLOATS], tri[k * CORNER_FLOATS + 1], tri[k * CORNER_FLOATS + 2]]
            };
            let (a, b, c) = (corner(0), corner(1), corner(2));
            // Moller and Trumbore's test: solve for where on the triangle
            // and how far along the line they meet.
            let (ab, ac) = (sub(b, a), sub(c, a));
            let p = cross(along, ac);
            let det = dot(ab, p);
            if det.abs() < f32::MIN_POSITIVE {
                continue;
            }
            let from_a = sub(origin, a);
            let u = dot(from_a, p) / det;
            let q = cross(from_a, ab);
            let v = dot(along, q) / det;
            let far = dot(ac, q) / det;
            let inside = u >= 0.0 && v >= 0.0 && u + v <= 1.0 && far > 0.0;
            if inside && best.is_none_or(|(nearest, _)| far < nearest) {
                best = Some((far, tri));
            }
        }
        let (far, tri) = best?;
        // Face numbers are whole and far below where single precision runs
        // out of them, so the float holds the number exactly.
        let face = (0..self.faces.len()).find(|f| (*f as f32 - tri[CORNER_FLOATS - 1]).abs() < 0.5);
        Some(Hit { face, point: add(origin, scale(along, far)) })
    }
}

/// One of the three planes through the origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plane {
    Xy,
    Xz,
    Yz,
}

impl Plane {
    pub const ALL: [Plane; 3] = [Plane::Xy, Plane::Xz, Plane::Yz];

    /// The two axes that lie in the plane.
    fn axes(self) -> (usize, usize) {
        match self {
            Plane::Xy => (0, 1),
            Plane::Xz => (0, 2),
            Plane::Yz => (1, 2),
        }
    }
}

/// Most lines of a grid in one direction.
const GRID_LINES_MAX: usize = 96;
const GRID_COLOUR: [f32; 4] = [0.072, 0.072, 0.072, 1.0];
/// The line of the grid along each axis of the frame: x red, y green, z blue.
const GRID_AXIS_COLOURS: [[f32; 4]; 3] =
    [[0.62, 0.035, 0.075, 1.0], [0.19, 0.50, 0.0, 1.0], [0.02, 0.21, 0.80, 1.0]];

/// The spacing of grid lines for a body of this size: 1, 2 or 5 times a
/// power of ten, so about ten lines cross the body.
pub fn grid_step(radius: f32) -> f32 {
    let rough = (radius / 5.0).max(1e-6);
    let decade = 10f32.powf(rough.log10().floor());
    match rough / decade {
        r if r >= 5.0 => decade * 5.0,
        r if r >= 2.0 => decade * 2.0,
        _ => decade,
    }
}

/// Grid lines in a plane through the origin, on whole multiples of the
/// spacing, covering the body with room to spare. The line along each axis
/// is in that axis's colour.
pub fn grid(plane: Plane, center: V3, radius: f32) -> Vec<f32> {
    let step = grid_step(radius);
    let (u, v) = plane.axes();
    let reach = (radius * 1.75 / step).ceil() * step;
    let range = |axis: usize| {
        let middle = (center[axis] / step).round() * step;
        (middle - reach, middle + reach)
    };
    let mut out = Vec::new();
    for (along, across) in [(u, v), (v, u)] {
        let (from, to) = range(across);
        let (start, end) = range(along);
        let mut at = from;
        let mut lines = 0;
        while at <= to + step * 0.5 && lines < GRID_LINES_MAX {
            let (mut a, mut b) = ([0.0; 3], [0.0; 3]);
            (a[across], b[across]) = (at, at);
            (a[along], b[along]) = (start, end);
            out.extend_from_slice(&a);
            out.extend_from_slice(&b);
            let on_axis = at.abs() < step * 0.25;
            out.extend_from_slice(if on_axis { &GRID_AXIS_COLOURS[along] } else { &GRID_COLOUR });
            at += step;
            lines += 1;
        }
    }
    out
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(FILE_BYTES_MAX + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if u64::try_from(bytes.len()).map_or(true, |n| n > FILE_BYTES_MAX) {
        return Err(format!("{} is larger than the viewer reads", path.display()));
    }
    Ok(bytes)
}

fn obj(bytes: Vec<u8>, title: &str) -> Result<Scene, String> {
    let text = String::from_utf8(bytes).map_err(|_| "the OBJ file is not text".to_string())?;
    let mesh: Mesh = review::parse_obj(&text)?;
    Ok(Scene::of(title, &mesh, &[], None))
}

/// Hash and parse the same bytes. The editable window never follows this path.
pub fn verified_obj(path: &Path, digest: &str, title: &str) -> Result<Model, String> {
    let bytes = read_bytes(path)?;
    if ringwright_core::digest::sha256_hex(&bytes) != digest {
        return Err("candidate mesh digest does not match".into());
    }
    let scene = obj(bytes, title)?;
    if scene.triangles.is_empty() {
        return Err("candidate has no geometry to review".into());
    }
    Ok(build(&scene))
}

/// Reads a scene file, or a Wavefront OBJ mesh.
pub fn load(path: &Path) -> Result<Model, String> {
    let bytes = read_bytes(path)?;
    let is_obj = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("obj"));
    let scene = if is_obj {
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        obj(bytes, &title)?
    } else {
        view::decode(&bytes)?
    };
    Ok(build(&scene))
}

/// For each position, the positions that coincide with it share one number.
fn weld(positions: &[V3]) -> Vec<usize> {
    let mut seen: HashMap<[u32; 3], usize> = HashMap::with_capacity(positions.len());
    positions
        .iter()
        .map(|p| {
            // Adding zero turns -0.0 into 0.0, so the two compare equal.
            let key = [(p[0] + 0.0).to_bits(), (p[1] + 0.0).to_bits(), (p[2] + 0.0).to_bits()];
            let next = seen.len();
            *seen.entry(key).or_insert(next)
        })
        .collect()
}

/// The triangles around each welded point: `(starts, triangles)`, where the
/// triangles around point `w` are `triangles[starts[w]..starts[w + 1]]`.
fn around(welded: &[usize], corners: &[[usize; 3]]) -> (Vec<usize>, Vec<usize>) {
    let points = welded.iter().max().map_or(0, |m| m + 1);
    let mut starts = vec![0usize; points + 1];
    for c in corners.iter().flatten() {
        starts[welded[*c] + 1] += 1;
    }
    for w in 0..points {
        starts[w + 1] += starts[w];
    }
    let mut filled = starts.clone();
    let mut list = vec![0usize; starts[points]];
    for (t, tri) in corners.iter().enumerate() {
        for c in tri {
            let w = welded[*c];
            list[filled[w]] = t;
            filled[w] += 1;
        }
    }
    (starts, list)
}

/// One normal for each corner of each triangle: the triangle's own, blended
/// with its neighbours around that corner where they meet at a shallow angle.
fn normals(positions: &[V3], corners: &[[usize; 3]]) -> Vec<[V3; 3]> {
    // Cross products: the direction is the normal, the length twice the area.
    let weighted: Vec<V3> = corners
        .iter()
        .map(|t| {
            cross(sub(positions[t[1]], positions[t[0]]), sub(positions[t[2]], positions[t[0]]))
        })
        .collect();
    let units: Vec<Option<V3>> = weighted.iter().map(|n| unit(*n)).collect();
    let welded = weld(positions);
    let (starts, list) = around(&welded, corners);
    corners
        .iter()
        .enumerate()
        .map(|(t, tri)| {
            let Some(own) = units[t] else {
                return [[0.0, 0.0, 1.0]; 3];
            };
            tri.map(|c| {
                let w = welded[c];
                let near = &list[starts[w]..starts[w + 1]];
                let mut sum = [0.0; 3];
                for &s in near.iter().take(NEIGHBOURS_MAX) {
                    if units[s].is_some_and(|other| dot(own, other) > CREASE_COS) {
                        sum = add(sum, weighted[s]);
                    }
                }
                unit(sum).unwrap_or(own)
            })
        })
        .collect()
}

/// Opposite corners of the box that holds the points.
fn bounds(points: impl Iterator<Item = V3>) -> (V3, V3) {
    let mut low = [f32::INFINITY; 3];
    let mut high = [f32::NEG_INFINITY; 3];
    for p in points {
        for k in 0..3 {
            low[k] = low[k].min(p[k]);
            high[k] = high[k].max(p[k]);
        }
    }
    if low[0] > high[0] {
        return ([-0.5; 3], [0.5; 3]);
    }
    (low, high)
}

pub fn build(scene: &Scene) -> Model {
    // `decode` and `parse_obj` have checked every index against the positions.
    let corners: Vec<[usize; 3]> = scene
        .triangles
        .iter()
        .filter_map(|t| {
            let at = |i: u32| usize::try_from(i).ok().filter(|i| *i < scene.positions.len());
            Some([at(t[0])?, at(t[1])?, at(t[2])?])
        })
        .collect();
    let normals = normals(&scene.positions, &corners);
    let mut out = Vec::with_capacity(corners.len() * 3 * CORNER_FLOATS);
    // `filter_map` above dropped nothing, so triangles and faces line up.
    let whose = (scene.face_of.len() == corners.len()).then_some(&scene.face_of);
    for (t, (tri, ns)) in corners.iter().zip(&normals).enumerate() {
        let face = whose.map_or(-1.0, |faces| faces[t] as f32);
        for (c, n) in tri.iter().zip(ns) {
            out.extend_from_slice(&scene.positions[*c]);
            out.extend_from_slice(n);
            out.push(face);
        }
    }
    let mut segments = Vec::new();
    for edge in &scene.edges {
        for pair in edge.windows(2) {
            segments.extend_from_slice(&pair[0]);
            segments.extend_from_slice(&pair[1]);
            segments.extend_from_slice(&EDGE_COLOUR);
        }
    }
    let every = scene.positions.iter().chain(scene.edges.iter().flatten()).copied();
    let (low, high) = bounds(every);
    let center = scale(add(low, high), 0.5);
    let half = sub(high, center);
    let radius = dot(half, half).sqrt().max(1e-6);
    assert_eq!(out.len(), corners.len() * 3 * CORNER_FLOATS);
    assert_eq!(segments.len() % SEGMENT_FLOATS, 0);
    Model {
        title: scene.title.clone(),
        corners: out,
        segments,
        center,
        radius,
        low,
        high,
        triangles: corners.len(),
        edges: scene.edges.len(),
        faces: if whose.is_some() { scene.faces.clone() } else { Vec::new() },
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A box from the origin to `size`, each face with its own four positions
    /// when `split`, or all faces sharing the eight corners when not.
    pub fn block(size: V3, split: bool) -> Scene {
        let corner = |i: usize| {
            [
                if i & 1 == 0 { 0.0 } else { size[0] },
                if i & 2 == 0 { 0.0 } else { size[1] },
                if i & 4 == 0 { 0.0 } else { size[2] },
            ]
        };
        // Each face's corners, counter-clockwise seen from outside.
        let faces: [[usize; 4]; 6] =
            [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let mut scene = Scene { title: "block".into(), ..Scene::default() };
        if !split {
            scene.positions = (0..8).map(corner).collect();
        }
        for face in faces {
            let ids: Vec<u32> = if split {
                face.iter()
                    .map(|i| {
                        scene.positions.push(corner(*i));
                        u32::try_from(scene.positions.len() - 1).unwrap()
                    })
                    .collect()
            } else {
                face.iter().map(|i| u32::try_from(*i).unwrap()).collect()
            };
            scene.triangles.push([ids[0], ids[1], ids[2]]);
            scene.triangles.push([ids[0], ids[2], ids[3]]);
            let face = u32::try_from(scene.faces.len()).unwrap();
            scene.face_of.extend([face, face]);
            let name = format!(r#"{{"feature":"block","role":"side","index":{face}}}"#);
            scene.faces.push(FaceLabel { name, about: "plane".into() });
        }
        let edges = [[0, 1], [1, 3], [3, 2], [2, 0], [4, 5], [5, 7], [7, 6], [6, 4]];
        scene.edges = edges.iter().map(|e| vec![corner(e[0]), corner(e[1])]).collect();
        scene
    }

    fn corner_normals(model: &Model) -> Vec<(V3, V3)> {
        let corners = model.corners.as_chunks::<CORNER_FLOATS>().0;
        corners.iter().map(|c| ([c[0], c[1], c[2]], [c[3], c[4], c[5]])).collect()
    }

    #[test]
    fn a_box_keeps_its_corners_sharp_however_its_positions_are_shared() {
        for split in [true, false] {
            let model = build(&block([2.0, 3.0, 4.0], split));
            assert_eq!(model.triangles, 12);
            assert_eq!(model.segments.len(), 8 * SEGMENT_FLOATS);
            for (p, n) in corner_normals(&model) {
                // Each normal is one axis, pointing out of the face it is on.
                let axis = (0..3).find(|k| n[*k].abs() > 0.999).expect("an axis normal");
                let outward = if n[axis] > 0.0 { [2.0, 3.0, 4.0][axis] } else { 0.0 };
                assert!((p[axis] - outward).abs() < 1e-6, "split {split}: {p:?} {n:?}");
            }
            assert_eq!(model.center, [1.0, 1.5, 2.0]);
            assert!((model.radius - (1.0f32 + 2.25 + 4.0).sqrt()).abs() < 1e-5);
        }
    }

    #[test]
    fn a_faceted_cylinder_is_shaded_round() {
        // The wall of a cylinder about Z, as 24 flat strips with their own
        // positions: every normal should point straight out from the axis.
        let mut scene = Scene::default();
        let rim = |i: usize, z: f32| {
            let a = (i % 24) as f32 * std::f32::consts::TAU / 24.0;
            [a.cos(), a.sin(), z]
        };
        for i in 0..24 {
            let base = u32::try_from(scene.positions.len()).unwrap();
            scene.positions.extend([rim(i, 0.0), rim(i + 1, 0.0), rim(i + 1, 1.0), rim(i, 1.0)]);
            scene.triangles.push([base, base + 1, base + 2]);
            scene.triangles.push([base, base + 2, base + 3]);
        }
        for (p, n) in corner_normals(&build(&scene)) {
            let radial = [p[0], p[1], 0.0];
            assert!(dot(n, radial) > 0.999, "{p:?} has normal {n:?}");
        }
    }

    #[test]
    fn a_line_of_sight_picks_the_face_it_meets_first() {
        // The faces of `block` in order: z low, z high, y low, y high, x low, x high.
        let model = build(&block([2.0, 3.0, 4.0], true));
        assert_eq!(model.faces.len(), 6);
        let cases = [
            ([1.0, 1.0, 9.0], [0.0, 0.0, -1.0], 1, [1.0, 1.0, 4.0]),
            ([1.0, 1.0, -9.0], [0.0, 0.0, 1.0], 0, [1.0, 1.0, 0.0]),
            ([-5.0, 0.5, 0.5], [1.0, 0.0, 0.0], 4, [0.0, 0.5, 0.5]),
            ([0.5, 9.0, 3.5], [0.0, -1.0, 0.0], 3, [0.5, 3.0, 3.5]),
            // From inside, the wall ahead is met from its back.
            ([1.0, 1.0, 1.0], [1.0, 0.0, 0.0], 5, [2.0, 1.0, 1.0]),
        ];
        for (origin, along, face, point) in cases {
            let hit = model.pick(origin, along).expect("the line meets the block");
            assert_eq!(hit.face, Some(face), "from {origin:?}");
            assert!(dot(sub(hit.point, point), sub(hit.point, point)) < 1e-8);
        }
        assert_eq!(model.pick([5.0, 5.0, 9.0], [0.0, 0.0, -1.0]), None, "beside the block");
        assert_eq!(model.pick([1.0, 1.0, 9.0], [0.0, 0.0, 1.0]), None, "looking away");
        // A scene with no faces can still be hit; it has no face to report.
        let mut bare = block([2.0, 3.0, 4.0], true);
        (bare.faces, bare.face_of) = (Vec::new(), Vec::new());
        let hit = build(&bare).pick([1.0, 1.0, 9.0], [0.0, 0.0, -1.0]).unwrap();
        assert_eq!(hit.face, None);
    }

    #[test]
    fn a_grid_has_round_spacing_and_passes_through_the_origin() {
        for (radius, step) in [(1.0, 0.2), (7.0, 1.0), (12.0, 2.0), (30.0, 5.0), (400.0, 50.0)] {
            assert!((grid_step(radius) / step - 1.0).abs() < 1e-4, "radius {radius}");
        }
        for plane in Plane::ALL {
            let lines = grid(plane, [3.0, -2.0, 1.0], 12.0);
            assert_eq!(lines.len() % SEGMENT_FLOATS, 0);
            let lines = lines.as_chunks::<SEGMENT_FLOATS>().0;
            assert!(lines.len() > 20 && lines.len() <= 2 * GRID_LINES_MAX);
            // Every line lies in the plane, on a whole multiple of the spacing.
            let flat = 3 - plane.axes().0 - plane.axes().1;
            assert!(lines.iter().all(|l| l[flat] == 0.0 && l[3 + flat] == 0.0));
            let coloured =
                |l: &&[f32; SEGMENT_FLOATS]| GRID_AXIS_COLOURS.iter().any(|c| l[6..10] == c[..]);
            assert_eq!(
                lines.iter().filter(coloured).count(),
                2,
                "one coloured line along each axis"
            );
            // Each is in the colour of the axis it runs along.
            for axis in [plane.axes().0, plane.axes().1] {
                let runs = |l: &&[f32; SEGMENT_FLOATS]| {
                    l[axis] != l[3 + axis] && l[6..10] == GRID_AXIS_COLOURS[axis][..]
                };
                assert_eq!(lines.iter().filter(runs).count(), 1, "axis {axis}");
            }
        }
    }

    #[test]
    fn nothing_and_slivers_still_make_a_model() {
        let empty = build(&Scene::default());
        assert!(empty.corners.is_empty() && empty.radius > 0.5);
        let sliver = Scene {
            positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
            triangles: vec![[0, 1, 2]],
            ..Scene::default()
        };
        let model = build(&sliver);
        assert!(model.corners.iter().all(|c| c.is_finite()));
    }
}
