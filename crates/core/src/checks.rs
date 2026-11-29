//! The checks a transaction can require of a candidate.
//!
//! Every check is computed from what the kernel built (`BodyFacts`), never
//! from the parameters that drove the build.

use crate::doc::Document;
use crate::doc::Reference;
use crate::engine::CHORD_TOLERANCE;
use crate::eval::{Evaluation, OutputVal};
use crate::geom_api::{FaceInfo, CAP_FACE_HISTORY};
use crate::measure::{self, BodyFacts};
use crate::overhang;
use crate::refs::{self, Consumer};
use crate::schema::{Axis, Bounds, Check, CheckResult, Failure, FailureCode, Res};
use crate::thickness;
use crate::units;
use serde_json::{json, Value};

/// How finely an outline's arcs are divided to decide which side a hole is on.
const OUTLINE_PIECES_PER_TURN: usize = 720;

pub fn run(doc: &Document, ev: &Evaluation, facts: &BodyFacts, check: &Check) -> Res<CheckResult> {
    match check {
        Check::ValidSolid { body } => valid_solid(doc, ev, facts, body),
        Check::MinHoleEdgeClearance { pattern, boundary, at_least, unit } => {
            let at_least = units::convert(*at_least, unit, &doc.unit).ok_or_else(|| {
                Failure::new(
                    FailureCode::UnitMismatch,
                    format!("cannot convert {unit:?} to {:?}", doc.unit),
                )
                .with(json!({ "unit": unit }))
            })?;
            min_hole_edge_clearance(doc, ev, facts, (pattern, boundary), at_least)
        }
        Check::FullyConstrained { sketch } => fully_constrained(ev, sketch),
        Check::Volume { body, at_least, at_most, unit } => {
            volume(doc, ev, facts, body, (*at_least, *at_most, unit))
        }
        Check::Extent { body, axis, bounds, unit } => {
            extent(doc, ev, facts, (body, *axis), &Limit::new("extent", bounds, unit)?)
        }
        Check::Mass { body, density, density_unit, bounds, unit } => {
            let limit = Limit::new("mass", bounds, unit)?;
            mass(doc, ev, facts, body, (*density, density_unit), &limit)
        }
        Check::CenterOfMass { body, axis, bounds, unit } => {
            let limit = Limit::new("center_of_mass", bounds, unit)?;
            center_of_mass(doc, ev, facts, (body, *axis), &limit)
        }
        Check::MinThickness { body, at_least, unit } => {
            min_thickness(doc, ev, facts, body, (*at_least, unit))
        }
        Check::Overhang { body, up, flipped, beyond_deg, area_at_most, bridges_up_to, unit } => {
            let limit = (*beyond_deg, *area_at_most, *bridges_up_to, unit.as_str());
            overhang(doc, ev, facts, (body, *up, *flipped), limit)
        }
        Check::FaceDistance { from, to, bounds, unit } => {
            face_distance(doc, facts, (from, to), &Limit::new("face_distance", bounds, unit)?)
        }
    }
}

/// A check's bounds and the unit they are given in.
struct Limit<'a> {
    kind: &'static str,
    bounds: &'a Bounds,
    unit: &'a str,
}

impl<'a> Limit<'a> {
    fn new(kind: &'static str, bounds: &'a Bounds, unit: &'a str) -> Res<Self> {
        if bounds.is_empty() {
            return Err(Failure::new(
                FailureCode::MalformedRequest,
                format!("check {kind} needs at_least, at_most or both"),
            ));
        }
        Ok(Limit { kind, bounds, unit })
    }

    /// How many of this check's length unit one document unit is.
    fn per_document_unit(&self, doc: &Document) -> Res<f64> {
        units::convert(1.0, &doc.unit, self.unit).ok_or_else(|| {
            Failure::new(FailureCode::UnitMismatch, format!("{:?} is not a length unit", self.unit))
                .with(json!({ "unit": self.unit }))
        })
    }

    fn result(&self, measured: f64, slack: f64, what: String, mut evidence: Value) -> CheckResult {
        evidence["measured"] = json!(measured);
        evidence["unit"] = json!(self.unit);
        evidence["at_least"] = json!(self.bounds.at_least);
        evidence["at_most"] = json!(self.bounds.at_most);
        CheckResult {
            kind: self.kind.into(),
            passed: self.bounds.admit(measured, slack),
            message: format!("{what} {measured:.6} {}; {}", self.unit, self.bounds.describe()),
            evidence,
        }
    }
}

