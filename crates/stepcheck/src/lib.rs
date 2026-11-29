//! Independent second reader for STEP (ISO 10303-21) exports.
//!
//! This crate deliberately shares no code with the Ringwright engine or with any
//! geometry kernel. It parses the exchange file itself and derives units, extents,
//! through-holes and volume directly from the B-rep entities, so that an export can
//! be checked by something other than the code that wrote it.
//!
//! Supported geometry: planes; cylinders, cones, spheres and tori; a B-spline curve
//! swept about an axis, and a surface a fixed distance off one; (rational) B-spline
//! surfaces; lines, circles, ellipses and (rational) B-spline curves. Anything else
//! is reported as `Unsupported` rather than guessed at.

mod geometry;
mod parse;
mod pcurve;
mod project;
mod recognize;
mod revolved;
mod trimmed;

pub use parse::{Instance, StepFile, Val};

use geometry::{Surface, V3};
use serde::Serialize;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum StepError {
    Parse(String),
    Missing(String),
    Unsupported(String),
}

impl fmt::Display for StepError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StepError::Parse(m) => write!(f, "parse error: {m}"),
            StepError::Missing(m) => write!(f, "missing entity: {m}"),
            StepError::Unsupported(m) => write!(f, "unsupported: {m}"),
        }
    }
}

impl std::error::Error for StepError {}

pub(crate) type Res<T> = Result<T, StepError>;

