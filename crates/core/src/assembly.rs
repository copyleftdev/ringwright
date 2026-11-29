//! Assemblies: committed parts put together and checked against each other.
//!
//! An assembly names parts by document and revision, says where each is put,
//! and asks what must hold between them: that they do not overlap, and how
//! near they come. Nothing is stored. Every part is rebuilt from its
//! revision, so the answer is about what the kernel builds, as a document's
//! own checks are.

use crate::engine::{Engine, CHORD_TOLERANCE};
use crate::eval::evaluate;
use crate::fit::{self, Placement, Solid};
use crate::geom_api::{EdgeSample, Mesh};
use crate::limits;
use crate::schema::{Axis, Bounds, CheckResult, Failure, FailureCode, Res, SCHEMA_VERSION};
use crate::units;
use crate::view::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;

type V3 = [f64; 3];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assembly {
    pub schema_version: u32,
    pub name: String,
    /// The length unit of every `move` and of the report.
    pub unit: String,
    pub parts: Vec<Part>,
    #[serde(default)]
    pub checks: Vec<AssemblyCheck>,
}

/// One part: a document at a revision, turned and then moved into place.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub name: String,
    pub document: String,
    /// The head when not given; the report says which it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default)]
    pub turns: Vec<Turn>,
    #[serde(default, rename = "move")]
    pub by: V3,
}

/// A turn about an axis of the assembly's frame, through its origin.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Turn {
    pub about: Axis,
    pub degrees: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AssemblyCheck {
    /// How deep one part's surface is inside another: between two named
    /// parts, or every pair when none are named. With no bound given the
    /// depth must be 0. `depth_at_least` asks that they do overlap, as a
    /// latch must when it is pulled.
    Interference {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        between: Option<[String; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        depth_at_most: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        depth_at_least: Option<f64>,
        /// Only overlap inside this box is asked about.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        within: Option<Region>,
        /// Overlap inside any of these boxes is counted apart and does not
        /// fail the check: a sprung latch is meant to press on what it rides.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ignoring: Vec<Region>,
        /// A point inside by no more than this is touching, not overlapping.
        /// When not given it is the report's `touching_within`. A caller that
        /// stands its parts a hair apart can ask for less, down to 0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        touching_within: Option<f64>,
        unit: String,
    },
    /// The least distance between two parts' surfaces.
    Clearance {
        between: [String; 2],
        #[serde(flatten)]
        bounds: Bounds,
        unit: String,
    },
}

/// A box in the assembly's frame, in the unit of the check that names it.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Region {
    pub min: V3,
    pub max: V3,
}

impl Region {
    fn holds(&self, p: V3) -> bool {
        (0..3).all(|k| self.min[k] <= p[k] && p[k] <= self.max[k])
    }
    /// The same box in the assembly's unit, `per` of which make one of the check's.
    fn scaled(&self, per: f64) -> Region {
        Region { min: self.min.map(|v| v / per), max: self.max.map(|v| v / per) }
    }
}

/// Most boxes one check leaves out.
pub const REGIONS_MAX: usize = 16;

pub const ASSEMBLY_CHECKS: &[&str] = &["interference", "clearance"];

