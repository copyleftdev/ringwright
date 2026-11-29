//! Open CASCADE Technology backend, through Ringwright's own bridge
//! (`ringwright-occt-bridge`).
//!
//! The bridge carries the provenance of every face through each boolean using
//! OCCT's operation history, and exposes `BRepCheck_Analyzer`, exact mass
//! properties and STEP export to memory.

use ringwright_core::geom_api::KernelMeasures;
use ringwright_core::geom_api::{
    BackendInfo, EdgeSample, FaceInfo, GeomOp, GeomRequest, GeomResponse, Mesh,
};
use ringwright_core::geom_api::{BlendKind, FaceName, Frame3};
use ringwright_core::geom_api::{LineKind, ProjectedView, ViewLine};
use ringwright_core::geom_api::{ProfileArc, SweepAxis, SweepKind, SweepMode};
use ringwright_core::schema::{Failure, FailureCode, Res};
use ringwright_occt_bridge::{Arc, Axis, Body, Frame, Profile, Role, Surface};
use ringwright_occt_bridge::{Blend, FaceId};
use serde_json::json;

pub const OPS: &[&str] = ringwright_core::geom_api::GEOM_OPS;

pub fn version() -> String {
    format!(
        "OCCT {} via ringwright-occt-bridge {}",
        ringwright_occt_bridge::occt_version(),
        env!("CARGO_PKG_VERSION")
    )
}

fn kernel(what: &str, e: ringwright_occt_bridge::Error) -> Failure {
    Failure::new(FailureCode::InvalidGeometry, format!("OCCT {what}: {e}"))
}

fn unsupported(m: String) -> Failure {
    Failure::new(FailureCode::UnsupportedOperation, m).with(json!({ "supported_ops": OPS }))
}

fn bridge_arc(arc: &ProfileArc) -> Res<Arc> {
    let edge = u32::try_from(arc.edge).map_err(|_| unsupported("profile is too long".into()))?;
    Ok(Arc { edge, center: arc.center, clockwise: arc.clockwise })
}

/// A profile turned counter-clockwise: its points, its arcs, and the
/// document's edge number for each of the kernel's.
type Turned = (Vec<[f64; 2]>, Vec<Arc>, Vec<u32>);

/// The profile as the kernel wants it for a solid, counter-clockwise, with
/// the document's edge number for each of the kernel's.
fn counter_clockwise(profile: &[[f64; 2]], arcs: &[ProfileArc]) -> Res<Turned> {
    let n = u32::try_from(profile.len()).map_err(|_| unsupported("profile is too long".into()))?;
    if ringwright_core::profile::area(profile, arcs) >= 0.0 {
        let arcs = arcs.iter().map(bridge_arc).collect::<Res<_>>()?;
        return Ok((profile.to_vec(), arcs, (0..n).collect()));
    }
    // Reversed edge k runs from point n-1-k to n-2-k, which is document edge n-2-k.
    let (points, turned) = ringwright_core::profile::reversed(profile, arcs);
    let arcs = turned.iter().map(bridge_arc).collect::<Res<_>>()?;
    Ok((points, arcs, (0..n).map(|k| (2 * n - 2 - k) % n).collect()))
}

/// A body being built from a plan, with what is needed to name its faces.
#[derive(Default)]
struct Build<'a> {
    /// Features applied so far. The bridge knows feature `i` as number `i + 1`;
    /// 0 means "no provenance".
    features: Vec<&'a str>,
    body: Option<Body>,
    depth: f64,
    /// Document profile edge that side `i` of the extrusion was swept from.
    side_of: Vec<u32>,
    /// The extrusion's number: only its profile is turned for the kernel.
    extrusion: u32,
}

impl<'a> Build<'a> {
    fn next_number(&self) -> Res<u32> {
        u32::try_from(self.features.len() + 1)
            .map_err(|_| unsupported("too many features in one plan".into()))
    }