/// A named reference that must be one body.
fn one_body(doc: &Document, ev: &Evaluation, body: &str, who: &str) -> Res<()> {
    let (_, out) = ev.named(doc, body, who)?;
    if matches!(out, OutputVal::Bodies(1)) {
        return Ok(());
    }
    Err(Failure::new(FailureCode::UnsupportedOperation, format!("{body:?} is not a single body")))
}

/// Passes when the body's size along `axis` is within the bounds.
fn extent(
    doc: &Document,
    ev: &Evaluation,
    facts: &BodyFacts,
    of: (&str, Axis),
    limit: &Limit,
) -> Res<CheckResult> {
    let (body, axis) = of;
    one_body(doc, ev, body, "check extent")?;
    let scale = limit.per_document_unit(doc)?;
    let k = axis.index();
    let (lo, hi) = (facts.bbox_min[k] * scale, facts.bbox_max[k] * scale);
    Ok(limit.result(
        hi - lo,
        doc.tolerance.linear * scale,
        format!("{body} is, along {},", axis.name()),
        json!({
            "entities": [body], "axis": axis.name(), "from": lo, "to": hi,
            "method": facts.bbox_method, "tolerance": doc.tolerance.linear * scale,
        }),
    ))
}

/// Grams in one cubic millimetre at one of `unit`.
fn grams_per_mm3(unit: &str) -> Option<f64> {
    Some(match unit {
        "g/cm3" => 1.0e-3,
        "kg/m3" => 1.0e-6,
        _ => return None,
    })
}

/// Passes when the body's mass at the given density is within the bounds.
fn mass(
    doc: &Document,
    ev: &Evaluation,
    facts: &BodyFacts,
    body: &str,
    density: (f64, &str),
    limit: &Limit,
) -> Res<CheckResult> {
    one_body(doc, ev, body, "check mass")?;
    let unit_error = |what: &str, unit: &str, known: &[&str]| {
        Failure::new(FailureCode::UnitMismatch, format!("{unit:?} is not a {what} unit"))
            .with(json!({ "unit": unit, "known": known }))
    };
    let (rho, rho_unit) = density;
    let per_mm3 = grams_per_mm3(rho_unit)
        .ok_or_else(|| unit_error("density", rho_unit, &["g/cm3", "kg/m3"]))?;
    let grams_per = match limit.unit {
        "g" => 1.0,
        "kg" => 1000.0,
        other => return Err(unit_error("mass", other, &["g", "kg"])),
    };
    if !(rho.is_finite() && rho > 0.0) {
        return Err(Failure::new(
            FailureCode::InvalidValue,
            "check mass: density must be positive",
        )
        .with(json!({ "density": rho })));
    }
    let to_mm = units::convert(1.0, &doc.unit, "mm").unwrap_or(1.0);
    let (volume, method) = match facts.kernel_volume {
        Some(exact) => (exact, "kernel"),
        None => (facts.mesh.volume, "tessellation"),
    };
    let volume_mm3 = volume * to_mm.powi(3);
    Ok(limit.result(
        volume_mm3 * rho * per_mm3 / grams_per,
        0.0,
        format!("{body} has mass"),
        json!({
            "entities": [body], "density": rho, "density_unit": rho_unit,
            "volume_mm3": volume_mm3, "method": method,
        }),
    ))
}

/// Passes when one coordinate of the body's centre of mass is within the bounds.
fn center_of_mass(
    doc: &Document,
    ev: &Evaluation,
    facts: &BodyFacts,
    of: (&str, Axis),
    limit: &Limit,
) -> Res<CheckResult> {
    let (body, axis) = of;
    one_body(doc, ev, body, "check center_of_mass")?;
    let scale = limit.per_document_unit(doc)?;
    let centre = facts.centroid.ok_or_else(|| {
        Failure::new(
            FailureCode::InvalidGeometry,
            format!("check center_of_mass: {body} encloses no volume"),
        )
    })?;
    Ok(limit.result(
        centre[axis.index()] * scale,
        doc.tolerance.linear * scale,
        format!("{body} has its centre of mass, along {}, at", axis.name()),
        json!({
            "entities": [body], "axis": axis.name(), "center": centre.map(|c| c * scale),
            "method": facts.centroid_method, "tolerance": doc.tolerance.linear * scale,
            "density": "uniform",
        }),
    ))
}