/// A part as it was placed.
#[derive(Debug, Clone, Serialize)]
pub struct PlacedPart {
    pub name: String,
    pub document: String,
    pub revision: String,
    pub document_digest: String,
    pub min: V3,
    pub max: V3,
    pub triangles: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct AssemblyReport {
    pub name: String,
    pub unit: String,
    pub parts: Vec<PlacedPart>,
    /// Surfaces nearer than this are touching, not overlapping: the parts'
    /// tolerance and the flatness of two tessellated curves.
    pub touching_within: f64,
    pub checks: Vec<CheckResult>,
    pub checks_passed: bool,
    /// Every part in place, to draw.
    #[serde(skip)]
    pub scene: Scene,
}

/// What a document builds, in its own unit.
struct Built {
    revision: String,
    digest: String,
    unit: String,
    tolerance: f64,
    mesh: Mesh,
    edges: Vec<EdgeSample>,
}

/// A part in place and ready to measure.
struct Placed {
    solid: Solid,
    about: PlacedPart,
}

fn bad(code: FailureCode, message: String, details: Value) -> Failure {
    Failure::new(code, message).with(details)
}

fn length_scale(from: &str, to: &str) -> Res<f64> {
    units::convert(1.0, from, to).ok_or_else(|| {
        bad(
            FailureCode::UnitMismatch,
            format!("cannot convert {from:?} to {to:?}"),
            json!({ "unit": to, "supported": units::LENGTH_UNITS }),
        )
    })
}

fn check_shape(a: &Assembly) -> Res<()> {
    if a.schema_version != SCHEMA_VERSION {
        return Err(bad(
            FailureCode::UnsupportedSchemaVersion,
            format!("schema version {} is not supported", a.schema_version),
            json!({ "supported": [SCHEMA_VERSION] }),
        ));
    }
    limits::check("assembly name bytes", a.name.len(), limits::NAME_BYTES_MAX)?;
    limits::check("parts", a.parts.len(), limits::ASSEMBLY_PARTS_MAX)?;
    limits::check("checks", a.checks.len(), limits::CHECKS_MAX)?;
    length_scale("mm", &a.unit)?;
    for (i, part) in a.parts.iter().enumerate() {
        limits::check("part name bytes", part.name.len(), limits::NAME_BYTES_MAX)?;
        if part.name.is_empty() || a.parts[..i].iter().any(|p| p.name == part.name) {
            return Err(bad(
                FailureCode::AlreadyExists,
                format!("part name {:?} is empty or used twice", part.name),
                json!({ "part": part.name }),
            ));
        }
        let numbers = part.by.iter().chain(part.turns.iter().map(|t| &t.degrees));
        if numbers.clone().any(|v| !v.is_finite() || v.abs() > limits::COORDINATE_ABS_MAX) {
            return Err(bad(
                FailureCode::InvalidValue,
                format!("part {:?}: a move or a turn is not a usable number", part.name),
                json!({ "part": part.name }),
            ));
        }
    }
    Ok(())
}

impl Engine<'_> {
    fn built(&self, part: &Part) -> Res<Built> {
        let revision = match &part.revision {
            Some(id) => id.clone(),
            None => self.store.head(&part.document)?,
        };
        let rec = self.store.revision(&part.document, &revision)?;
        let ev = evaluate(&rec.document)?;
        let (resp, facts) = self.build(&rec.document, &ev, None, &[])?;
        if !(facts.solids == 1 && facts.mesh.watertight && facts.mesh.volume > 0.0) {
            return Err(bad(
                FailureCode::InvalidGeometry,
                format!(
                    "part {:?}: {} {revision} is not one closed solid, so it has no inside",
                    part.name, part.document
                ),
                json!({ "part": part.name, "solids": facts.solids, "mesh": facts.mesh }),
            ));
        }
        Ok(Built {
            revision,
            digest: rec.document_digest,
            unit: rec.document.unit.clone(),
            tolerance: rec.document.tolerance.linear,
            mesh: resp.mesh,
            edges: resp.edges,
        })
    }

    /// Puts the parts together and runs the checks. Parts that name the same
    /// document and revision are built once.
    pub fn assemble(&self, a: &Assembly) -> Res<AssemblyReport> {
        check_shape(a)?;
        let mut builds: HashMap<(String, Option<String>), Built> = HashMap::new();
        let mut placed = Vec::with_capacity(a.parts.len());
        let mut scene = Scene { title: a.name.clone(), ..Scene::default() };
        let mut touching: f64 = 0.0;
        for part in &a.parts {
            let key = (part.document.clone(), part.revision.clone());
            if !builds.contains_key(&key) {
                builds.insert(key.clone(), self.built(part)?);
            }
            let Some(built) = builds.get(&key) else { continue };
            let scale = length_scale(&built.unit, &a.unit)?;
            touching = touching.max((built.tolerance + 2.0 * CHORD_TOLERANCE) * scale);
            let turns = part.turns.iter().map(|t| fit::turn(t.about.index(), t.degrees)).collect();
            let at = Placement { scale, turns, by: part.by };
            let mesh = at.mesh(&built.mesh);
            add_to_scene(&mut scene, &mesh, &built.edges, &at)?;
            let solid = Solid::new(&mesh);
            let (min, max) = solid.bounds();
            let about = PlacedPart {
                name: part.name.clone(),
                document: part.document.clone(),
                revision: built.revision.clone(),
                document_digest: built.digest.clone(),
                min,
                max,
                triangles: mesh.triangles.len(),
            };
            placed.push(Placed { solid, about });
        }
        let checks: Vec<CheckResult> =
            a.checks.iter().map(|c| run(c, &placed, a, touching)).collect::<Res<_>>()?;
        Ok(AssemblyReport {
            name: a.name.clone(),
            unit: a.unit.clone(),
            parts: placed.into_iter().map(|p| p.about).collect(),
            touching_within: touching,
            checks_passed: checks.iter().all(|c| c.passed),
            checks,
            scene,
        })
    }
}

