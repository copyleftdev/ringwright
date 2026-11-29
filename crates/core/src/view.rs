//! What a viewer needs to draw a body: its triangles and its edges.
//!
//! The file is little-endian and flat, so reading it is a bounds check and a
//! copy. Coordinates are single precision, which is what a graphics card
//! takes; nothing is measured from this file.
//!
//! ```text
//! "RWVIEW02"
//! u32 title bytes, then the title in UTF-8
//! u32 positions,   then three f32 for each
//! u32 triangles,   then three u32 for each
//! u32 edges,       then for each: u32 points, three f32 for each
//! u32 faces,       then for each: u32 bytes and its name, u32 bytes and
//!                  what it is; then, if there are faces, one u32 for each
//!                  triangle: the face it is part of
//! ```
//!
//! A face's name is the JSON of a `FaceName`, the form a feature takes to
//! refer to it, or empty when the document has no way to say which face it
//! is.

use crate::geom_api::{EdgeSample, FaceInfo, FaceName, Mesh};

const MAGIC: &[u8; 8] = b"RWVIEW02";
/// Longest name or description of a face, in bytes.
pub const FACE_TEXT_BYTES_MAX: usize = 1024;
/// Closer than this, two face centres cannot be told apart by a point.
const CENTRES_APART: f64 = 1e-6;
/// Roles a feature can name a face by.
const NAMED_ROLES: [&str; 8] =
    ["start_cap", "end_cap", "side", "wall", "floor", "fillet", "chamfer", "shell"];
/// Longest title, in bytes.
pub const TITLE_BYTES_MAX: usize = 256;
/// Most positions, triangles, edges, or points along one edge.
pub const COUNT_MAX: usize = 1 << 24;

/// A body ready to draw.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scene {
    pub title: String,
    pub positions: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
    pub edges: Vec<Vec<[f32; 3]>>,
    /// The faces of the body, when the kernel says which triangle is whose.
    pub faces: Vec<FaceLabel>,
    /// For each triangle, its face in `faces`. Empty when `faces` is.
    pub face_of: Vec<u32>,
}

/// What a viewer says about a face that is picked.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FaceLabel {
    /// The JSON of a `FaceName` that means this face and no other, or empty.
    pub name: String,
    /// What the face is, for a person to read.
    pub about: String,
}

/// For each face, a name that means it and no other: the feature and role
/// alone where that is enough, then the index, then the face's own centre
/// as the point it is nearest. `None` where no name can single the face out.
pub fn face_names(faces: &[FaceInfo]) -> Vec<Option<FaceName>> {
    let alike = |a: &FaceInfo, b: &FaceInfo| a.feature == b.feature && a.role == b.role;
    let apart = |a: &FaceInfo, b: &FaceInfo| {
        let d2: f64 = (0..3).map(|k| (a.centroid[k] - b.centroid[k]).powi(2)).sum();
        d2.sqrt() > CENTRES_APART
    };
    faces
        .iter()
        .enumerate()
        .map(|(at, f)| {
            if f.feature.is_empty() || !NAMED_ROLES.contains(&f.role.as_str()) {
                return None;
            }
            let others = || faces.iter().enumerate().filter(move |(i, o)| *i != at && alike(f, o));
            let name = |index, nearest| FaceName {
                feature: f.feature.clone(),
                role: f.role.clone(),
                index,
                nearest,
            };
            // A cap's index is the kernel's business, not part of its name.
            let indexed = !f.role.ends_with("_cap");
            if others().next().is_none() {
                Some(name(None, None))
            } else if indexed && others().all(|(_, o)| o.index != f.index) {
                Some(name(Some(f.index), None))
            } else if others().all(|(_, o)| apart(f, o)) {
                Some(name(None, Some(f.centroid)))
            } else {
                None
            }
        })
        .collect()
}

/// The face as a person would describe it.
fn about(f: &FaceInfo) -> String {
    let mut text = format!("{}, area {:.4}", f.surface, f.area);
    if let Some(r) = f.radius {
        text.push_str(&format!(", radius {r:.4}"));
    }
    if f.feature.is_empty() || f.role == "unknown" {
        text.push_str("; the kernel lost track of where it came from");
    }
    text
}

/// Single precision is all a viewer draws with.
#[allow(clippy::cast_possible_truncation)]
fn narrow(p: &[f64; 3]) -> [f32; 3] {
    [p[0] as f32, p[1] as f32, p[2] as f32]
}