/// Passes when no wall of the body is thinner than `at_least`.
fn min_thickness(
    doc: &Document,
    ev: &Evaluation,
    facts: &BodyFacts,
    body: &str,
    floor: (f64, &str),
) -> Res<CheckResult> {
    let who = "check min_thickness";
    one_body(doc, ev, body, who)?;
    let (at_least, unit) = floor;
    let scale = units::convert(1.0, &doc.unit, unit).ok_or_else(|| {
        Failure::new(FailureCode::UnitMismatch, format!("{unit:?} is not a length unit"))
            .with(json!({ "unit": unit }))
    })?;
    if !(facts.mesh.watertight && facts.mesh.volume > 0.0) {
        return Err(Failure::new(
            FailureCode::InvalidGeometry,
            format!("{who}: {body} is not a closed solid, so it has no inside to measure through"),
        ));
    }
    let tol = doc.tolerance.linear;
    let found = thickness::measure(&facts.surface, tol.max(1e-9), facts.face_triangles.as_deref());
    let Some((least, from, to)) = found.thinnest else {
        return Err(Failure::new(
            FailureCode::UnsupportedOperation,
            format!("{who}: no two surfaces of {body} face each other, so it has no wall"),
        )
        .with(json!({ "tapered": found.tapered, "missed": found.missed })));
    };
    let measured = least * scale;
    Ok(CheckResult {
        kind: "min_thickness".into(),
        passed: measured >= at_least - (tol + CHORD_TOLERANCE) * scale,
        message: format!(
            "the thinnest wall of {body} is {measured:.6} {unit}; required at least {at_least}"
        ),
        evidence: json!({
            "entities": [body], "measured": measured, "at_least": at_least, "unit": unit,
            "from": from.map(|v| v * scale), "to": to.map(|v| v * scale),
            "measured_from": "straight through the material, on the tessellation",
            "walls_measured": found.walls, "tapered": found.tapered, "missed": found.missed,
            "sample_spacing": found.spacing * scale,
            "opposed_within_deg": thickness::OPPOSED_WITHIN_DEG,
            "faces_that_meet_told_apart": found.by_face,
            "tolerance": (tol + CHORD_TOLERANCE) * scale,
            "limits": "a wall is two surfaces facing opposite ways within opposed_within_deg \
                       that are not two faces meeting along an edge; between those the \
                       material tapers and is counted as tapered. Without face history only \
                       the angle is used. A thin place smaller across than sample_spacing \
                       can be missed",
        }),
    })
}

/// How far under an overhang the lines that look for a bridge's supports run, in
/// units of the measuring skin: about a printed layer.
const BRIDGE_LINES_UNDER: f64 = 10.0;