/// Single precision is all a viewer draws with.
#[allow(clippy::cast_possible_truncation)]
fn narrow(p: V3) -> [f32; 3] {
    [p[0] as f32, p[1] as f32, p[2] as f32]
}

fn add_to_scene(scene: &mut Scene, mesh: &Mesh, edges: &[EdgeSample], at: &Placement) -> Res<()> {
    let first = u32::try_from(scene.positions.len()).map_err(Failure::internal)?;
    limits::check(
        "assembly triangles",
        scene.triangles.len() + mesh.triangles.len(),
        limits::MESH_TRIANGLES_MAX,
    )?;
    scene.positions.extend(mesh.positions.iter().map(|p| narrow(*p)));
    scene.triangles.extend(mesh.triangles.iter().map(|t| t.map(|i| i + first)));
    scene
        .edges
        .extend(edges.iter().map(|e| e.points.iter().map(|p| narrow(at.point(*p))).collect()));
    Ok(())
}

fn part<'a>(placed: &'a [Placed], name: &str) -> Res<&'a Placed> {
    placed.iter().find(|p| p.about.name == name).ok_or_else(|| {
        let known: Vec<&str> = placed.iter().map(|p| p.about.name.as_str()).collect();
        bad(
            FailureCode::UnknownReference,
            format!("the assembly has no part {name:?}"),
            json!({ "part": name, "known": known }),
        )
    })
}

fn run(check: &AssemblyCheck, placed: &[Placed], a: &Assembly, touching: f64) -> Res<CheckResult> {
    match check {
        AssemblyCheck::Interference {
            between,
            depth_at_most,
            depth_at_least,
            within,
            ignoring,
            touching_within,
            unit,
        } => {
            let scale = length_scale(&a.unit, unit)?;
            let touching = match touching_within {
                Some(given) if given.is_finite() && *given >= 0.0 => given / scale,
                Some(given) => {
                    return Err(bad(
                        FailureCode::InvalidValue,
                        "check interference: touching_within is not negative".into(),
                        json!({ "touching_within": given }),
                    ))
                }
                None => touching,
            };
            limits::check("regions", ignoring.len(), REGIONS_MAX)?;
            // With no bound given, the parts must not overlap at all.
            let bounds = match (depth_at_least, depth_at_most) {
                (None, None) => Bounds { at_least: None, at_most: Some(0.0) },
                (lo, hi) => Bounds { at_least: *lo, at_most: *hi },
            };
            let place = Place {
                within: within.map(|r| r.scaled(scale)),
                ignoring: ignoring.iter().map(|r| r.scaled(scale)).collect(),
            };
            let pairs: Vec<(&Placed, &Placed)> = match between {
                Some([x, y]) => vec![(part(placed, x)?, part(placed, y)?)],
                None => (0..placed.len())
                    .flat_map(|i| (i + 1..placed.len()).map(move |j| (&placed[i], &placed[j])))
                    .collect(),
            };
            limits::check("pairs of parts", pairs.len(), limits::ASSEMBLY_PAIRS_MAX)?;
            Ok(interference(&pairs, &place, (&bounds, unit, scale), touching))
        }
        AssemblyCheck::Clearance { between: [x, y], bounds, unit } => {
            if bounds.is_empty() {
                return Err(Failure::new(
                    FailureCode::MalformedRequest,
                    "check clearance needs at_least, at_most or both",
                ));
            }
            let scale = length_scale(&a.unit, unit)?;
            Ok(clearance((part(placed, x)?, part(placed, y)?), bounds, (unit, scale), touching))
        }
    }
}

/// Where an interference check looks, in the assembly's unit.
struct Place {
    within: Option<Region>,
    ignoring: Vec<Region>,
}