    /// The body, if `target` names a feature already applied to it.
    fn target(&mut self, target: &str, op: &GeomOp) -> Res<&mut Body> {
        match &mut self.body {
            Some(b) if self.features.contains(&target) => Ok(b),
            _ => Err(unsupported(format!(
                "{} must target a feature of the body built so far, not {target:?}",
                op.name()
            ))),
        }
    }

    fn extrude(&mut self, profile: &[[f64; 2]], arcs: &[ProfileArc], depth: f64) -> Res<()> {
        if self.body.is_some() {
            return Err(unsupported(
                "plans with more than one extrusion are not supported yet".into(),
            ));
        }
        let (points, arcs, side_of) = counter_clockwise(profile, arcs)?;
        self.side_of = side_of;
        self.extrusion = self.next_number()?;
        self.depth = depth;
        let sketch = Profile { points: &points, arcs: &arcs, frame: Frame::default() };
        let body = Body::prism(&sketch, 0.0, depth, self.next_number()?);
        self.body = Some(body.map_err(|e| kernel("could not extrude the profile", e))?);
        Ok(())
    }

    /// A profile swept on its sketch plane: a new body, or joined to or cut
    /// from the one being built. Faces are named by the profile's own edges.
    fn sweep(&mut self, op: &GeomOp, number: u32) -> Res<()> {
        let GeomOp::Sweep { target, mode, sweep, profile, arcs, frame, .. } = op else {
            return Err(unsupported("not a sweep".into()));
        };
        let arcs: Vec<Arc> = arcs.iter().map(bridge_arc).collect::<Res<_>>()?;
        let frame = Frame { origin: frame.origin, x: frame.x, y: frame.y };
        let sketch = Profile { points: profile, arcs: &arcs, frame };
        let failed = |e| kernel("could not make the sweep", e);
        let turn = |axis: &SweepAxis| if *axis == SweepAxis::X { Axis::X } else { Axis::Y };
        match (mode, target) {
            (SweepMode::New, None) => {
                if self.body.is_some() {
                    return Err(unsupported(
                        "plans with more than one body are not supported yet".into(),
                    ));
                }
                let body = match sweep {
                    SweepKind::Prism { from, to } => Body::prism(&sketch, *from, *to, number),
                    SweepKind::Revolve { axis, degrees } => {
                        Body::revolve(&sketch, turn(axis), degrees.to_radians(), number)
                    }
                };
                self.body = Some(body.map_err(failed)?);
                Ok(())
            }
            (SweepMode::Join | SweepMode::Cut, Some(target)) => {
                let body = self.target(target, op)?;
                let join = *mode == SweepMode::Join;
                match sweep {
                    SweepKind::Prism { from, to } if join => {
                        body.join_prism(&sketch, *from, *to, number)
                    }
                    SweepKind::Prism { from, to } => body.cut_profile(&sketch, *from, *to, number),
                    SweepKind::Revolve { axis, degrees } if join => {
                        body.join_revolve(&sketch, turn(axis), degrees.to_radians(), number)
                    }
                    SweepKind::Revolve { axis, degrees } => {
                        body.cut_revolve(&sketch, turn(axis), degrees.to_radians(), number)
                    }
                }
                .map_err(failed)
            }
            _ => Err(unsupported(
                "a sweep makes a new body without a target, or joins to or cuts from one".into(),
            )),
        }
    }