/// Passes when no more than `area_at_most` of the body faces downward leaning past `beyond_deg`.
fn overhang(
    doc: &Document,
    ev: &Evaluation,
    facts: &BodyFacts,
    of: (&str, Axis, bool),
    limit: (f64, f64, Option<f64>, &str),
) -> Res<CheckResult> {
    let who = "check overhang";
    let ((body, up, flipped), (beyond_deg, area_at_most, bridges, unit)) = (of, limit);
    one_body(doc, ev, body, who)?;
    let scale = units::convert(1.0, &doc.unit, unit).ok_or_else(|| {
        Failure::new(FailureCode::UnitMismatch, format!("{unit:?} is not a length unit"))
            .with(json!({ "unit": unit }))
    })?;
    if !((0.0..90.0).contains(&beyond_deg)
        && area_at_most >= 0.0
        && bridges.is_none_or(|b| b > 0.0))
    {
        return Err(Failure::new(
            FailureCode::InvalidValue,
            format!(
                "{who}: beyond_deg is from 0 up to 90, area_at_most is not negative, and \
                 bridges_up_to is positive"
            ),
        )
        .with(json!({ "beyond_deg": beyond_deg, "area_at_most": area_at_most })));
    }
    if !(facts.mesh.watertight && facts.mesh.volume > 0.0) {
        return Err(Failure::new(
            FailureCode::InvalidGeometry,
            format!("{who}: {body} is not a closed solid, so its surface has no outward side"),
        ));
    }
    let tol = doc.tolerance.linear;
    let found =
        overhang::measure(&facts.surface, (up.index(), flipped), beyond_deg, tol + CHORD_TOLERANCE);
    // What is held up on two sides within the span allowed is a bridge, and is taken off.
    let skin = tol + CHORD_TOLERANCE;
    let held = bridges.map(|most| {
        let lines = (skin, BRIDGE_LINES_UNDER * skin, most / scale);
        overhang::bridged(&facts.surface, (up.index(), flipped), beyond_deg, lines)
    });
    // The bridged area is summed from points, so all of it comes out a rounding short of all.
    let free = found.area - held.map_or(0.0, |h| h.area);
    let measured = if free > found.area * 1e-9 { free * scale * scale } else { 0.0 };
    // Heights are reported along the axis as it is, whichever way up the part is made.
    let span = found.span.map(|s| if flipped { [-s[1], -s[0]] } else { s });
    Ok(CheckResult {
        kind: "overhang".into(),
        passed: measured <= area_at_most,
        message: format!(
            "{measured:.6} {unit}2 of {body} leans more than {beyond_deg} degrees from upright \
             with {} up; allowed at most {area_at_most}",
            up.name()
        ),
        evidence: json!({
            "entities": [body], "measured": measured, "area_at_most": area_at_most,
            "unit": unit, "up": up.name(), "flipped": flipped, "beyond_deg": beyond_deg,
            "steepest_deg": found.steepest_deg,
            "at": found.at.map(|p| p.map(|v| v * scale)),
            "from": span.map(|s| s[0] * scale), "to": span.map(|s| s[1] * scale),
            "on_the_bed": found.contact * scale * scale,
            "triangles": found.triangles,
            "bridges_up_to": bridges,
            "bridged": held.map(|h| h.area * scale * scale),
            "longest_bridge": held.map(|h| h.longest * scale),
            "all_overhang": found.area * scale * scale,
            "measured_from": "the direction each piece of the tessellation faces",
            "limits": "0 degrees is an upright wall and 90 a flat ceiling. The body's lowest \
                       flat rests on the bed and is given as on_the_bed, not as overhang. \
                       Every surface past the angle counts, however short its span: the roof \
                       of a small sideways hole is overhang here though a printer bridges it. \
                       On a curved surface the angle is that of its flat facets",
        }),
    })
}

/// The one flat face a reference of this check means.
fn flat_face(
    doc: &Document,
    faces: &[FaceInfo],
    end: &str,
    r: &Reference,
) -> Res<(FaceInfo, [f64; 3])> {
    let label = format!("check face_distance, {end:?}");
    let who = Consumer { id: &label, label: &label, details: json!({ "check": "face_distance" }) };
    let found = refs::faces_of(doc, &who, r, faces)?;
    let [face] = found.as_slice() else {
        return Err(Failure::new(
            FailureCode::AmbiguousReference,
            format!("{label}: the distance is measured between one face and one face"),
        )
        .with(json!({ "found": found.len(), "candidates": found })));
    };
    let normal = face.normal.ok_or_else(|| {
        Failure::new(
            FailureCode::UnsupportedOperation,
            format!(
                "{label}: a {} face is not flat; only flat faces can be measured",
                face.surface
            ),
        )
        .with(json!({ "face": face }))
    })?;
    Ok((face.clone(), normal))
}