impl Place {
    fn counts(&self, p: V3) -> fit::Counts {
        if self.within.is_some_and(|r| !r.holds(p)) {
            fit::Counts::No
        } else if self.ignoring.iter().any(|r| r.holds(p)) {
            fit::Counts::Ignored
        } else {
            fit::Counts::Yes
        }
    }
}

/// Passes when the deepest overlap of any pair is within the bounds.
fn interference(
    pairs: &[(&Placed, &Placed)],
    place: &Place,
    limit: (&Bounds, &str, f64),
    touching: f64,
) -> CheckResult {
    let (bounds, unit, scale) = limit;
    let mut overlapping = Vec::new();
    let (mut deepest, mut spacing) = (0.0_f64, 0.0_f64);
    let (mut measured, mut ignored) = (0_usize, 0_usize);
    for (a, b) in pairs {
        // Parts whose boxes are apart cannot overlap and are not measured.
        if !a.solid.near(&b.solid, 0.0) {
            continue;
        }
        measured += 1;
        let found = fit::overlap(&a.solid, &b.solid, touching, &|p| place.counts(p));
        spacing = spacing.max(found.spacing);
        ignored += found.ignored;
        if found.points > 0 || found.ignored > 0 {
            deepest = deepest.max(found.depth);
            overlapping.push(json!({
                "parts": [a.about.name, b.about.name], "depth": found.depth * scale,
                "at": found.at.map(|p| p.map(|v| v * scale)), "points_inside": found.points,
                "points_ignored": found.ignored,
            }));
        }
    }
    let depth = deepest * scale;
    let counted = overlapping.iter().filter(|o| o["points_inside"] != 0).count();
    CheckResult {
        kind: "interference".into(),
        passed: bounds.admit(depth, 0.0),
        message: format!(
            "{counted} of {} pair(s) of parts overlap, the deepest by {depth:.6} {unit}; {}",
            pairs.len(),
            bounds.describe()
        ),
        evidence: json!({
            "measured": depth, "depth_at_least": bounds.at_least,
            "depth_at_most": bounds.at_most, "unit": unit,
            "pairs": pairs.len(), "pairs_with_boxes_meeting": measured,
            "overlapping": overlapping, "points_ignored": ignored,
            "touching_within": touching * scale, "sample_spacing": spacing * scale,
            "measured_from": "the corners of each part and points spread over its surface \
                              that are inside the other",
            "limits": "depth is how far the deepest such point is from the other part's \
                       surface. A point inside by no more than touching_within is touching. \
                       Points are spread only where each part reaches the other's box, so \
                       a small meeting place is sampled finely; an overlap smaller across \
                       than sample_spacing that holds no corner can still be missed",
        }),
    }
}

/// Passes when the least distance between two parts is within the bounds.
fn clearance(
    pair: (&Placed, &Placed),
    bounds: &Bounds,
    unit: (&str, f64),
    touching: f64,
) -> CheckResult {
    let ((a, b), (unit, scale)) = (pair, unit);
    let over = fit::overlap(&a.solid, &b.solid, touching, &|_| fit::Counts::Yes);
    let found = fit::gap(&a.solid, &b.solid, touching);
    let overlapping = over.points > 0;
    let measured = if overlapping { 0.0 } else { found.distance * scale };
    CheckResult {
        kind: "clearance".into(),
        passed: !overlapping && bounds.admit(measured, touching * scale),
        message: format!(
            "{} and {} come within {measured:.6} {unit}{}; {}",
            a.about.name,
            b.about.name,
            if overlapping { " (they overlap)" } else { "" },
            bounds.describe()
        ),
        evidence: json!({
            "parts": [a.about.name, b.about.name], "measured": measured, "unit": unit,
            "at_least": bounds.at_least, "at_most": bounds.at_most,
            "at": found.at.map(|p| p.map(|v| v * scale)), "overlapping": overlapping,
            "overlap_depth": over.depth * scale, "tolerance": touching * scale,
            "sample_spacing": found.spacing * scale,
            "measured_from": "the corners of each part and points spread over its surface, \
                              to the nearest point of the other's surface",
            "limits": "exact between flat faces and from a corner; where two edges pass \
                       each other between points the true gap can be smaller, by less than \
                       sample_spacing. Parts that overlap have no clearance and fail",
        }),
    }
}
