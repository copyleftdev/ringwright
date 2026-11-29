//! Cross-check of the kernel's face history against geometry.
//!
//! A worker that reports face provenance is believed only as far as the
//! faces agree with it: a face said to be the end cap of an extrusion must be
//! a plane at the extrusion's depth facing +Z, a face said to be the wall of
//! hole 2 must be a cylinder of that diameter on that axis. A kernel, or a
//! bridge, that attaches a label to the wrong face is caught here instead of
//! silently moving every reference that uses the label.

use crate::geom_api::BlendKind;
use crate::geom_api::{
    BuildPlan, FaceInfo, Frame3, GeomOp, ProfileArc, SweepAxis, SweepKind, SweepMode,
};
use crate::schema::{Failure, FailureCode, Res};
use serde_json::json;

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

/// Distance in XY from `p` to the infinite line through `a` and `b`.
fn line_distance(p: &[f64; 3], a: &[f64; 2], b: &[f64; 2]) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let len = d[0].hypot(d[1]);
    if len == 0.0 {
        return (p[0] - a[0]).hypot(p[1] - a[1]);
    }
    ((p[0] - a[0]) * d[1] - (p[1] - a[1]) * d[0]).abs() / len
}

/// A planar face whose outward normal is `sign` times +Z, at height `z`.
fn horizontal(f: &FaceInfo, sign: f64, z: f64, tol: f64) -> bool {
    f.surface == "plane"
        && f.normal.is_some_and(|n| close(n[2], sign, 1e-9))
        && close(f.centroid[2], z, tol)
}

/// A planar face standing on the line through `a` and `b`.
fn vertical_on(f: &FaceInfo, a: &[f64; 2], b: &[f64; 2], tol: f64) -> bool {
    f.surface == "plane"
        && f.normal.is_some_and(|n| n[2].abs() <= 1e-9)
        && line_distance(&f.centroid, a, b) <= tol
}

/// A cylindrical face of radius `r` about the vertical axis through `c`.
fn cylinder_about(f: &FaceInfo, c: &[f64; 2], r: f64, tol: f64) -> bool {
    let on_axis = f.axis_point.is_some_and(|p| (p[0] - c[0]).hypot(p[1] - c[1]) <= tol);
    let upright = f.axis_dir.is_some_and(|d| d[2].abs() >= 1.0 - 1e-9);
    f.surface == "cylinder" && on_axis && upright && f.radius.is_some_and(|x| close(x, r, tol))
}

/// Edge `i` of a closed polyline.
fn edge(points: &[[f64; 2]], i: u32) -> Option<(&[f64; 2], &[f64; 2])> {
    let i = i as usize;
    Some((points.get(i)?, points.get((i + 1) % points.len())?))
}

/// A face swept from edge `f.index` of a profile: a plane standing on a
/// straight edge, a cylinder about the centre of an arc.
fn swept(profile: &[[f64; 2]], arcs: &[ProfileArc], f: &FaceInfo, tol: f64) -> bool {
    let Some((a, b)) = edge(profile, f.index) else { return false };
    match arcs.iter().find(|arc| arc.edge == f.index as usize) {
        Some(arc) => {
            let radius = (a[0] - arc.center[0]).hypot(a[1] - arc.center[1]);
            cylinder_about(f, &arc.center, radius, tol)
        }
        None => vertical_on(f, a, b, tol),
    }
}

/// The face as seen from a sketch plane: positions and directions in the
/// plane's own coordinates, where the checks above apply unchanged.
fn local(f: &FaceInfo, frame: &Frame3) -> FaceInfo {
    let mut seen = f.clone();
    seen.centroid = frame.local_point(f.centroid);
    seen.normal = f.normal.map(|n| frame.local_direction(n));
    seen.axis_point = f.axis_point.map(|p| frame.local_point(p));
    seen.axis_dir = f.axis_dir.map(|d| frame.local_direction(d));
    seen
}