    /// A loft or a sweep along a path: a new body, or joined to or cut from
    /// the one being built.
    fn sections(&mut self, op: &GeomOp, number: u32) -> Res<()> {
        let (target, mode) = match op {
            GeomOp::Loft { target, mode, .. } | GeomOp::Pipe { target, mode, .. } => {
                (target, *mode)
            }
            _ => return Err(unsupported("not a loft or a sweep along a path".into())),
        };
        let failed = |e| kernel("could not build the loft or the sweep along its path", e);
        let plane = |f: &Frame3| Frame { origin: f.origin, x: f.x, y: f.y };
        let mut arcs: Vec<Vec<Arc>> = Vec::new();
        let made = match op {
            GeomOp::Loft { sections, smooth, .. } => {
                for s in sections {
                    arcs.push(s.arcs.iter().map(bridge_arc).collect::<Res<_>>()?);
                }
                let profiles: Vec<Profile> = sections
                    .iter()
                    .zip(&arcs)
                    .map(|(s, a)| Profile { points: &s.profile, arcs: a, frame: plane(&s.frame) })
                    .collect();
                match (mode, target) {
                    (SweepMode::New, None) if self.body.is_none() => {
                        Some(Body::loft(&profiles, *smooth, number).map_err(failed)?)
                    }
                    (SweepMode::Join | SweepMode::Cut, Some(t)) => {
                        let cut = mode == SweepMode::Cut;
                        let body = self.target(t, op)?;
                        body.loft_into(&profiles, cut, *smooth, number).map_err(failed)?;
                        None
                    }
                    _ => {
                        return Err(unsupported(
                            "one body per plan; join or cut needs a target".into(),
                        ))
                    }
                }
            }
            GeomOp::Pipe { profile, arcs: own, frame, path, .. } => {
                let own: Vec<Arc> = own.iter().map(bridge_arc).collect::<Res<_>>()?;
                let sketch = Profile { points: profile, arcs: &own, frame: plane(frame) };
                match (mode, target) {
                    (SweepMode::New, None) if self.body.is_none() => {
                        Some(Body::pipe(&sketch, path, number).map_err(failed)?)
                    }
                    (SweepMode::Join | SweepMode::Cut, Some(t)) => {
                        let cut = mode == SweepMode::Cut;
                        self.target(t, op)?
                            .pipe_into(&sketch, path, cut, number)
                            .map_err(failed)?;
                        None
                    }
                    _ => {
                        return Err(unsupported(
                            "one body per plan; join or cut needs a target".into(),
                        ))
                    }
                }
            }
            _ => None,
        };
        if made.is_some() {
            self.body = made;
        }
        Ok(())
    }

    /// The kernel's names for the faces a document name covers: one per
    /// operation of the feature, since a pattern applies several.
    fn face_ids(&self, name: &FaceName) -> Res<Vec<FaceId>> {
        let role = match name.role.as_str() {
            "start_cap" => Role::StartCap,
            "end_cap" => Role::EndCap,
            "side" => Role::Side,
            "wall" => Role::Wall,
            "floor" => Role::Floor,
            "fillet" => Role::Fillet,
            "chamfer" => Role::Chamfer,
            "shell" => Role::Shell,
            other => return Err(unsupported(format!("{other:?} is not a face role"))),
        };
        let mut out = Vec::new();
        for (i, feature) in self.features.iter().enumerate() {
            if *feature != name.feature {
                continue;
            }
            let number =
                u32::try_from(i + 1).map_err(|_| unsupported("too many features".into()))?;
            // The extrusion's sides are numbered the kernel's way round.
            let index = match name.index {
                Some(edge) if role == Role::Side && number == self.extrusion => {
                    let at = self.side_of.iter().position(|e| *e == edge);
                    at.and_then(|k| u32::try_from(k).ok()).or(Some(edge))
                }
                other => other,
            };
            out.push(FaceId { feature: number, role, index, face: None });
        }
        if out.is_empty() {
            let feature = &name.feature;
            return Err(unsupported(format!(
                "{feature:?} is not a feature of the body built so far"
            )));
        }
        match name.nearest {
            Some(point) => Ok(vec![self.nearest_face(&out, point, name)?]),
            None => Ok(out),
        }
    }

