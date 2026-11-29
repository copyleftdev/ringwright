//! Probe of a foreign STEP file: what the parser sees in it, what the kernel
//! makes of it, and whether the result survives a round trip.
//!
//! A probe never fails because the file is bad. A file the parser, the kernel
//! or the second reader cannot handle is a finding, recorded in the report.
//! This is the unit a corpus run is made of.

use crate::digest::sha256_hex;
use crate::doc::Tolerance;
use crate::geom_api::{BuildPlan, GeomOp, GeomRequest, GeomResponse, GeometryWorker};
use crate::limits;
use crate::measure;
use crate::schema::Res;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Instant;

/// Chord deviation of the probe's tessellation, in millimetres.
pub const PROBE_CHORD_TOLERANCE: f64 = 0.1;
/// Vertices closer than this are one vertex when the probe's mesh is checked.
const PROBE_WELD: f64 = 1e-6;
/// Relative change in volume or area a round trip may cause.
pub const ROUND_TRIP_RELATIVE_TOLERANCE: f64 = 1e-6;

fn import(worker: &dyn GeometryWorker, step: &str) -> Res<(GeomResponse, f64)> {
    let request = GeomRequest {
        plan: BuildPlan {
            ops: vec![GeomOp::ImportStep { feature: "import".into(), step: step.to_string() }],
        },
        tolerance: Tolerance { linear: PROBE_WELD, angular: 1e-9 },
        chord_tolerance: PROBE_CHORD_TOLERANCE,
        want_step: true,
        timestamp: "1970-01-01T00:00:00Z".into(),
        views: Vec::new(),
    };
    let start = Instant::now();
    let response = worker.run(&request)?;
    response.validate()?;
    Ok((response, start.elapsed().as_secs_f64() * 1e3))
}

/// What the kernel measured on an imported body.
fn measures(resp: &GeomResponse, elapsed_ms: f64) -> Value {
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for f in resp.face_provenance.iter().flatten() {
        *kinds.entry(f.surface.as_str()).or_default() += 1;
    }
    let mesh = measure::mesh_report(&resp.mesh, PROBE_WELD);
    json!({
        "solids": resp.solids, "faces": resp.faces, "valid": resp.kernel_valid,
        "kernel": resp.kernel, "surface_kinds": kinds,
        "mesh": {
            "triangles": mesh.triangles, "watertight": mesh.watertight,
            "open_edges": mesh.open_edges, "volume": mesh.volume,
            "chord_tolerance": PROBE_CHORD_TOLERANCE,
        },
        "worker": resp.resources, "elapsed_ms": elapsed_ms,
    })
}

fn relative(a: f64, b: f64) -> f64 {
    (a - b).abs() / a.abs().max(b.abs()).max(f64::MIN_POSITIVE)
}

/// Whether re-importing the kernel's own export gives the same body.
fn round_trip(worker: &dyn GeometryWorker, first: &GeomResponse) -> Value {
    let Some(step) = &first.step else {
        return json!({ "passed": false, "failure": "the kernel did not export the body" });
    };
    let second = match import(worker, step) {
        Ok((r, _)) => r,
        Err(f) => return json!({ "passed": false, "failure": f }),
    };
    let (Some(a), Some(b)) = (&first.kernel, &second.kernel) else {
        return json!({ "passed": false, "failure": "the kernel reported no measures" });
    };
    let size = a.bbox_min.iter().zip(&a.bbox_max).map(|(lo, hi)| hi - lo).fold(0.0, f64::max);
    let bbox = a.bbox_min.iter().chain(&a.bbox_max).zip(b.bbox_min.iter().chain(&b.bbox_max));
    let bbox_shift = bbox.map(|(p, q)| (p - q).abs()).fold(0.0, f64::max);
    let (volume, area) = (relative(a.volume, b.volume), relative(a.area, b.area));
    let same_topology = first.solids == second.solids && first.faces == second.faces;
    let passed = same_topology
        && volume <= ROUND_TRIP_RELATIVE_TOLERANCE
        && area <= ROUND_TRIP_RELATIVE_TOLERANCE
        && bbox_shift <= ROUND_TRIP_RELATIVE_TOLERANCE * size.max(1.0);
    json!({
        "passed": passed, "volume_relative_change": volume, "area_relative_change": area,
        "bbox_shift": bbox_shift, "solids": [first.solids, second.solids],
        "faces": [first.faces, second.faces], "exported_bytes": step.len(),
    })
}

/// The kernel's own STEP export of an imported file: the same body, written
/// the way this kernel writes it.
pub fn reexport(worker: &dyn GeometryWorker, step: &str) -> Res<String> {
    limits::check("STEP bytes", step.len(), limits::STEP_BYTES_MAX)?;
    let (response, _) = import(worker, step)?;
    response
        .step
        .ok_or_else(|| crate::schema::Failure::internal("the kernel did not export the body"))
}

/// What Ringwright's own reader makes of the file, next to the kernel's volume.
fn second_reader(step: &str, kernel_volume: Option<f64>) -> Value {
    match ringwright_stepcheck::read(step) {
        Ok(r) => {
            // The reader works in file units; the kernel reports millimetres.
            let to_mm = crate::units::convert(1.0, &r.length_unit, "mm");
            let volume_mm3 = to_mm.map(|f| r.volume * f * f * f);
            let agreement = kernel_volume.zip(volume_mm3).map(|(k, v)| relative(k, v));
            json!({
                "read": true, "length_unit": r.length_unit, "solids": r.solids, "faces": r.faces,
                "volume_mm3": volume_mm3, "holes": r.holes.len(),
                "volume_relative_to_kernel": agreement,
            })
        }
        Err(e) => json!({ "read": false, "reason": e.to_string() }),
    }
}

/// Probes one STEP file. `Err` only for a file over the size limit.
pub fn probe_step(worker: &dyn GeometryWorker, step: &str) -> Res<Value> {
    limits::check("STEP bytes", step.len(), limits::STEP_BYTES_MAX)?;
    let inventory = match ringwright_stepcheck::inventory(step) {
        Ok(i) => json!(i),
        Err(e) => json!({ "error": e.to_string() }),
    };
    let mut report = json!({
        "source_digest": sha256_hex(step.as_bytes()), "bytes": step.len(),
        "backend": worker.info()?, "inventory": inventory,
    });
    match import(worker, step) {
        Err(failure) => report["import"] = json!({ "ok": false, "failure": failure }),
        Ok((resp, elapsed_ms)) => {
            let mut imported = measures(&resp, elapsed_ms);
            imported["ok"] = json!(true);
            imported["diagnostics"] = json!(resp.diagnostics);
            report["import"] = imported;
            report["round_trip"] = round_trip(worker, &resp);
            let kernel_volume = resp.kernel.as_ref().map(|k| k.volume);
            report["second_reader"] = second_reader(step, kernel_volume);
            // The same body as this kernel writes it, which may carry more
            // than the original did: parameter-space curves, for one.
            if let Some(exported) = &resp.step {
                report["second_reader_on_export"] = second_reader(exported, kernel_volume);
            }
        }
    }
    Ok(report)
}