/// A face turned from edge `f.index` of a profile about an axis of its
/// plane. `f` is in the plane's coordinates. A straight edge along the axis
/// turns a cylinder, one square to it a flat ring, any other a cone; an arc
/// turns a torus or a sphere. The face lies within the edge's span along the axis.
fn turned(
    profile: &[[f64; 2]],
    arcs: &[ProfileArc],
    axis: SweepAxis,
    f: &FaceInfo,
    tol: f64,
) -> bool {
    let Some((a, b)) = edge(profile, f.index) else { return false };
    let (along, across) = if axis == SweepAxis::X { (0, 1) } else { (1, 0) };
    if arcs.iter().any(|arc| arc.edge == f.index as usize) {
        return matches!(f.surface.as_str(), "torus" | "sphere");
    }
    let (low, high) = (a[along].min(b[along]), a[along].max(b[along]));
    if f.centroid[along] < low - tol || f.centroid[along] > high + tol {
        return false;
    }
    let about_axis = |d: [f64; 3]| d[along].abs() >= 1.0 - 1e-9;
    if close(a[along], b[along], tol) {
        f.surface == "plane" && f.normal.is_some_and(about_axis)
    } else if close(a[across], b[across], tol) {
        f.surface == "cylinder"
            && f.axis_dir.is_some_and(about_axis)
            && f.radius.is_some_and(|r| close(r, a[across].abs(), tol))
    } else {
        f.surface == "cone"
    }
}

/// A flat face lying in a sketch plane.
fn on_plane(f: &FaceInfo, frame: &Frame3, tol: f64) -> bool {
    let seen = local(f, frame);
    seen.surface == "plane"
        && seen.normal.is_some_and(|n| n[2].abs() >= 1.0 - 1e-9)
        && seen.centroid[2].abs() <= tol
}

/// Whether `f` can be the face a sweep's label says it is.
fn consistent_sweep(op: &GeomOp, f: &FaceInfo, tol: f64) -> Option<bool> {
    let GeomOp::Sweep { mode, sweep, profile, arcs, frame, .. } = op else { return None };
    let f = &local(f, frame);
    let cut = *mode == SweepMode::Cut;
    Some(match (sweep, f.role.as_str()) {
        (SweepKind::Prism { .. }, "side") if !cut => swept(profile, arcs, f, tol),
        (SweepKind::Prism { .. }, "wall") if cut => swept(profile, arcs, f, tol),
        (SweepKind::Prism { from, .. }, "start_cap") if !cut => horizontal(f, -1.0, *from, tol),
        (SweepKind::Prism { to, .. }, "end_cap") if !cut => horizontal(f, 1.0, *to, tol),
        (SweepKind::Prism { from, to }, "floor") if cut => {
            f.surface == "plane"
                && (close(f.centroid[2], *from, tol) || close(f.centroid[2], *to, tol))
        }
        (SweepKind::Revolve { axis, .. }, "side") if !cut => turned(profile, arcs, *axis, f, tol),
        (SweepKind::Revolve { axis, .. }, "wall") if cut => turned(profile, arcs, *axis, f, tol),
        // The ends of a part turn are flat and contain the axis.
        (SweepKind::Revolve { axis, .. }, "start_cap" | "end_cap" | "floor") => {
            let along = usize::from(*axis == SweepAxis::Y);
            f.surface == "plane" && f.normal.is_some_and(|n| n[along].abs() <= 1e-9)
        }
        _ => return None,
    })
}

