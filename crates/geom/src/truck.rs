//! Truck backend (pure Rust B-rep kernel).

use crate::{prism, Prism};
use ringwright_core::geom_api::{BackendInfo, EdgeSample, GeomRequest, GeomResponse, Mesh};
use ringwright_core::schema::{Failure, FailureCode, Res};
use std::collections::HashSet;
use truck_meshalgo::prelude::*;
use truck_modeling::*;
use truck_stepio::out::{CompleteStepDisplay, StepHeaderDescriptor, StepModel};

pub const VERSION: &str = "truck-modeling 0.6.0, truck-meshalgo 0.4.0, truck-stepio 0.3.0";

const EDGE_SAMPLES: usize = 32;

fn invalid(m: String) -> Failure {
    Failure::new(FailureCode::InvalidGeometry, m)
}

/// Holes are swept as inner loops of one face, which is only a valid solid
/// when every hole lies strictly inside the outline and apart from the
/// others. Anything else needs a boolean, which this backend does not have.
fn check_holes_are_disjoint(p: &Prism, tol: f64) -> Res<()> {
    let refuse = |why: String| {
        Failure::new(
            FailureCode::UnsupportedOperation,
            format!("truck backend: {why}; that needs a boolean cut"),
        )
    };
    let edges: Vec<(&[f64; 2], &[f64; 2])> =
        p.profile.iter().zip(p.profile.iter().cycle().skip(1)).collect();
    for (i, (c, d)) in p.holes.iter().enumerate() {
        let r = d / 2.0;
        // Even-odd rule: a ray towards +x crosses the outline an odd number of times.
        let crossings = edges
            .iter()
            .filter(|(a, b)| {
                (a[1] > c[1]) != (b[1] > c[1])
                    && c[0] < (b[0] - a[0]) * (c[1] - a[1]) / (b[1] - a[1]) + a[0]
            })
            .count();
        let to_outline = edges
            .iter()
            .map(|(a, b)| point_segment_distance(c, a, b))
            .fold(f64::INFINITY, f64::min);
        if crossings % 2 == 0 || to_outline <= r + tol {
            return Err(refuse(format!("hole {i} touches or crosses the outline")));
        }
        for (j, (c2, d2)) in p.holes.iter().enumerate().skip(i + 1) {
            if (c[0] - c2[0]).hypot(c[1] - c2[1]) <= r + d2 / 2.0 + tol {
                return Err(refuse(format!("holes {i} and {j} touch or overlap")));
            }
        }
    }
    Ok(())
}

fn point_segment_distance(p: &[f64; 2], a: &[f64; 2], b: &[f64; 2]) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let len2 = d[0] * d[0] + d[1] * d[1];
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / len2).clamp(0.0, 1.0)
    };
    (p[0] - a[0] - t * d[0]).hypot(p[1] - a[1] - t * d[1])
}

/// The prism as one sweep of a planar face whose inner wires are the holes.
fn sweep(p: &Prism, tol: f64) -> Res<Solid> {
    check_holes_are_disjoint(p, tol)?;
    let vs: Vec<Vertex> =
        p.profile.iter().map(|q| builder::vertex(Point3::new(q[0], q[1], 0.0))).collect();
    let outer: Wire = vs
        .iter()
        .zip(vs.iter().cycle().skip(1))
        .map(|(a, b)| builder::line(a, b))
        .collect::<Vec<_>>()
        .into();
    let mut wires = vec![outer];
    for (c, d) in &p.holes {
        let center = Point3::new(c[0], c[1], 0.0);
        let start = builder::vertex(Point3::new(c[0] + d / 2.0, c[1], 0.0));
        // Any angle of a full turn or more closes the circle.
        let circle: Wire = builder::rsweep(&start, center, Vector3::unit_z(), Rad(7.0));
        wires.push(circle.inverse());
    }
    let face = builder::try_attach_plane(&wires)
        .map_err(|e| invalid(format!("truck could not build the profile face: {e}")))?;
    Ok(builder::tsweep(&face, Vector3::new(0.0, 0.0, p.depth)))
}

/// Each distinct edge of the solid, sampled uniformly in its parameter.
fn sample_edges(shells: &[Shell]) -> Vec<EdgeSample> {
    let mut seen = HashSet::new();
    let mut edges = Vec::new();
    for edge in shells.iter().flat_map(|s| s.edge_iter()) {
        if !seen.insert(edge.id()) {
            continue;
        }
        let curve = edge.oriented_curve();
        let (t0, t1) = curve.range_tuple();
        let points = (0..=EDGE_SAMPLES)
            .map(|i| {
                let q = curve.subs(t0 + (t1 - t0) * i as f64 / EDGE_SAMPLES as f64);
                [q.x, q.y, q.z]
            })
            .collect();
        edges.push(EdgeSample { points });
    }
    edges
}

fn tessellate(solid: &Solid, chord_tolerance: f64) -> Res<Mesh> {
    let poly = solid.triangulation(chord_tolerance).to_polygon();
    let index =
        |i: usize| u32::try_from(i).map_err(|_| invalid("truck mesh has too many vertices".into()));
    let triangles = poly
        .faces()
        .triangle_iter()
        .map(|t| Ok([index(t[0].pos)?, index(t[1].pos)?, index(t[2].pos)?]))
        .collect::<Res<_>>()?;
    Ok(Mesh { positions: poly.positions().iter().map(|q| [q.x, q.y, q.z]).collect(), triangles })
}

fn step_text(solid: &Solid, timestamp: &str) -> String {
    let header = StepHeaderDescriptor {
        file_name: String::new(),
        time_stamp: timestamp.to_string(),
        authors: vec![],
        organization: vec![],
        organization_system: "ringwright".into(),
        authorization: String::new(),
    };
    CompleteStepDisplay::new(StepModel::from(&solid.compress()), header).to_string()
}

pub fn run(backend: BackendInfo, req: &GeomRequest) -> Res<GeomResponse> {
    if !req.views.is_empty() {
        return Err(Failure::new(
            FailureCode::UnsupportedOperation,
            "the truck backend has no hidden-line projection: use --backend occt for a drawing",
        ));
    }
    let solid = sweep(&prism(&req.plan)?, req.tolerance.linear)?;
    let shells = solid.boundaries();
    let kernel_valid = shells.len() == 1
        && shells.iter().all(|s| {
            s.shell_condition() == ShellCondition::Closed && s.singular_vertices().is_empty()
        });
    Ok(GeomResponse {
        backend,
        solids: 1,
        kernel_valid,
        faces: shells.iter().map(|s| s.len()).sum(),
        face_provenance: None,
        face_triangles: None,
        kernel_volume: None,
        kernel: None,
        edges: sample_edges(shells),
        mesh: tessellate(&solid, req.chord_tolerance)?,
        step: req.want_step.then(|| step_text(&solid, &req.timestamp)),
        diagnostics: vec![],
        resources: None,
        views: Vec::new(),
    })
}