/// Passes when the gap between two flat, parallel faces is within the bounds.
fn face_distance(
    doc: &Document,
    facts: &BodyFacts,
    ends: (&Reference, &Reference),
    limit: &Limit,
) -> Res<CheckResult> {
    let scale = limit.per_document_unit(doc)?;
    let Some(faces) = &facts.face_info else {
        return Err(Failure::new(
            FailureCode::UnsupportedOperation,
            "check face_distance: this backend does not report face history, \
             so the faces cannot be told apart",
        )
        .with(json!({ "missing_capability": CAP_FACE_HISTORY })));
    };
    let (a, n) = flat_face(doc, faces, "from", ends.0)?;
    let (b, m) = flat_face(doc, faces, "to", ends.1)?;
    let cross = [n[1] * m[2] - n[2] * m[1], n[2] * m[0] - n[0] * m[2], n[0] * m[1] - n[1] * m[0]];
    let angle = cross.iter().map(|c| c * c).sum::<f64>().sqrt().asin();
    if angle > doc.tolerance.angular {
        return Err(Failure::new(
            FailureCode::UnsupportedOperation,
            format!(
                "check face_distance: the faces are {:.6} degrees from parallel, \
                 so there is no one distance between them",
                angle.to_degrees()
            ),
        )
        .with(json!({ "from": a, "to": b, "angle_deg": angle.to_degrees() })));
    }
    let gap: f64 = (0..3).map(|k| (b.centroid[k] - a.centroid[k]) * n[k]).sum();
    let name = |r: &Reference| format!("{}/{}", r.feature, r.role);
    Ok(limit.result(
        gap.abs() * scale,
        doc.tolerance.linear * scale,
        format!("{} and {} are apart by", name(ends.0), name(ends.1)),
        json!({
            "entities": [name(ends.0), name(ends.1)], "from": a, "to": b,
            "measured_from": "plane to plane, on the kernel's faces",
            "angle_deg": angle.to_degrees(), "tolerance": doc.tolerance.linear * scale,
        }),
    ))
}

/// Passes when the sketch has no remaining degrees of freedom.
fn fully_constrained(ev: &Evaluation, sketch: &str) -> Res<CheckResult> {
    let report = ev.sketches.iter().find(|s| s.feature == sketch).ok_or_else(|| {
        Failure::new(FailureCode::UnknownReference, format!("{sketch:?} is not a sketch"))
            .with(json!({ "sketch": sketch }))
    })?;
    let free = report.degrees_of_freedom;
    Ok(CheckResult {
        kind: "fully_constrained".into(),
        passed: free == 0,
        message: format!("sketch {sketch} has {free} remaining degree(s) of freedom"),
        evidence: json!({
            "entities": [sketch], "degrees_of_freedom": free, "max_residual": report.max_residual,
        }),
    })
}

/// Passes when the body's volume is within the given bounds, in `unit` cubed.
fn volume(
    doc: &Document,
    ev: &Evaluation,
    facts: &BodyFacts,
    body: &str,
    bounds: (Option<f64>, Option<f64>, &str),
) -> Res<CheckResult> {
    ev.named(doc, body, "check volume")?;
    let (at_least, at_most, unit) = bounds;
    let per_unit = units::convert(1.0, &doc.unit, unit).ok_or_else(|| {
        Failure::new(FailureCode::UnitMismatch, format!("{unit:?} is not a length unit"))
            .with(json!({ "unit": unit }))
    })?;
    if at_least.is_none() && at_most.is_none() {
        return Err(Failure::new(
            FailureCode::MalformedRequest,
            "check volume needs at_least, at_most or both",
        ));
    }
    let (measured, method) = match facts.kernel_volume {
        Some(exact) => (exact, "kernel"),
        None => (facts.mesh.volume, "tessellation"),
    };
    let measured = measured * per_unit.powi(3);
    let passed =
        at_least.is_none_or(|lo| measured >= lo) && at_most.is_none_or(|hi| measured <= hi);
    Ok(CheckResult {
        kind: "volume".into(),
        passed,
        message: format!(
            "{body} has volume {measured:.6} {unit}^3; required at least {} and at most {}",
            at_least.map_or("-".to_string(), |v| v.to_string()),
            at_most.map_or("-".to_string(), |v| v.to_string())
        ),
        evidence: json!({
            "entities": [body], "measured": measured, "unit": format!("{unit}^3"),
            "method": method, "at_least": at_least, "at_most": at_most,
        }),
    })
}