#[derive(Debug, Clone, Serialize)]
pub struct Hole {
    /// A point on the hole axis (centre of one rim).
    pub axis_point: [f64; 3],
    pub axis_dir: [f64; 3],
    pub diameter: f64,
    /// Distance between the two rims. `None` when only one rim was found.
    pub length: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StepReport {
    pub file_schema: Vec<String>,
    /// "mm", "cm", "m" or "in".
    pub length_unit: String,
    pub solids: usize,
    pub faces: usize,
    pub bbox_min: [f64; 3],
    pub bbox_max: [f64; 3],
    pub volume: f64,
    pub holes: Vec<Hole>,
    pub surface_kinds: Vec<(String, usize)>,
}

/// Samples per full turn of an analytic circle and per knot span of a spline.
/// Loop areas are integrated over these polylines, so this bounds the area error
/// of a circular loop at roughly (2*pi/N)^2/6 relative.
const CIRCLE_SEGMENTS: usize = 4096;
const SPAN_SEGMENTS: usize = 1024;

pub fn read(text: &str) -> Res<StepReport> {
    let file = parse::parse(text)?;
    let model = geometry::Model::new(&file);

    let length_unit = length_unit(&file)?;

    let breps: Vec<u64> = file.ids_with("MANIFOLD_SOLID_BREP");
    if breps.is_empty() {
        return Err(StepError::Missing("MANIFOLD_SOLID_BREP".into()));
    }

    let mut volume = 0.0;
    let mut faces = 0usize;
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut rims: Vec<Rim> = Vec::new();
    let mut kinds: std::collections::BTreeMap<String, usize> = Default::default();

    for brep in &breps {
        let shell = file.arg_ref(*brep, "MANIFOLD_SOLID_BREP", 1)?;
        let shell_inst = file.get(shell)?;
        let face_ids = shell_inst
            .part("CLOSED_SHELL")
            .ok_or_else(|| {
                StepError::Unsupported("solid outer shell is not a CLOSED_SHELL".into())
            })?
            .get(1)
            .and_then(Val::as_refs)
            .ok_or_else(|| StepError::Parse("CLOSED_SHELL face list".into()))?;
        for fid in face_ids {
            faces += 1;
            let face = model.face(fid)?;
            for l in &face.loops {
                for p in l {
                    for k in 0..3 {
                        lo[k] = lo[k].min(p[k]);
                        hi[k] = hi[k].max(p[k]);
                    }
                }
            }
            *kinds.entry(face.surface.kind().to_string()).or_default() += 1;
            volume += face_flux(&face, &mut rims)? / 3.0;
        }
    }

    // A report is only returned for numbers that can be compared.
    if !volume.is_finite() || !lo.iter().chain(&hi).all(|c| c.is_finite()) {
        return Err(StepError::Parse("the solid's extents or volume are not finite".into()));
    }
    assert!(faces > 0, "finite extents imply at least one face");
    Ok(StepReport {
        file_schema: file.schema.clone(),
        length_unit,
        solids: breps.len(),
        faces,
        bbox_min: lo,
        bbox_max: hi,
        volume,
        holes: pair_rims(&rims),
        surface_kinds: kinds.into_iter().collect(),
    })
}

/// The length unit one `LENGTH_UNIT` instance declares.
fn unit_name(inst: &Instance) -> Res<String> {
    if let Some(si) = inst.part("SI_UNIT") {
        let word = |i: usize| match si.get(i) {
            Some(Val::Enum(e)) => e.as_str(),
            _ => "",
        };
        return match (word(0), word(1)) {
            ("MILLI", "METRE") => Ok("mm".into()),
            ("CENTI", "METRE") => Ok("cm".into()),
            ("", "METRE") => Ok("m".into()),
            (prefix, name) => {
                Err(StepError::Unsupported(format!("SI length unit {prefix} {name}")))
            }
        };
    }
    let Some(conversion) = inst.part("CONVERSION_BASED_UNIT") else {
        return Err(StepError::Unsupported(
            "length unit that is neither SI nor conversion based".into(),
        ));
    };
    let name = match conversion.first() {
        Some(Val::Str(s)) => s.to_ascii_uppercase(),
        other => {
            return Err(StepError::Unsupported(format!("conversion based length unit {other:?}")))
        }
    };
    match name.as_str() {
        "INCH" => Ok("in".into()),
        "MILLIMETRE" | "MILLIMETER" | "MM" => Ok("mm".into()),
        "CENTIMETRE" | "CENTIMETER" | "CM" => Ok("cm".into()),
        "METRE" | "METER" | "M" => Ok("m".into()),
        other => Err(StepError::Unsupported(format!("conversion based length unit {other:?}"))),
    }
}

fn length_unit(file: &StepFile) -> Res<String> {
    let mut declared = geometry::solid_units(file, "LENGTH_UNIT");
    if declared.is_empty() {
        // No representation context to go by: every length unit in the file must agree.
        declared = file.data.values().filter(|i| i.part("LENGTH_UNIT").is_some()).collect();
    }
    let mut found: Vec<String> = Vec::new();
    for inst in declared {
        let unit = unit_name(inst)?;
        if !found.contains(&unit) {
            found.push(unit);
        }
    }
    found.sort();
    match found.as_slice() {
        [] => Err(StepError::Missing("LENGTH_UNIT".into())),
        [one] => Ok(one.clone()),
        _ => Err(StepError::Unsupported(format!("mixed length units {found:?}"))),
    }
}

struct Rim {
    center: V3,
    normal: V3,
    radius: f64,
}

/// Integral of x . n_outward over one face. Circular inner loops of planar faces
/// are recorded as hole rims.
fn face_flux(face: &geometry::Face, rims: &mut Vec<Rim>) -> Res<f64> {
    let sign = if face.same_sense { 1.0 } else { -1.0 };
    match &face.surface {
        Surface::Plane { z } => plane_flux(face, *z, sign, rims),
        Surface::Revolved { frame, kind } => {
            // STEP orients a bound about the face normal. `revolved::flux`
            // wants it about the surface normal, which is the opposite way
            // round when the face does not have the surface's sense.
            let mut loops = face.loops.clone();
            if !face.same_sense {
                loops.iter_mut().for_each(|l| l.reverse());
            }
            revolved::flux(*frame, *kind, &loops).map(|f| sign * f)
        }
        Surface::Swept { frame, meridian } => {
            // As for the closed forms above: bounds about the surface's own normal.
            let mut loops = face.loops.clone();
            if !face.same_sense {
                loops.iter_mut().for_each(|l| l.reverse());
            }
            revolved::flux_swept(*frame, meridian, &loops).map(|f| sign * f)
        }
        Surface::Nurbs(s) => nurbs_flux(face, s).map(|f| sign * f),
    }
}

/// A planar face: its signed distance from the origin times its area. The
/// bound with the largest area is the outer one; the rest are holes.
fn plane_flux(face: &geometry::Face, z: V3, sign: f64, rims: &mut Vec<Rim>) -> Res<f64> {
    let n = geometry::scale(z, sign);
    let areas: Vec<f64> =
        face.loops.iter().map(|l| geometry::dot(geometry::area_vector(l), n).abs()).collect();
    let no_bounds = || StepError::Parse("planar face without a usable bound".into());
    let (outer, outer_area) = areas
        .iter()
        .copied()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .ok_or_else(no_bounds)?;
    let mut area = outer_area;
    for (i, (inner, inner_area)) in face.loops.iter().zip(&areas).enumerate() {
        if i == outer {
            continue;
        }
        area -= inner_area;
        if let Some((center, radius)) = geometry::fit_circle(inner) {
            rims.push(Rim { center, normal: z, radius });
        }
    }
    let on_plane = face.loops.get(outer).and_then(|l| l.first()).ok_or_else(no_bounds)?;
    Ok(geometry::dot(*on_plane, n) * area)
}

/// A B-spline face: trimmed, where the file gives its bounds in the parameter
/// plane, and otherwise only when it uses its whole parameter domain.
fn nurbs_flux(face: &geometry::Face, s: &geometry::NurbsSurface) -> Res<f64> {
    if let Some(bounds) = &face.spline.loops {
        // Bounds are oriented about the face normal; the integral wants them
        // about the surface normal.
        let mut loops = bounds.clone();
        if !face.same_sense {
            loops.iter_mut().for_each(|l| l.reverse());
        }
        if !face.spline.transposed {
            return Ok(trimmed::flux(s, &loops, face.spline.periodic));
        }
        // Turning the surface over reverses both its normal and the way the
        // bounds run in its parameter plane, so the flux comes out the same.
        return Ok(trimmed::flux(&s.transposed()?, &loops, face.spline.periodic));
    }
    // Without bounds in the parameter plane, only a face that uses its whole
    // surface can be integrated.
    let why = face.spline.note.as_deref().map(|n| format!(" ({n})")).unwrap_or_default();
    let [bound] = face.loops.as_slice() else {
        return Err(StepError::Unsupported(format!("B-spline face with several bounds{why}")));
    };
    let (u0, u1) = s.u_range();
    let (v0, v1) = s.v_range();
    let scale = bound.iter().flatten().fold(1.0f64, |m, c| m.max(c.abs()));
    for (u, v) in [(u0, v0), (u1, v0), (u0, v1), (u1, v1)] {
        let corner = s.eval(u, v).0;
        if !bound.iter().any(|p| geometry::norm(geometry::sub(*p, corner)) < 1e-6 * scale) {
            return Err(StepError::Unsupported(format!(
                "B-spline face trimmed inside its surface domain{why}"
            )));
        }
    }
    Ok(s.flux())
}

fn pair_rims(rims: &[Rim]) -> Vec<Hole> {
    let mut used = vec![false; rims.len()];
    let mut holes = Vec::new();
    for i in 0..rims.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let a = &rims[i];
        let tol = 1e-6 * (1.0 + a.radius);
        let mut length = None;
        for j in i + 1..rims.len() {
            if used[j] {
                continue;
            }
            let b = &rims[j];
            let d = geometry::sub(b.center, a.center);
            let along = geometry::dot(d, a.normal);
            let off = geometry::norm(geometry::sub(d, geometry::scale(a.normal, along)));
            let parallel = geometry::norm(geometry::cross(a.normal, b.normal)) < 1e-9;
            if parallel && off < tol && (a.radius - b.radius).abs() < tol {
                used[j] = true;
                length = Some(along.abs());
                break;
            }
        }
        holes.push(Hole {
            axis_point: a.center,
            axis_dir: a.normal,
            diameter: 2.0 * a.radius,
            length,
        });
    }
    holes
}