    /// Of the faces `ids` cover, the one whose centre is nearest `point`.
    fn nearest_face(&self, ids: &[FaceId], point: [f64; 3], name: &FaceName) -> Res<FaceId> {
        let faces = match &self.body {
            Some(body) => body.faces().map_err(|e| kernel("could not list faces", e))?,
            None => vec![],
        };
        let covered = |f: &ringwright_occt_bridge::Face| {
            ids.iter().any(|id| {
                id.feature == f.feature
                    && id.role == f.role
                    && id.index.is_none_or(|i| i == f.index)
            })
        };
        let distance = |f: &ringwright_occt_bridge::Face| {
            (0..3).map(|k| (f.centroid[k] - point[k]).powi(2)).sum::<f64>().sqrt()
        };
        let mut best: Option<(usize, f64)> = None;
        let mut tied = false;
        for (i, f) in faces.iter().enumerate().filter(|(_, f)| covered(f)) {
            let d = distance(f);
            match best {
                Some((_, least)) if (d - least).abs() <= 1e-9 => tied = true,
                Some((_, least)) if d > least => {}
                _ => (best, tied) = (Some((i, d)), false),
            }
        }
        let refuse = |code, why: &str| {
            Failure::new(code, format!("{:?}/{}: {why}", name.feature, name.role))
                .with(json!({ "face": name }))
        };
        let Some((at, _)) = best else {
            return Err(refuse(FailureCode::MissingReference, "the body has no such face"));
        };
        if tied {
            let why = "two faces are equally near the point given";
            return Err(refuse(FailureCode::AmbiguousReference, why));
        }
        let face = u32::try_from(at).map_err(|_| unsupported("too many faces".into()))?;
        let f = &faces[at];
        Ok(FaceId { feature: f.feature, role: f.role, index: Some(f.index), face: Some(face) })
    }

    /// Fillets or chamfers the edges between each pair of named faces.
    fn blend(&mut self, op: &GeomOp, number: u32) -> Res<()> {
        let GeomOp::BlendEdges { target, kind, pairs, size, .. } = op else {
            return Err(unsupported("not a blend".into()));
        };
        // A document pair can cover several kernel pairs, when a pattern made
        // the faces: they form one group, which must have an edge between them.
        let (mut expanded, mut groups) = (Vec::new(), Vec::new());
        for (i, [a, b]) in pairs.iter().enumerate() {
            let i = u32::try_from(i).map_err(|_| unsupported("too many edge pairs".into()))?;
            for first in self.face_ids(a)? {
                for second in self.face_ids(b)? {
                    expanded.push((first, second));
                    groups.push(i);
                }
            }
        }
        let blend = if *kind == BlendKind::Fillet { Blend::Fillet } else { Blend::Chamfer };
        self.target(target, op)?
            .blend_edge_groups(&expanded, &groups, blend, *size, number)
            .map_err(|e| kernel("could not blend the edges", e))
    }

    fn shell(&mut self, op: &GeomOp, number: u32) -> Res<()> {
        let GeomOp::Shell { target, open, thickness, .. } = op else {
            return Err(unsupported("not a shell".into()));
        };
        let mut ids = Vec::new();
        for name in open {
            ids.extend(self.face_ids(name)?);
        }
        self.target(target, op)?
            .shell(&ids, *thickness, number)
            .map_err(|e| kernel("could not shell the body", e))
    }