/// Whether `f` can be the face its label says it is. `None` means the label
/// names a role the operation does not produce.
fn consistent(op: &GeomOp, f: &FaceInfo, tol: f64) -> Option<bool> {
    Some(match (op, f.role.as_str()) {
        (GeomOp::Extrude { .. }, "start_cap") => horizontal(f, -1.0, 0.0, tol),
        (GeomOp::Extrude { depth, .. }, "end_cap") => horizontal(f, 1.0, *depth, tol),
        (GeomOp::Extrude { profile, arcs, .. }, "side") => swept(profile, arcs, f, tol),
        (GeomOp::ThroughHoles { centers, diameter, .. }, "wall") => {
            centers.get(f.index as usize).is_some_and(|c| cylinder_about(f, c, diameter / 2.0, tol))
        }
        (GeomOp::BoxCut { boxes, .. }, "floor") => boxes.get(f.index as usize).is_some_and(|b| {
            f.surface == "plane"
                && (close(f.centroid[2], b[2], tol) || close(f.centroid[2], b[5], tol))
        }),
        (GeomOp::BoxCut { boxes, .. }, "wall") => boxes.get(f.index as usize).is_some_and(|b| {
            let corners = [[b[0], b[1]], [b[3], b[1]], [b[3], b[4]], [b[0], b[4]]];
            (0..4).any(|i| edge(&corners, i).is_some_and(|(p, q)| vertical_on(f, p, q, tol)))
        }),
        (GeomOp::ProfileCut { z0, z1, .. }, "floor") => {
            f.surface == "plane"
                && (close(f.centroid[2], *z0, tol) || close(f.centroid[2], *z1, tol))
        }
        (GeomOp::ProfileCut { profile, arcs, .. }, "wall") => swept(profile, arcs, f, tol),
        (GeomOp::FilletCorners { corners, radius, .. }, "fillet") => {
            // The blend's axis is inset from its corner by one radius along each side.
            let on_blend_axis = |c: &[f64; 2]| {
                f.axis_point.is_some_and(|p| {
                    close((p[0] - c[0]).abs(), *radius, tol)
                        && close((p[1] - c[1]).abs(), *radius, tol)
                })
            };
            let upright = f.axis_dir.is_some_and(|d| d[2].abs() >= 1.0 - 1e-9);
            let round = f.surface == "cylinder" && f.radius.is_some_and(|r| close(r, *radius, tol));
            round && upright && corners.get(f.index as usize).is_some_and(on_blend_axis)
        }
        // An imported face has no history to contradict.
        (GeomOp::ImportStep { .. }, "imported") => true,
        (GeomOp::Sweep { .. }, _) => return consistent_sweep(op, f, tol),
        // Between two flat faces a fillet is a cylinder of its radius; elsewhere
        // it is some other curved face, never a flat one.
        (GeomOp::BlendEdges { kind: BlendKind::Fillet, size, .. }, "fillet") => match f.radius {
            Some(r) if f.surface == "cylinder" => close(r, *size, tol),
            _ => f.surface != "plane",
        },
        (GeomOp::BlendEdges { kind: BlendKind::Chamfer, .. }, "chamfer") => true,
        (GeomOp::Shell { .. }, "shell") => true,
        // The ends of a loft lie on its first and last sketch planes, and a
        // sweep along a path starts on its profile's.
        (GeomOp::Loft { sections, .. }, "start_cap") => {
            sections.first().is_some_and(|s| on_plane(f, &s.frame, tol))
        }
        (GeomOp::Loft { sections, .. }, "end_cap") => {
            sections.last().is_some_and(|s| on_plane(f, &s.frame, tol))
        }
        (GeomOp::Pipe { frame, .. }, "start_cap") => on_plane(f, frame, tol),
        (GeomOp::Loft { .. } | GeomOp::Pipe { .. }, "side" | "wall" | "floor" | "end_cap") => true,
        _ => return None,
    })
}

