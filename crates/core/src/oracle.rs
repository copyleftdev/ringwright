//! Analytic expectations for an export, and their comparison with what the
//! independent STEP reader finds in the file.

use crate::doc::Document;
use crate::eval::Evaluation;
use crate::geom_api::{GeomOp, ProfileArc};
use crate::schema::{Failure, FailureCode, Res};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::f64::consts::PI;

/// Relative tolerance when an exported volume is compared with the analytic one.
pub const VOLUME_RELATIVE_TOLERANCE: f64 = 1e-6;

/// What an export must contain, derived from the rebuilt document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Expected {
    pub unit: String,
    pub bbox_min: [f64; 3],
    pub bbox_max: [f64; 3],
    pub holes: Vec<ExpectedHole>,
    pub volume: f64,
    /// Area of the curved faces, which a tessellation only approximates.
    #[serde(default)]
    pub curved_area: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpectedHole {
    pub center: [f64; 2],
    pub diameter: f64,
    pub length: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Comparison {
    pub name: String,
    pub expected: Value,
    pub actual: Value,
    pub tolerance: f64,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepValidation {
    pub passed: bool,
    pub reader: String,
    /// What the file was compared with: `analytic` (closed-form expectations
    /// from the document), `kernel_cross_check` or `tessellation_cross_check`.
    #[serde(default = "analytic")]
    pub oracle: String,
    pub comparisons: Vec<Comparison>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Whether the body is the solid the document describes, decided point by
    /// point without the kernel. See `solid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<crate::solid::Intent>,
}

impl StepValidation {
    /// Adds the check of design intent: the plan's solid against the body's mesh.
    pub fn with_intent(mut self, intent: crate::solid::Intent) -> StepValidation {
        self.passed = self.passed && intent.passed;
        self.intent = Some(intent);
        self
    }
}

fn analytic() -> String {
    "analytic".to_string()
}

fn no_oracle(why: &str) -> Failure {
    Failure::new(
        FailureCode::UnsupportedOperation,
        format!("no analytic oracle for this export: {why}"),
    )
}

/// Running state while the plan is turned into expectations.
struct Tally {
    expected: Expected,
    depth: f64,
    /// The extruded profile is an axis-aligned rectangle.
    rectangular: bool,
    /// Box cuts, clipped to the prism.
    boxes: Vec<[f64; 6]>,
}

impl Tally {
    fn extrude(&mut self, profile: &[[f64; 2]], arcs: &[ProfileArc], depth: f64) {
        let e = &mut self.expected;
        let (lo, hi) = crate::profile::extents(profile, arcs);
        e.bbox_min = [lo[0], lo[1], 0.0];
        e.bbox_max = [hi[0], hi[1], depth];
        let area = crate::profile::area(profile, arcs).abs();
        let bbox_area = (hi[0] - lo[0]) * (hi[1] - lo[1]);
        self.rectangular = arcs.is_empty() && (area - bbox_area).abs() <= 1e-9 * bbox_area;
        self.depth = depth;
        e.volume += area * depth;
        // An arc of the outline sweeps a cylindrical side face.
        e.curved_area += crate::profile::arc_length(profile, arcs) * depth;
    }

    fn holes(&mut self, centers: &[[f64; 2]], diameter: f64) {
        for c in centers {
            self.expected.holes.push(ExpectedHole { center: *c, diameter, length: self.depth });
            self.expected.volume -= PI * diameter * diameter / 4.0 * self.depth;
            self.expected.curved_area += PI * diameter * self.depth;
        }
    }

    fn box_cut(&mut self, cut: &[[f64; 6]]) -> Res<()> {
        if !self.rectangular {
            return Err(no_oracle(
                "a box cut into a body that is not an axis-aligned rectangular prism",
            ));
        }
        let e = &mut self.expected;
        for b in cut {
            // The part of the box that lies inside the prism.
            let mut c = *b;
            for k in 0..3 {
                c[k] = c[k].max(e.bbox_min[k]);
                c[k + 3] = c[k + 3].min(e.bbox_max[k]);
            }
            if (0..3).any(|k| c[k + 3] <= c[k]) {
                continue;
            }
            if self.boxes.iter().any(|o| (0..3).all(|k| c[k] < o[k + 3] && o[k] < c[k + 3])) {
                return Err(no_oracle("overlapping box cuts"));
            }
            e.volume -= (c[3] - c[0]) * (c[4] - c[1]) * (c[5] - c[2]);
            self.boxes.push(c);
        }
        Ok(())
    }

    /// A cut by a polygon that lies strictly inside the outline. Its bounding
    /// box joins `boxes` so that overlap with other cuts and with holes is
    /// refused, not guessed.
    fn profile_cut(
        &mut self,
        profile: &[[f64; 2]],
        arcs: &[ProfileArc],
        z0: f64,
        z1: f64,
    ) -> Res<()> {
        let e = &mut self.expected;
        let (lo, hi) = crate::profile::extents(profile, arcs);
        let inside = (0..2).all(|k| lo[k] > e.bbox_min[k] && hi[k] < e.bbox_max[k]);
        if !self.rectangular || !inside {
            return Err(no_oracle(
                "a profile cut that is not strictly inside a rectangular outline",
            ));
        }
        let (bottom, top) = (z0.max(e.bbox_min[2]), z1.min(e.bbox_max[2]));
        if top <= bottom {
            return Ok(());
        }
        let c = [lo[0], lo[1], bottom, hi[0], hi[1], top];
        if self.boxes.iter().any(|o| (0..3).all(|k| c[k] < o[k + 3] && o[k] < c[k + 3])) {
            return Err(no_oracle("a profile cut whose bounding box overlaps another cut"));
        }
        e.volume -= crate::profile::area(profile, arcs).abs() * (top - bottom);
        e.curved_area += crate::profile::arc_length(profile, arcs) * (top - bottom);
        self.boxes.push(c);
        Ok(())
    }

    /// Rounded right-angle corners of the rectangular outline: each removes
    /// r^2 (1 - pi/4) of area over the full depth. The corner's square joins
    /// `boxes`, so a hole or a cut near it is refused.
    fn fillet(&mut self, corners: &[[f64; 2]], radius: f64) -> Res<()> {
        let e = &mut self.expected;
        if !self.rectangular {
            return Err(no_oracle("a fillet on an outline that is not an axis-aligned rectangle"));
        }
        for c in corners {
            let mut square = [0.0, 0.0, e.bbox_min[2], 0.0, 0.0, e.bbox_max[2]];
            for k in 0..2 {
                (square[k], square[k + 3]) = if c[k] == e.bbox_min[k] {
                    (c[k], c[k] + radius)
                } else if c[k] == e.bbox_max[k] {
                    (c[k] - radius, c[k])
                } else {
                    return Err(no_oracle(
                        "a fillet on an edge that is not a corner of the outline",
                    ));
                };
            }
            if self
                .boxes
                .iter()
                .any(|o| (0..3).all(|k| square[k] < o[k + 3] && o[k] < square[k + 3]))
            {
                return Err(no_oracle("a fillet that meets a cut or another fillet"));
            }
            e.volume -= radius * radius * (1.0 - PI / 4.0) * self.depth;
            e.curved_area += PI / 2.0 * radius * self.depth;
            self.boxes.push(square);
        }
        Ok(())
    }

    /// A hole that meets a box has no closed-form volume here.
    fn holes_clear_of_boxes(&self, tol: f64) -> Res<()> {
        for h in &self.expected.holes {
            let reach = h.diameter / 2.0 + tol;
            let distance = |b: &[f64; 6]| {
                let dx = (b[0] - h.center[0]).max(h.center[0] - b[3]).max(0.0);
                let dy = (b[1] - h.center[1]).max(h.center[1] - b[4]).max(0.0);
                dx.hypot(dy)
            };
            if self.boxes.iter().any(|b| distance(b) < reach) {
                return Err(no_oracle("a box cut that intersects a through-hole"));
            }
        }
        Ok(())
    }
}

/// Analytic expectations for a plan made of one extrusion, through-holes and
/// box cuts. Fails rather than guesses when it has no closed form.
pub fn expected_from(doc: &Document, ev: &Evaluation) -> Res<Expected> {
    let mut tally = Tally {
        expected: Expected {
            unit: doc.unit.clone(),
            bbox_min: [0.0; 3],
            bbox_max: [0.0; 3],
            holes: vec![],
            volume: 0.0,
            curved_area: 0.0,
        },
        depth: 0.0,
        rectangular: false,
        boxes: Vec::new(),
    };
    for op in &ev.plan.ops {
        match op {
            GeomOp::Extrude { profile, depth, arcs, .. } => tally.extrude(profile, arcs, *depth),
            GeomOp::ThroughHoles { centers, diameter, .. } => tally.holes(centers, *diameter),
            GeomOp::BoxCut { boxes, .. } => tally.box_cut(boxes)?,
            GeomOp::ProfileCut { profile, z0, z1, arcs, .. } => {
                tally.profile_cut(profile, arcs, *z0, *z1)?
            }
            GeomOp::FilletCorners { corners, radius, .. } => tally.fillet(corners, *radius)?,
            GeomOp::Sweep { .. } => return Err(no_oracle("a boss, a pocket or a revolve")),
            GeomOp::Loft { .. } | GeomOp::Pipe { .. } => {
                return Err(no_oracle("a loft or a sweep along a path"))
            }
            GeomOp::BlendEdges { .. } | GeomOp::Shell { .. } => {
                return Err(no_oracle("an edge fillet, a chamfer or a shell"))
            }
            GeomOp::ImportStep { .. } => return Err(no_oracle("an imported body")),
        }
    }
    tally.holes_clear_of_boxes(doc.tolerance.linear)?;
    assert!(tally.expected.volume.is_finite());
    Ok(tally.expected)
}

/// Collects comparisons between expectation and file.
struct Ledger(Vec<Comparison>);

impl Ledger {
    fn exact(&mut self, name: &str, expected: Value, actual: Value) {
        let passed = expected == actual;
        self.0.push(Comparison { name: name.into(), expected, actual, tolerance: 0.0, passed });
    }
    fn within(&mut self, name: String, expected: f64, actual: Option<f64>, tolerance: f64) {
        // A missing or non-finite value never passes.
        let passed = actual.is_some_and(|a| (a - expected).abs() <= tolerance);
        self.0.push(Comparison {
            name,
            expected: json!(expected),
            actual: json!(actual),
            tolerance,
            passed,
        });
    }
}

fn compare_holes(
    ledger: &mut Ledger,
    expected: &[ExpectedHole],
    found: &[ringwright_stepcheck::Hole],
    tol: f64,
) {
    ledger.exact("hole_count", json!(expected.len()), json!(found.len()));
    for (i, h) in expected.iter().enumerate() {
        let on_axis = found.iter().find(|r| {
            r.axis_dir[2].abs() > 1.0 - 1e-9
                && (r.axis_point[0] - h.center[0]).hypot(r.axis_point[1] - h.center[1]) <= tol
        });
        let name = format!("hole[{i}].location");
        let Some(r) = on_axis else {
            ledger.0.push(Comparison {
                name,
                expected: json!(h.center),
                actual: Value::Null,
                tolerance: tol,
                passed: false,
            });
            continue;
        };
        ledger.0.push(Comparison {
            name,
            expected: json!(h.center),
            actual: json!([r.axis_point[0], r.axis_point[1]]),
            tolerance: tol,
            passed: true,
        });
        ledger.within(format!("hole[{i}].diameter"), h.diameter, Some(r.diameter), tol);
        ledger.within(format!("hole[{i}].length"), h.length, r.length, tol);
    }
}

/// Reads a STEP file with the independent second reader and compares it with
/// what the document says it must contain.
pub fn validate_step(step: &str, expected: &Expected, tol: f64) -> StepValidation {
    assert!(tol > 0.0);
    let reader = format!("ringwright-stepcheck {}", crate::ENGINE_VERSION);
    let rep = match ringwright_stepcheck::read(step) {
        Ok(r) => r,
        Err(e) => {
            return StepValidation {
                passed: false,
                reader,
                oracle: analytic(),
                comparisons: vec![],
                error: Some(e.to_string()),
                intent: None,
            }
        }
    };
    let mut ledger = Ledger(Vec::new());
    ledger.exact("length_unit", json!(expected.unit), json!(rep.length_unit));
    ledger.exact("solids", json!(1), json!(rep.solids));
    let extents = [
        ("bbox_min", expected.bbox_min, rep.bbox_min),
        ("bbox_max", expected.bbox_max, rep.bbox_max),
    ];
    for (label, exp, act) in extents {
        for (axis, (e, a)) in ["x", "y", "z"].iter().zip(exp.iter().zip(act)) {
            ledger.within(format!("{label}.{axis}"), *e, Some(a), tol);
        }
    }
    compare_holes(&mut ledger, &expected.holes, &rep.holes, tol);
    let volume_tolerance = VOLUME_RELATIVE_TOLERANCE * expected.volume.abs();
    ledger.within("volume".into(), expected.volume, Some(rep.volume), volume_tolerance);

    let comparisons = ledger.0;
    assert!(!comparisons.is_empty());
    StepValidation {
        passed: comparisons.iter().all(|c| c.passed),
        reader,
        oracle: analytic(),
        comparisons,
        error: None,
        intent: None,
    }
}

/// Parses the review OBJ back and compares it with the expectation: closed,
/// consistently oriented, the right extents, and a volume within what the
/// chord tolerance allows on the hole walls.
pub fn validate_mesh(
    obj: &str,
    expected: &Expected,
    tol: f64,
    chord_tolerance: f64,
) -> StepValidation {
    let reader = format!("ringwright mesh reader {}", crate::ENGINE_VERSION);
    let mesh = match crate::review::parse_obj(obj) {
        Ok(m) => m,
        Err(e) => {
            return StepValidation {
                passed: false,
                reader,
                oracle: analytic(),
                comparisons: vec![],
                error: Some(e),
                intent: None,
            }
        }
    };
    let report = crate::measure::mesh_report(&mesh, tol);
    let mut ledger = Ledger(Vec::new());
    ledger.exact("watertight", json!(true), json!(report.watertight));
    for (k, axis) in ["x", "y", "z"].iter().enumerate() {
        let lo = mesh.positions.iter().map(|p| p[k]).fold(f64::INFINITY, f64::min);
        let hi = mesh.positions.iter().map(|p| p[k]).fold(f64::NEG_INFINITY, f64::max);
        ledger.within(format!("bbox_min.{axis}"), expected.bbox_min[k], Some(lo), tol);
        ledger.within(format!("bbox_max.{axis}"), expected.bbox_max[k], Some(hi), tol);
    }
    // Only curved faces are approximated, each by at most the chord tolerance
    // over its area.
    let volume_tolerance =
        expected.curved_area * chord_tolerance + VOLUME_RELATIVE_TOLERANCE * expected.volume.abs();
    ledger.within("volume".into(), expected.volume, Some(report.volume), volume_tolerance);
    let comparisons = ledger.0;
    StepValidation {
        passed: comparisons.iter().all(|c| c.passed),
        reader,
        oracle: analytic(),
        comparisons,
        error: None,
        intent: None,
    }
}

/// Relative tolerance when the second reader's volume is compared with the
/// kernel's, for a part that has no closed-form volume. The NIST corpus puts
/// the agreement of the two at 5e-6 on its hardest parts.
pub const CROSS_CHECK_RELATIVE_TOLERANCE: f64 = 1e-5;

/// What was measured on the built body, as the reference for a part with no
/// closed-form expectation: the kernel's exact measures where it has them,
/// and otherwise the tessellation with the error its chord tolerance allows.
#[derive(Debug, Clone, Serialize)]
pub struct Measured {
    pub unit: String,
    pub source: &'static str,
    pub volume: f64,
    pub volume_tolerance: f64,
    pub bbox_min: [f64; 3],
    pub bbox_max: [f64; 3],
}

impl Measured {
    pub fn of(
        unit: &str,
        resp: &crate::geom_api::GeomResponse,
        facts: &crate::measure::BodyFacts,
        chord: f64,
    ) -> Measured {
        match &resp.kernel {
            Some(k) => Measured {
                unit: unit.to_string(),
                source: "kernel_cross_check",
                volume: k.volume,
                volume_tolerance: CROSS_CHECK_RELATIVE_TOLERANCE * k.volume.abs(),
                bbox_min: k.bbox_min,
                bbox_max: k.bbox_max,
            },
            // A chord deviation moves the surface by at most `chord` along its
            // normal, and so the volume by at most that times the area.
            None => Measured {
                unit: unit.to_string(),
                source: "tessellation_cross_check",
                volume: facts.mesh.volume,
                volume_tolerance: chord * facts.mesh.area
                    + VOLUME_RELATIVE_TOLERANCE * facts.mesh.volume.abs(),
                bbox_min: facts.bbox_min,
                bbox_max: facts.bbox_max,
            },
        }
    }

    fn compare(&self, ledger: &mut Ledger, volume: f64, bbox: ([f64; 3], [f64; 3]), tol: f64) {
        // A reader's extents come from edge samples, so a bulging face may
        // reach past them; they can only be inside what was measured.
        for (k, axis) in ["x", "y", "z"].iter().enumerate() {
            let inside = bbox.0[k] >= self.bbox_min[k] - tol && bbox.1[k] <= self.bbox_max[k] + tol;
            ledger.exact(&format!("extent_within.{axis}"), json!(true), json!(inside));
        }
        ledger.within("volume".into(), self.volume, Some(volume), self.volume_tolerance);
    }
}

fn verdict(reader: String, oracle: &str, ledger: Ledger) -> StepValidation {
    let comparisons = ledger.0;
    StepValidation {
        passed: !comparisons.is_empty() && comparisons.iter().all(|c| c.passed),
        reader,
        oracle: oracle.to_string(),
        comparisons,
        error: None,
        intent: None,
    }
}

/// Reads a STEP file with the second reader and compares it with what was
/// measured on the body, for a part with no closed-form expectation.
pub fn validate_step_against(step: &str, measured: &Measured, tol: f64) -> StepValidation {
    let reader = format!("ringwright-stepcheck {}", crate::ENGINE_VERSION);
    let rep = match ringwright_stepcheck::read(step) {
        Ok(r) => r,
        Err(e) => {
            let oracle = measured.source.to_string();
            return StepValidation {
                passed: false,
                reader,
                oracle,
                comparisons: vec![],
                error: Some(e.to_string()),
                intent: None,
            };
        }
    };
    let mut ledger = Ledger(Vec::new());
    ledger.exact("length_unit", json!(measured.unit), json!(rep.length_unit));
    ledger.exact("solids", json!(1), json!(rep.solids));
    measured.compare(&mut ledger, rep.volume, (rep.bbox_min, rep.bbox_max), tol);
    verdict(reader, measured.source, ledger)
}

/// Parses the review OBJ back and compares it with what was measured.
pub fn validate_mesh_against(
    obj: &str,
    measured: &Measured,
    tol: f64,
    chord_tolerance: f64,
) -> StepValidation {
    let reader = format!("ringwright mesh reader {}", crate::ENGINE_VERSION);
    let mesh = match crate::review::parse_obj(obj) {
        Ok(m) => m,
        Err(e) => {
            let oracle = measured.source.to_string();
            return StepValidation {
                passed: false,
                reader,
                oracle,
                comparisons: vec![],
                error: Some(e),
                intent: None,
            };
        }
    };
    let report = crate::measure::mesh_report(&mesh, tol);
    let mut ledger = Ledger(Vec::new());
    ledger.exact("watertight", json!(true), json!(report.watertight));
    let corner = |pick: fn(f64, f64) -> f64, start: f64| {
        let mut c = [start; 3];
        for p in &mesh.positions {
            for k in 0..3 {
                c[k] = pick(c[k], p[k]);
            }
        }
        c
    };
    // The file is a tessellation: its own chord error adds to the reference's.
    let mut widened = measured.clone();
    widened.volume_tolerance += chord_tolerance * report.area;
    widened.compare(
        &mut ledger,
        report.volume,
        (corner(f64::min, f64::INFINITY), corner(f64::max, f64::NEG_INFINITY)),
        tol,
    );
    verdict(reader, measured.source, ledger)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom_api::{BackendInfo, GeomResponse, Mesh};

    /// A unit cube as twelve outward triangles.
    fn cube() -> Mesh {
        let corner = |i: u32| [f64::from(i & 1), f64::from((i >> 1) & 1), f64::from((i >> 2) & 1)];
        let quads =
            [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let triangles =
            quads.iter().flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]).collect();
        Mesh { positions: (0..8).map(corner).collect(), triangles }
    }

    fn response(mesh: Mesh) -> GeomResponse {
        GeomResponse {
            backend: BackendInfo {
                name: "t".into(),
                version: "0".into(),
                supported_ops: vec![],
                supported_features: vec![],
                capabilities: vec![],
            },
            solids: 1,
            kernel_valid: true,
            faces: 6,
            face_provenance: None,
            face_triangles: None,
            kernel_volume: None,
            kernel: None,
            edges: vec![],
            mesh,
            step: None,
            diagnostics: vec![],
            resources: None,
            views: Vec::new(),
        }
    }

    #[test]
    fn without_a_kernel_volume_the_tessellation_is_the_reference() {
        let resp = response(cube());
        let facts = crate::measure::body_facts(&resp, 1e-6);
        let measured = Measured::of("mm", &resp, &facts, 0.01);
        assert_eq!(measured.source, "tessellation_cross_check");
        assert!((measured.volume - 1.0).abs() < 1e-12 && (facts.mesh.area - 6.0).abs() < 1e-12);
        // Chord tolerance times area, plus the relative floor.
        assert!((measured.volume_tolerance - (0.06 + 1e-6)).abs() < 1e-12);

        let obj = crate::review::obj(&resp.mesh);
        assert!(validate_mesh_against(&obj, &measured, 1e-6, 0.01).passed);
        // A mesh of another body does not pass as this one.
        let mut stretched = cube();
        stretched.positions.iter_mut().for_each(|p| p[2] *= 1.5);
        let other = crate::review::obj(&stretched);
        let verdict = validate_mesh_against(&other, &measured, 1e-6, 0.01);
        assert!(!verdict.passed);
        assert!(verdict.comparisons.iter().any(|c| c.name == "extent_within.z" && !c.passed));
    }
}