impl Scene {
    /// `faces` are the kernel's faces and how many triangles each has, in
    /// mesh order; without them the scene has no faces to pick.
    pub fn of(
        title: &str,
        mesh: &Mesh,
        edges: &[EdgeSample],
        faces: Option<(&[FaceInfo], &[u32])>,
    ) -> Scene {
        let mut scene = Scene {
            title: title.to_string(),
            positions: mesh.positions.iter().map(narrow).collect(),
            triangles: mesh.triangles.clone(),
            edges: edges.iter().map(|e| e.points.iter().map(narrow).collect()).collect(),
            ..Scene::default()
        };
        let Some((infos, counts)) = faces else {
            return scene;
        };
        let claimed: u64 = counts.iter().map(|n| u64::from(*n)).sum();
        let fits = u64::try_from(mesh.triangles.len()).is_ok_and(|n| n == claimed);
        if infos.len() != counts.len() || !fits {
            return scene;
        }
        let names = face_names(infos);
        scene.faces = infos
            .iter()
            .zip(&names)
            .map(|(info, name)| FaceLabel {
                name: name.as_ref().and_then(|n| serde_json::to_string(n).ok()).unwrap_or_default(),
                about: about(info),
            })
            .collect();
        for (face, n) in (0u32..).zip(counts) {
            scene.face_of.extend((0..*n).map(|_| face));
        }
        scene
    }
}

fn count(out: &mut Vec<u8>, what: &str, n: usize, most: usize) -> Result<(), String> {
    if n > most {
        return Err(format!("{n} {what} is more than a scene holds ({most})"));
    }
    let n = u32::try_from(n).map_err(|_| format!("{n} {what} does not fit the file"))?;
    out.extend_from_slice(&n.to_le_bytes());
    Ok(())
}

fn points(out: &mut Vec<u8>, points: &[[f32; 3]]) {
    for c in points.iter().flatten() {
        out.extend_from_slice(&c.to_le_bytes());
    }
}

/// The scene as the bytes of a file.
pub fn encode(scene: &Scene) -> Result<Vec<u8>, String> {
    let mut out = MAGIC.to_vec();
    count(&mut out, "title bytes", scene.title.len(), TITLE_BYTES_MAX)?;
    out.extend_from_slice(scene.title.as_bytes());
    count(&mut out, "positions", scene.positions.len(), COUNT_MAX)?;
    points(&mut out, &scene.positions);
    count(&mut out, "triangles", scene.triangles.len(), COUNT_MAX)?;
    for i in scene.triangles.iter().flatten() {
        out.extend_from_slice(&i.to_le_bytes());
    }
    count(&mut out, "edges", scene.edges.len(), COUNT_MAX)?;
    for edge in &scene.edges {
        count(&mut out, "points on an edge", edge.len(), COUNT_MAX)?;
        points(&mut out, edge);
    }
    count(&mut out, "faces", scene.faces.len(), COUNT_MAX)?;
    for face in &scene.faces {
        for text in [&face.name, &face.about] {
            count(&mut out, "bytes of face text", text.len(), FACE_TEXT_BYTES_MAX)?;
            out.extend_from_slice(text.as_bytes());
        }
    }
    let whose = if scene.faces.is_empty() { 0 } else { scene.triangles.len() };
    if scene.face_of.len() != whose {
        return Err("a scene with faces says which face each triangle is part of".into());
    }
    for face in &scene.face_of {
        out.extend_from_slice(&face.to_le_bytes());
    }
    Ok(out)
}

/// Reads a file from the front, refusing to run past its end.
struct Reader<'a> {
    rest: &'a [u8],
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        if n > self.rest.len() {
            return Err("the scene file ends early".into());
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }

    fn word(&mut self) -> Result<[u8; 4], String> {
        let mut w = [0u8; 4];
        w.copy_from_slice(self.take(4)?);
        Ok(w)
    }

    /// A count, checked against the limit and against the bytes that remain,
    /// so a corrupt count cannot ask for memory the file does not back.
    fn count(&mut self, what: &str, most: usize, bytes_each: usize) -> Result<usize, String> {
        let n = usize::try_from(u32::from_le_bytes(self.word()?))
            .map_err(|_| format!("the count of {what} does not fit this machine"))?;
        if n > most || n.saturating_mul(bytes_each) > self.rest.len() {
            return Err(format!("the scene file claims {n} {what}, more than it holds"));
        }
        Ok(n)
    }

    fn text(&mut self, what: &str, most: usize) -> Result<String, String> {
        let len = self.count(what, most, 1)?;
        String::from_utf8(self.take(len)?.to_vec()).map_err(|_| format!("{what}: not UTF-8"))
    }

    fn points(&mut self, n: usize) -> Result<Vec<[f32; 3]>, String> {
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let mut p = [0f32; 3];
            for c in &mut p {
                *c = f32::from_le_bytes(self.word()?);
            }
            if p.iter().any(|c| !c.is_finite()) {
                return Err("the scene file holds a coordinate that is not a number".into());
            }
            out.push(p);
        }
        Ok(out)
    }
}