/// Checks every traced face against the operation it is attributed to.
pub fn verify(plan: &BuildPlan, faces: &[FaceInfo], tol: f64) -> Res<()> {
    assert!(tol > 0.0);
    for (i, f) in faces.iter().enumerate().filter(|(_, f)| !f.feature.is_empty()) {
        let contradiction = |why: &str| {
            Failure::new(
                FailureCode::InvalidGeometry,
                format!(
                    "the kernel's face history contradicts the geometry: \
                     face {i}, labelled {}/{}, {why}",
                    f.feature, f.role
                ),
            )
            .with(json!({ "face_index": i, "face": f }))
        };
        // A pattern applies one feature several times: the face may be any copy's.
        let mut verdicts = plan
            .ops
            .iter()
            .filter(|op| op.feature() == f.feature)
            .map(|op| consistent(op, f, tol))
            .peekable();
        if verdicts.peek().is_none() {
            return Err(contradiction("names a feature that is not in the plan"));
        }
        let (mut placed, mut produced) = (false, false);
        for verdict in verdicts {
            produced |= verdict.is_some();
            placed |= verdict == Some(true);
        }
        if !produced {
            return Err(contradiction("has a role that feature does not produce"));
        }
        if !placed {
            return Err(contradiction("is not where or what that feature produces"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> BuildPlan {
        BuildPlan {
            ops: vec![
                GeomOp::Extrude {
                    feature: "e".into(),
                    profile: vec![[-50.0, -30.0], [50.0, -30.0], [50.0, 30.0], [-50.0, 30.0]],
                    depth: 8.0,
                    arcs: vec![],
                },
                GeomOp::ThroughHoles {
                    feature: "h".into(),
                    target: "e".into(),
                    centers: vec![[40.0, 20.0]],
                    diameter: 6.0,
                },
            ],
        }
    }

    fn plane(role: &str, index: u32, centroid: [f64; 3], normal: [f64; 3]) -> FaceInfo {
        FaceInfo {
            feature: "e".into(),
            role: role.into(),
            index,
            surface: "plane".into(),
            area: 1.0,
            centroid,
            normal: Some(normal),
            axis_point: None,
            axis_dir: None,
            radius: None,
        }
    }

    fn wall(center: [f64; 2], radius: f64) -> FaceInfo {
        FaceInfo {
            feature: "h".into(),
            role: "wall".into(),
            index: 0,
            surface: "cylinder".into(),
            area: 1.0,
            centroid: [center[0], center[1], 4.0],
            normal: None,
            axis_point: Some([center[0], center[1], 0.0]),
            axis_dir: Some([0.0, 0.0, 1.0]),
            radius: Some(radius),
        }
    }

    #[test]
    fn faces_that_match_their_labels_pass() {
        let faces = vec![
            plane("start_cap", 0, [0.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
            plane("end_cap", 0, [3.0, 1.0, 8.0], [0.0, 0.0, 1.0]),
            plane("side", 0, [0.0, -30.0, 4.0], [0.0, -1.0, 0.0]),
            plane("side", 1, [50.0, 5.0, 4.0], [1.0, 0.0, 0.0]),
            wall([40.0, 20.0], 3.0),
        ];
        verify(&plan(), &faces, 1e-6).unwrap();
    }

    #[test]
    fn swapped_or_misplaced_labels_are_caught() {
        let code = |faces: Vec<FaceInfo>| verify(&plan(), &faces, 1e-6).unwrap_err().code;
        // The two caps carry each other's label.
        assert_eq!(
            code(vec![plane("end_cap", 0, [0.0, 0.0, 0.0], [0.0, 0.0, -1.0])]),
            FailureCode::InvalidGeometry
        );
        // Side 1's face labelled as side 0.
        assert_eq!(
            code(vec![plane("side", 0, [50.0, 5.0, 4.0], [1.0, 0.0, 0.0])]),
            FailureCode::InvalidGeometry
        );
        // A wall on another axis, and one of another diameter.
        assert_eq!(code(vec![wall([-40.0, 20.0], 3.0)]), FailureCode::InvalidGeometry);
        assert_eq!(code(vec![wall([40.0, 20.0], 2.5)]), FailureCode::InvalidGeometry);
        // A role the feature cannot produce, and a feature that is not in the plan.
        assert_eq!(
            code(vec![plane("floor", 0, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0])]),
            FailureCode::InvalidGeometry
        );
        let mut stray = plane("side", 0, [0.0, -30.0, 4.0], [0.0, -1.0, 0.0]);
        stray.feature = "ghost".into();
        assert_eq!(code(vec![stray]), FailureCode::InvalidGeometry);
    }
}
