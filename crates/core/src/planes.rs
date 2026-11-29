//! Sketch planes on the faces of a body.
//!
//! A sketch may be placed on a flat face that an extrude or a boss made: one
//! of its caps, or a side swept from a straight edge. Where that face is
//! follows from the feature's own definition, so the plane is known when the
//! document is evaluated, before any kernel builds anything.

use crate::doc::{Reference, Select};
use crate::eval::{Evaluation, Swept};
use crate::geom_api::Frame3;
use crate::schema::{Failure, FailureCode, Res};
use serde_json::json;

fn unit(v: [f64; 3]) -> Option<[f64; 3]> {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (length > 0.0).then(|| [v[0] / length, v[1] / length, v[2] / length])
}

/// The plane of a side face: on edge `i` of the swept profile, with its
/// normal pointing out of the solid.
fn side_plane(swept: &Swept, i: usize) -> Option<Frame3> {
    if swept.arcs.iter().any(|a| a.edge == i) {
        return None;
    }
    let (a, b) = (swept.points.get(i)?, swept.points.get((i + 1) % swept.points.len())?);
    // The plane's normal is x cross y, with y up the sweep. Running x along a
    // counter-clockwise outline points that outwards; a clockwise one is run backwards.
    let outward = crate::profile::area(&swept.points, &swept.arcs) >= 0.0;
    let (start, end) = if outward { (a, b) } else { (b, a) };
    let origin = swept.frame.at(start[0], start[1], swept.from);
    let tip = swept.frame.at(end[0], end[1], swept.from);
    let x = unit([tip[0] - origin[0], tip[1] - origin[1], tip[2] - origin[2]])?;
    Some(Frame3 { origin, x, y: swept.frame.z() })
}

/// The sketch plane on the face a reference names.
pub fn on_face(ev: &Evaluation, face: &Reference, sketch: &str) -> Res<Frame3> {
    let refuse = |why: &str| {
        let message = format!("sketch {sketch}: {why}");
        Failure::new(FailureCode::UnsupportedOperation, message).with(json!({
            "sketch": sketch, "producer": face.feature, "role": face.role,
            "supported": "the floor of a pocket; the start_cap, end_cap or a straight side \
                          (by index) of an extrude or a boss",
        }))
    };
    if let (Some(floor), "floor") = (ev.floors.get(&face.feature), face.role.as_str()) {
        return Ok(*floor);
    }
    let swept = ev
        .solids
        .get(&face.feature)
        .ok_or_else(|| refuse("only the flat faces of an extrude or a boss can be sketched on"))?;
    let f = &swept.frame;
    match (face.role.as_str(), &face.select) {
        ("end_cap", _) => Ok(Frame3 { origin: f.at(0.0, 0.0, swept.to), ..*f }),
        // Seen from outside, the start cap is the same plane turned over.
        ("start_cap", _) => {
            let down = [-f.y[0], -f.y[1], -f.y[2]];
            Ok(Frame3 { origin: f.at(0.0, 0.0, swept.from), x: f.x, y: down })
        }
        ("side", Select::Index(i)) => side_plane(swept, *i)
            .ok_or_else(|| refuse("that side is not a flat face of the feature")),
        ("side", _) => {
            Err(refuse("a side must be chosen by {\"index\": i}, the profile edge it stands on"))
        }
        _ => Err(refuse("that role is not a flat face that can be sketched on")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Expect;

    fn evaluation() -> Evaluation {
        let mut ev = Evaluation::default();
        ev.solids.insert(
            "block".into(),
            Swept {
                frame: Frame3::default(),
                points: vec![[-50.0, -30.0], [50.0, -30.0], [50.0, 30.0], [-50.0, 30.0]],
                arcs: vec![],
                from: 0.0,
                to: 8.0,
            },
        );
        ev
    }

    fn face(role: &str, select: Select) -> Reference {
        Reference { feature: "block".into(), role: role.into(), select, expect: Expect::Exactly(1) }
    }

    #[test]
    fn caps_and_sides_have_outward_planes() {
        let ev = evaluation();
        let top = on_face(&ev, &face("end_cap", Select::All), "s").unwrap();
        assert_eq!((top.origin, top.z()), ([0.0, 0.0, 8.0], [0.0, 0.0, 1.0]));
        let bottom = on_face(&ev, &face("start_cap", Select::All), "s").unwrap();
        assert_eq!((bottom.origin, bottom.z()), ([0.0, 0.0, 0.0], [0.0, 0.0, -1.0]));
        // Edge 0 runs along +X at y = -30: its face looks towards -Y.
        let front = on_face(&ev, &face("side", Select::Index(0)), "s").unwrap();
        assert_eq!(
            (front.origin, front.x, front.y),
            ([-50.0, -30.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0])
        );
        assert_eq!(front.z(), [0.0, -1.0, 0.0]);
        // Edge 1 runs along +Y at x = 50: its face looks towards +X.
        assert_eq!(
            on_face(&ev, &face("side", Select::Index(1)), "s").unwrap().z(),
            [1.0, 0.0, 0.0]
        );
    }

    #[test]
    fn what_cannot_be_sketched_on_is_refused() {
        let ev = evaluation();
        let code = |r: Reference| on_face(&ev, &r, "s").unwrap_err().code;
        assert_eq!(code(face("side", Select::All)), FailureCode::UnsupportedOperation);
        assert_eq!(code(face("side", Select::Index(9))), FailureCode::UnsupportedOperation);
        assert_eq!(code(face("wall", Select::All)), FailureCode::UnsupportedOperation);
        let mut elsewhere = face("end_cap", Select::All);
        elsewhere.feature = "holes".into();
        assert_eq!(code(elsewhere), FailureCode::UnsupportedOperation);
    }
}