/// The faces, and for each of `triangles` triangles the face it is part of.
fn decode_faces(r: &mut Reader, triangles: usize) -> Result<(Vec<FaceLabel>, Vec<u32>), String> {
    let n = r.count("faces", COUNT_MAX, 8)?;
    let mut faces = Vec::with_capacity(n);
    for _ in 0..n {
        let name = r.text("bytes of face text", FACE_TEXT_BYTES_MAX)?;
        let about = r.text("bytes of face text", FACE_TEXT_BYTES_MAX)?;
        faces.push(FaceLabel { name, about });
    }
    let whose = if faces.is_empty() { 0 } else { triangles };
    if whose.saturating_mul(4) > r.rest.len() {
        return Err("the scene file ends early".into());
    }
    let mut face_of = Vec::with_capacity(whose);
    for _ in 0..whose {
        let face = u32::from_le_bytes(r.word()?);
        if usize::try_from(face).map_or(true, |f| f >= faces.len()) {
            return Err("a triangle is part of a face that is not in the scene".into());
        }
        face_of.push(face);
    }
    Ok((faces, face_of))
}

/// Reads back what `encode` writes. Every index is checked.
pub fn decode(bytes: &[u8]) -> Result<Scene, String> {
    let mut r = Reader { rest: bytes };
    if r.take(MAGIC.len())? != MAGIC {
        return Err("not a Ringwright scene file".into());
    }
    let title = r.text("title bytes", TITLE_BYTES_MAX)?;
    let n = r.count("positions", COUNT_MAX, 12)?;
    let positions = r.points(n)?;
    let n = r.count("triangles", COUNT_MAX, 12)?;
    let mut triangles = Vec::with_capacity(n);
    for _ in 0..n {
        let mut t = [0u32; 3];
        for i in &mut t {
            *i = u32::from_le_bytes(r.word()?);
        }
        if t.iter().any(|i| usize::try_from(*i).map_or(true, |i| i >= positions.len())) {
            return Err("a triangle refers to a position that is not in the scene".into());
        }
        triangles.push(t);
    }
    let n = r.count("edges", COUNT_MAX, 4)?;
    let mut edges = Vec::with_capacity(n);
    for _ in 0..n {
        let len = r.count("points on an edge", COUNT_MAX, 12)?;
        edges.push(r.points(len)?);
    }
    let (faces, face_of) = decode_faces(&mut r, triangles.len())?;
    if !r.rest.is_empty() {
        return Err("the scene file has bytes after its end".into());
    }
    Ok(Scene { title, positions, triangles, edges, faces, face_of })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Scene {
        Scene {
            title: "plate r3".into(),
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.5, -2.0]],
            triangles: vec![[0, 1, 2]],
            edges: vec![vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]], vec![]],
            faces: vec![FaceLabel { name: "{}".into(), about: "plane, area 1".into() }],
            face_of: vec![0],
        }
    }

    #[test]
    fn a_scene_reads_back_as_written() {
        let scene = sample();
        assert_eq!(decode(&encode(&scene).unwrap()).unwrap(), scene);
        assert_eq!(decode(&encode(&Scene::default()).unwrap()).unwrap(), Scene::default());
    }

    #[test]
    fn a_damaged_file_is_refused_wherever_it_is_cut_or_changed() {
        let bytes = encode(&sample()).unwrap();
        for cut in 0..bytes.len() {
            assert!(decode(&bytes[..cut]).is_err(), "cut at {cut} was accepted");
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(decode(&longer).is_err());
        // Any count turned huge must be refused before memory is asked for.
        for at in (0..bytes.len().saturating_sub(3)).step_by(1) {
            let mut bad = bytes.clone();
            bad[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            if let Ok(scene) = decode(&bad) {
                assert!(scene.positions.len() <= 3 && scene.edges.len() <= 2);
                assert!(scene.faces.len() <= 1);
            }
        }
    }

    fn face(feature: &str, role: &str, index: u32, centroid: [f64; 3]) -> FaceInfo {
        FaceInfo {
            feature: feature.into(),
            role: role.into(),
            index,
            surface: "plane".into(),
            area: 1.0,
            centroid,
            normal: None,
            axis_point: None,
            axis_dir: None,
            radius: None,
        }
    }

    /// The faces a name covers, the way the kernel side reads one.
    fn covered(name: &FaceName, faces: &[FaceInfo]) -> Vec<usize> {
        let all: Vec<usize> = (0..faces.len())
            .filter(|i| {
                let f = &faces[*i];
                f.feature == name.feature
                    && f.role == name.role
                    && name.index.is_none_or(|n| n == f.index)
            })
            .collect();
        let Some(point) = name.nearest else {
            return all;
        };
        let far =
            |i: &usize| -> f64 { (0..3).map(|k| (faces[*i].centroid[k] - point[k]).powi(2)).sum() };
        let least = all.iter().map(far).fold(f64::INFINITY, f64::min);
        all.into_iter().filter(|i| far(i) <= least).collect()
    }

    #[test]
    fn each_face_gets_the_shortest_name_that_means_only_it() {
        let faces = [
            face("base", "end_cap", 0, [0.0, 0.0, 5.0]),
            face("base", "side", 0, [1.0, 0.0, 0.0]),
            face("base", "side", 1, [0.0, 1.0, 0.0]),
            // One wall the kernel split in two, and two caps of one pattern.
            face("slot", "wall", 2, [3.0, 0.0, 0.0]),
            face("slot", "wall", 2, [4.0, 0.0, 0.0]),
            face("posts", "end_cap", 0, [7.0, 0.0, 9.0]),
            face("posts", "end_cap", 0, [8.0, 0.0, 9.0]),
            // Faces nothing can tell apart, and faces the kernel lost.
            face("twin", "floor", 0, [1.0, 1.0, 1.0]),
            face("twin", "floor", 0, [1.0, 1.0, 1.0]),
            face("", "side", 0, [0.0; 3]),
            face("base", "unknown", 0, [0.0; 3]),
        ];
        let names = face_names(&faces);
        let shape = |n: &Option<FaceName>| n.as_ref().map(|n| (n.index, n.nearest.is_some()));
        let shapes: Vec<_> = names.iter().map(shape).collect();
        let (plain, indexed) = (Some((None, false)), |i| Some((Some(i), false)));
        let near = Some((None, true));
        let expected =
            [plain, indexed(0), indexed(1), near, near, near, near, None, None, None, None];
        assert_eq!(shapes, expected);
        for (at, name) in names.iter().enumerate() {
            if let Some(name) = name {
                assert_eq!(covered(name, &faces), [at], "{name:?}");
            }
        }
    }

    #[test]
    fn a_scene_carries_its_faces_only_when_they_account_for_every_triangle() {
        let mesh = Mesh {
            positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            triangles: vec![[0, 1, 2], [0, 1, 3], [0, 2, 3]],
        };
        let infos = [face("base", "end_cap", 0, [0.0; 3]), face("base", "side", 4, [1.0; 3])];
        let scene = Scene::of("t", &mesh, &[], Some((&infos, &[1, 2])));
        assert_eq!(scene.face_of, [0, 1, 1]);
        assert_eq!(scene.faces[1].name, r#"{"feature":"base","role":"side"}"#);
        assert_eq!(decode(&encode(&scene).unwrap()).unwrap(), scene);
        for counts in [&[1u32, 1][..], &[3]] {
            let scene = Scene::of("t", &mesh, &[], Some((&infos, counts)));
            assert!(scene.faces.is_empty() && scene.face_of.is_empty());
        }
        let mut bad = scene.clone();
        bad.face_of[2] = 2;
        assert!(decode(&encode(&bad).unwrap()).is_err());
    }

    #[test]
    fn a_triangle_that_points_outside_the_scene_is_refused() {
        let mut scene = sample();
        scene.triangles[0][2] = 3;
        assert!(decode(&encode(&scene).unwrap()).is_err());
    }
}