    fn apply(&mut self, op: &'a GeomOp) -> Res<()> {
        let number = self.next_number()?;
        let depth = self.depth;
        let feature = match op {
            GeomOp::Extrude { feature, profile, depth, arcs } => {
                self.extrude(profile, arcs, *depth)?;
                feature
            }
            GeomOp::ThroughHoles { feature, target, centers, diameter } => {
                // The tools overshoot both caps so the cut has no coincident faces.
                self.target(target, op)?
                    .cut_cylinders(centers, *diameter, -depth, 2.0 * depth, number)
                    .map_err(|e| kernel("could not cut the holes", e))?;
                feature
            }
            GeomOp::BoxCut { feature, target, boxes } => {
                self.target(target, op)?
                    .cut_boxes(boxes, number)
                    .map_err(|e| kernel("could not make the box cut", e))?;
                feature
            }
            GeomOp::ProfileCut { feature, target, profile, z0, z1, arcs } => {
                // A cut's faces are named by the edges of the profile as sketched.
                let arcs: Vec<Arc> = arcs.iter().map(bridge_arc).collect::<Res<_>>()?;
                let sketch = Profile { points: profile, arcs: &arcs, frame: Frame::default() };
                self.target(target, op)?
                    .cut_profile(&sketch, *z0, *z1, number)
                    .map_err(|e| kernel("could not make the profile cut", e))?;
                feature
            }
            GeomOp::Sweep { feature, .. } => {
                self.sweep(op, number)?;
                feature
            }
            GeomOp::Loft { feature, .. } | GeomOp::Pipe { feature, .. } => {
                self.sections(op, number)?;
                feature
            }
            GeomOp::BlendEdges { feature, .. } => {
                self.blend(op, number)?;
                feature
            }
            GeomOp::Shell { feature, .. } => {
                self.shell(op, number)?;
                feature
            }
            GeomOp::ImportStep { feature, step } => {
                if self.body.is_some() {
                    return Err(unsupported(
                        "an import must be the first operation of a plan".into(),
                    ));
                }
                let body = Body::import_step(step, number);
                self.body = Some(body.map_err(|e| kernel("could not import the STEP file", e))?);
                feature
            }
            GeomOp::FilletCorners { feature, target, corners, radius } => {
                self.target(target, op)?
                    .fillet_vertical(corners, *radius, number)
                    .map_err(|e| kernel("could not fillet the corners", e))?;
                feature
            }
        };
        self.features.push(feature);
        Ok(())
    }

    /// A kernel face, named in the document's terms.
    fn face_info(&self, f: &ringwright_occt_bridge::Face) -> FaceInfo {
        let (role, index) = match f.role {
            Role::Unknown => ("unknown", f.index),
            Role::StartCap => ("start_cap", 0),
            Role::EndCap => ("end_cap", 0),
            Role::Side if f.feature == self.extrusion => {
                ("side", self.side_of.get(f.index as usize).copied().unwrap_or(f.index))
            }
            Role::Side => ("side", f.index),
            Role::Wall => ("wall", f.index),
            Role::Floor => ("floor", f.index),
            Role::Fillet => ("fillet", f.index),
            Role::Imported => ("imported", f.index),
            Role::Chamfer => ("chamfer", f.index),
            Role::Shell => ("shell", f.index),
        };
        let (surface, normal, cylinder) = match f.surface {
            Surface::Plane { outward_normal } => ("plane", Some(outward_normal), None),
            Surface::Cylinder { axis, axis_point, radius } => {
                ("cylinder", None, Some((axis, axis_point, radius)))
            }
            Surface::Cone => ("cone", None, None),
            Surface::Sphere => ("sphere", None, None),
            Surface::Torus => ("torus", None, None),
            Surface::Spline => ("spline", None, None),
            Surface::Swept => ("swept", None, None),
            Surface::Other => ("other", None, None),
        };
        let feature = f.feature.checked_sub(1).and_then(|i| self.features.get(i as usize));
        FaceInfo {
            feature: feature.map(|s| s.to_string()).unwrap_or_default(),
            role: role.into(),
            index,
            surface: surface.into(),
            area: f.area,
            centroid: f.centroid,
            normal,
            axis_point: cylinder.map(|c| c.1),
            axis_dir: cylinder.map(|c| c.0),
            radius: cylinder.map(|c| c.2),
        }
    }
}