pub(crate) fn sample_counts() -> (usize, usize) {
    (CIRCLE_SEGMENTS, SPAN_SEGMENTS)
}

/// What a STEP file contains, from the parser alone: no geometry is evaluated.
#[derive(Debug, Clone, Serialize)]
pub struct Inventory {
    pub file_schema: Vec<String>,
    pub instances: usize,
    pub entity_kinds: usize,
    /// The most common entity names with their counts, most common first.
    pub top_entities: Vec<(String, usize)>,
    pub solids: usize,
    pub faces: usize,
    /// Product and manufacturing information the file carries.
    pub pmi: Pmi,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Pmi {
    /// Instances with a part whose name ends in `_TOLERANCE`.
    pub tolerances: usize,
    pub datums: usize,
    pub datum_features: usize,
    /// `DIMENSIONAL_SIZE`, `DIMENSIONAL_LOCATION` and their angular forms.
    pub dimensions: usize,
    /// Graphical annotations: instances with a part containing `ANNOTATION_OCCURRENCE`.
    pub annotations: usize,
    /// Parts of the geometry given as tessellation, not as exact B-rep.
    pub tessellated_solids: usize,
}

const TOP_ENTITIES: usize = 12;

/// Counts what is in a STEP file without evaluating any of it.
pub fn inventory(text: &str) -> Res<Inventory> {
    let file = parse::parse(text)?;
    let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
    let mut pmi = Pmi::default();
    for inst in file.data.values() {
        let has = |test: &dyn Fn(&str) -> bool| inst.parts.iter().any(|(name, _)| test(name));
        for (name, _) in &inst.parts {
            *counts.entry(name.as_str()).or_default() += 1;
        }
        pmi.tolerances += usize::from(has(&|n| n.ends_with("_TOLERANCE")));
        pmi.datums += usize::from(has(&|n| n == "DATUM"));
        pmi.datum_features += usize::from(has(&|n| n == "DATUM_FEATURE"));
        pmi.dimensions += usize::from(has(&|n| {
            matches!(
                n,
                "DIMENSIONAL_SIZE" | "DIMENSIONAL_LOCATION" | "ANGULAR_SIZE" | "ANGULAR_LOCATION"
            )
        }));
        pmi.annotations += usize::from(has(&|n| n.contains("ANNOTATION_OCCURRENCE")));
        pmi.tessellated_solids +=
            usize::from(has(&|n| n == "TESSELLATED_SOLID" || n == "TESSELLATED_SHELL"));
    }
    let count = |name: &str| counts.get(name).copied().unwrap_or(0);
    let (solids, faces) = (count("MANIFOLD_SOLID_BREP"), count("ADVANCED_FACE"));
    let mut top: Vec<(String, usize)> = counts.iter().map(|(n, c)| (n.to_string(), *c)).collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top.truncate(TOP_ENTITIES);
    Ok(Inventory {
        file_schema: file.schema.clone(),
        instances: file.data.len(),
        entity_kinds: counts.len(),
        top_entities: top,
        solids,
        faces,
        pmi,
    })
}

/// The FILE_SCHEMA entries of an exchange file, or empty if it does not parse.
pub fn parse_schema(text: &str) -> Vec<String> {
    parse::parse(text).map(|f| f.schema).unwrap_or_default()
}