fn valid_solid(doc: &Document, ev: &Evaluation, facts: &BodyFacts, body: &str) -> Res<CheckResult> {
    let (_, out) = ev.named(doc, body, "check valid_solid")?;
    if !matches!(out, OutputVal::Bodies(1)) {
        return Err(Failure::new(
            FailureCode::UnsupportedOperation,
            format!("{body:?} is not a single body"),
        ));
    }
    let m = &facts.mesh;
    let passed = facts.solids == 1 && facts.kernel_valid && m.watertight && m.volume > 0.0;
    let message = if passed {
        format!("{body} is one closed solid")
    } else {
        format!("{body} is not a valid closed solid")
    };
    Ok(CheckResult {
        kind: "valid_solid".into(),
        passed,
        message,
        evidence: json!({
            "entities": [body], "solids": facts.solids, "kernel_valid": facts.kernel_valid,
            "kernel_volume": facts.kernel_volume,
            "tessellation": {
                "watertight": m.watertight, "open_edges": m.open_edges,
                "non_manifold_edges": m.non_manifold_edges, "triangles": m.triangles,
            },
            // The exact figure where the kernel gives one; the tessellation's otherwise.
            "volume": match facts.kernel_volume {
                Some(exact) => {
                    json!({ "value": exact, "unit": format!("{}^3", doc.unit), "method": "kernel" })
                }
                None => json!({
                    "value": m.volume, "unit": format!("{}^3", doc.unit),
                    "method": "tessellation", "chord_tolerance": CHORD_TOLERANCE,
                }),
            },
            "tessellation_volume": m.volume,
        }),
    })
}

/// `names` is (hole pattern, boundary profile). `at_least` is in document units.
fn min_hole_edge_clearance(
    doc: &Document,
    ev: &Evaluation,
    facts: &BodyFacts,
    names: (&str, &str),
    at_least: f64,
) -> Res<CheckResult> {
    let (pattern, boundary) = names;
    let who = "check min_hole_edge_clearance";
    let tol = doc.tolerance.linear;
    let unsupported = |name: &str, what: &str| {
        Failure::new(FailureCode::UnsupportedOperation, format!("{name:?} is not {what}"))
            .with(json!({ "name": name }))
    };
    let (pattern_ref, _) = ev.named(doc, pattern, who)?;
    let set =
        ev.holes.get(&pattern_ref.feature).ok_or_else(|| unsupported(pattern, "a hole pattern"))?;
    let (boundary_ref, OutputVal::Profile(profile)) = ev.named(doc, boundary, who)? else {
        return Err(unsupported(boundary, "a profile"));
    };
    let arcs = ev.arcs_of(&boundary_ref);
    // Say which check could not find its entities, and the usual reason.
    let in_check = |mut f: Failure| {
        f.message = format!(
            "{who}: {} (this check measures to the edges of the outline as sketched; \
             an edge that a later feature rounds, trims or splits cannot be measured to)",
            f.message
        );
        f
    };
    let holes = measure::match_holes(facts, pattern, set, tol).map_err(in_check)?;
    let segs = measure::match_boundary(facts, boundary, &profile, &arcs, tol).map_err(in_check)?;
    let outline = crate::profile::polyline(&profile, &arcs, OUTLINE_PIECES_PER_TURN);
    let c = measure::clearance(&holes, &segs, &outline);
    assert_eq!(c.per_edge.len(), segs.len());

    let hole = format!("{pattern}[{}]", c.hole);
    let edge = format!("{boundary}.edge[{}]", c.edge);
    let per_edge: Vec<Value> = c
        .per_edge
        .iter()
        .zip(&segs)
        .enumerate()
        .map(|(j, (d, seg))| {
            json!({ "entity": format!("{boundary}.edge[{j}]"), "segment": seg, "clearance": d })
        })
        .collect();
    Ok(CheckResult {
        kind: "min_hole_edge_clearance".into(),
        passed: c.min >= at_least - tol,
        message: format!(
            "minimum rim-to-edge clearance is {:.6} {unit} between {hole} and {edge}; \
             required at least {at_least} {unit}",
            c.min,
            unit = doc.unit
        ),
        evidence: json!({
            "entities": [hole, edge], "measured": c.min, "at_least": at_least, "unit": doc.unit,
            "tolerance": tol, "measured_from": "hole rim to boundary edge, on kernel B-rep edges",
            "per_edge": per_edge, "holes": holes,
        }),
    })
}