pub fn run(backend: BackendInfo, req: &GeomRequest) -> Res<GeomResponse> {
    let mut build = Build::default();
    for op in &req.plan.ops {
        build.apply(op)?;
    }
    let mut body = build.body.take().ok_or_else(|| unsupported("plan makes no body".into()))?;

    let summary = body.summary().map_err(|e| kernel("could not measure the body", e))?;
    let mut diagnostics = Vec::new();
    if summary.solids != 1 {
        diagnostics.push(format!("the result has {} solids", summary.solids));
    }
    let faces: Vec<FaceInfo> = body
        .faces()
        .map_err(|e| kernel("could not list faces", e))?
        .iter()
        .map(|f| build.face_info(f))
        .collect();
    assert_eq!(faces.len(), summary.faces, "the kernel described every face it counted");
    let untraced = faces.iter().filter(|f| f.role == "unknown" || f.feature.is_empty()).count();
    if untraced > 0 {
        diagnostics.push(format!(
            "{untraced} face(s) could not be traced to a feature through the kernel history"
        ));
    }

    let edges = body
        .edges(req.chord_tolerance)
        .map_err(|e| kernel("could not sample edges", e))?
        .into_iter()
        .map(|points| EdgeSample { points })
        .collect();
    let (positions, triangles) =
        body.mesh(req.chord_tolerance).map_err(|e| kernel("tessellation failed", e))?;
    let face_triangles = body.mesh_faces().map_err(|e| kernel("tessellation failed", e))?;
    let step = match req.want_step {
        true => {
            let text = body
                .step()
                .map_err(|e| Failure::internal(format!("OCCT STEP writer failed: {e}")))?;
            Some(pin_timestamp(&text, &req.timestamp))
        }
        false => None,
    };

    Ok(GeomResponse {
        backend,
        solids: summary.solids,
        kernel_valid: summary.valid,
        faces: summary.faces,
        face_provenance: Some(faces),
        face_triangles: Some(face_triangles),
        kernel_volume: Some(summary.volume),
        kernel: Some(KernelMeasures {
            volume: summary.volume,
            area: summary.area,
            centroid: summary.centroid,
            bbox_min: summary.bbox_min,
            bbox_max: summary.bbox_max,
            shells: summary.shells,
            edges: summary.edges,
            vertices: summary.vertices,
        }),
        edges,
        mesh: Mesh { positions, triangles },
        step,
        diagnostics,
        resources: None,
        views: project_views(&body, req)?,
    })
}

/// Each requested view, projected with exact hidden-line removal.
fn project_views(body: &Body, req: &GeomRequest) -> Res<Vec<ProjectedView>> {
    let kind = |k| match k {
        ringwright_occt_bridge::LineKind::Sharp => LineKind::Sharp,
        ringwright_occt_bridge::LineKind::Smooth => LineKind::Smooth,
        ringwright_occt_bridge::LineKind::Outline => LineKind::Outline,
    };
    req.views
        .iter()
        .map(|v| {
            let lines = body
                .project(v.toward, v.x, req.chord_tolerance)
                .map_err(|e| kernel(&format!("could not project view {:?}", v.name), e))?;
            let lines = lines
                .into_iter()
                .map(|l| ViewLine { kind: kind(l.kind), hidden: l.hidden, points: l.points })
                .collect();
            Ok(ProjectedView { name: v.name.clone(), lines })
        })
        .collect()
}

/// OCCT stamps the header with the wall clock. Replace the second argument of
/// FILE_NAME so that exporting one revision twice gives identical bytes.
fn pin_timestamp(step: &str, timestamp: &str) -> String {
    let Some(start) = step.find("FILE_NAME(") else { return step.to_string() };
    let quotes: Vec<usize> =
        step.match_indices('\'').map(|(i, _)| i).filter(|i| *i > start).take(4).collect();
    let [_, _, open, close] = quotes.as_slice() else { return step.to_string() };
    match (step.get(..open + 1), step.get(*close..)) {
        (Some(head), Some(tail)) => format!("{head}{timestamp}{tail}"),
        _ => step.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_timestamp_replaces_only_the_time_stamp() {
        let step =
            "HEADER;\nFILE_NAME('a.step','2026-01-01T10:00:00',('x'),(''),'p','o','');\nENDSEC;";
        let pinned = pin_timestamp(step, "T");
        assert_eq!(pinned, "HEADER;\nFILE_NAME('a.step','T',('x'),(''),'p','o','');\nENDSEC;");
        assert_eq!(pin_timestamp("no header", "T"), "no header");
    }
}
