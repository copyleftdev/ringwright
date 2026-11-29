//! Native document model. A document is rebuilt from this data alone.

use crate::geom_api::{FaceName, SweepAxis, SweepMode};
use crate::limits;
use crate::schema::{Failure, FailureCode, Res, SCHEMA_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Tolerance {
    /// Linear tolerance in document units.
    pub linear: f64,
    /// Angular tolerance in radians.
    pub angular: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Parameter {
    /// Driving value. Exactly one of `value` and `expr` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    /// Expression over other parameters; such a parameter is derived, not editable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expr: Option<String>,
    pub unit: String,
    /// Exclusive lower bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub greater_than: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// A number or a parameter expression.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Scalar {
    Num(f64),
    Expr(String),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Select {
    #[default]
    All,
    Index(usize),
    /// The entity nearest to a point: a face by its centroid, a sketch point
    /// by its position. Two entities equally near are both selected, so the
    /// reference stays ambiguous instead of picking one arbitrarily.
    Nearest([f64; 3]),
}

/// How many entities a reference may resolve to.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Expect {
    /// Written as a bare number.
    Exactly(usize),
    /// Written as `{"at_least": n}`: the consumer means every match, for
    /// example a coating that covers all faces descended from one surface.
    AtLeast { at_least: usize },
}

impl Expect {
    pub fn admits(&self, found: usize) -> bool {
        match self {
            Expect::Exactly(n) => found == *n,
            Expect::AtLeast { at_least } => found >= *at_least,
        }
    }
    /// The smallest admissible count.
    pub fn least(&self) -> usize {
        match self {
            Expect::Exactly(n) => *n,
            Expect::AtLeast { at_least } => *at_least,
        }
    }
}

/// A reference to something another feature produces: the producing feature,
/// the output role, a selection rule and the number of entities expected.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub feature: String,
    pub role: String,
    #[serde(default)]
    pub select: Select,
    pub expect: Expect,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "c", rename_all = "snake_case", deny_unknown_fields)]
pub enum Constraint {
    Fix {
        p: String,
        at: [f64; 2],
    },
    Horizontal {
        a: String,
        b: String,
    },
    Vertical {
        a: String,
        b: String,
    },
    /// Signed: b.x - a.x = value.
    DistanceX {
        a: String,
        b: String,
        value: Scalar,
    },
    /// Signed: b.y - a.y = value.
    DistanceY {
        a: String,
        b: String,
        value: Scalar,
    },
    /// Unsigned point-to-point distance.
    Distance {
        a: String,
        b: String,
        value: Scalar,
    },
    /// `at` is the midpoint of a and b.
    Midpoint {
        a: String,
        b: String,
        at: String,
    },
    /// The radius of an arc: the distance from its centre to one of its ends.
    Radius {
        center: String,
        at: String,
        value: Scalar,
    },
    /// |ab| = |uv|.
    EqualDistance {
        a: String,
        b: String,
        u: String,
        v: String,
    },
    /// The line ab is perpendicular to the line uv.
    Perpendicular {
        a: String,
        b: String,
        u: String,
        v: String,
    },
    /// The line ab is parallel to the line uv.
    Parallel {
        a: String,
        b: String,
        u: String,
        v: String,
    },
    /// `on` lies on the line through a and b.
    Collinear {
        a: String,
        b: String,
        on: String,
    },
    /// `p` is `value` from the line through a and b: positive to the left
    /// of the direction a to b, negative to the right, zero on it.
    PointLineDistance {
        p: String,
        a: String,
        b: String,
        value: Scalar,
    },
    /// The length of the arc about `center` that runs from `from` round to
    /// `to`: counter-clockwise, or clockwise when that is set. The radius is
    /// the distance from the centre to `from`; this does not itself put `to`
    /// at that radius.
    ArcLength {
        center: String,
        from: String,
        to: String,
        value: Scalar,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clockwise: bool,
    },
    /// The angle from ab round to uv, counter-clockwise, in degrees.
    Angle {
        a: String,
        b: String,
        u: String,
        v: String,
        value: Scalar,
    },
    /// The line ab touches the circle about `center` at the point `at`.
    Tangent {
        a: String,
        b: String,
        center: String,
        at: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Sketch {
    /// Last solved positions on the XY plane; the seed for the next solve.
    pub points: BTreeMap<String, [f64; 2]>,
    pub constraints: Vec<Constraint>,
    /// Output roles that are closed polylines through named points.
    #[serde(default)]
    pub profiles: BTreeMap<String, Vec<String>>,
    /// Output roles that are ordered sets of named points.
    #[serde(default)]
    pub point_sets: BTreeMap<String, Vec<String>>,
    /// Arcs. Where a profile goes from an arc's `from` straight to its `to`,
    /// that edge is the arc and not a line.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arcs: Vec<SketchArc>,
    /// The flat face this sketch is drawn on; the XY plane when absent. The
    /// sketch's origin and axes are that face's, and its normal points out
    /// of the body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<Reference>,
    /// A plane given outright, in place of `on`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plane: Option<PlaneDef>,
    /// How far the sketch plane is moved along its normal from where `on`,
    /// `plane` or the XY plane puts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<Scalar>,
}

/// A sketch plane given by its origin and two directions in it. `x` is the
/// sketch's x axis; the sketch's y axis is the part of `y` square to `x`.
/// Neither needs to be a unit vector. The normal is x cross y.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PlaneDef {
    pub origin: [Scalar; 3],
    pub x: [Scalar; 3],
    pub y: [Scalar; 3],
}

/// Part of the circle about `center` from one point to another,
/// counter-clockwise unless `clockwise`. The solver keeps the centre equally
/// far from both ends; a radius is a `distance` from the centre to either.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SketchArc {
    pub from: String,
    pub to: String,
    pub center: String,
    #[serde(default)]
    pub clockwise: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum FeatureDef {
    Sketch(Sketch),
    /// Extrudes a profile from the sketch plane along +Z. Output role: `body`.
    Extrude {
        profile: Reference,
        depth: Scalar,
    },
    /// Cuts round through-holes into a body. Output roles: `body`, `holes`.
    HolePattern {
        target: Reference,
        centers: Reference,
        diameter: Scalar,
        /// How deep the holes go from the sketch plane of their centres;
        /// right through when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        depth: Option<Scalar>,
    },
    /// Boolean cut of an axis-aligned box out of a body. Output role: `body`.
    BoxCut {
        target: Reference,
        min: [Scalar; 3],
        max: [Scalar; 3],
    },
    /// Boolean cut of a sketched profile, swept from `z_min` to `z_max`, out of
    /// a body. Output role: `body`.
    Cut {
        target: Reference,
        profile: Reference,
        z_min: Scalar,
        z_max: Scalar,
    },
    /// Rounds vertical edges of an extrusion. `corners` refers to the
    /// `corner` output of the extrusion: corner `i` is the edge standing on
    /// profile point `i`. Output role: `body`.
    Fillet {
        target: Reference,
        corners: Reference,
        radius: Scalar,
    },
    /// Joins a prism of a profile to a body, rising `height` from the
    /// profile's sketch plane. Output role: `body`.
    Boss {
        target: Reference,
        profile: Reference,
        height: Scalar,
    },
    /// Cuts a prism of a profile out of a body, going `depth` below the
    /// profile's sketch plane. Output role: `body`.
    Pocket {
        target: Reference,
        profile: Reference,
        depth: Scalar,
    },
    /// Turns a profile about the x or y axis of its sketch, through `angle`
    /// degrees (a full turn when absent). Without a `target` it makes a body;
    /// with one it is joined to that body, or cut from it. Output role: `body`.
    Revolve {
        profile: Reference,
        axis: SweepAxis,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        angle: Option<Scalar>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<Reference>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation: Option<SweepMode>,
    },
    /// Joins two or more profiles, in order, with straight surfaces. Without
    /// a `target` it makes a body; with one it is joined to it, or cut from it.
    Loft {
        profiles: Vec<Reference>,
        /// One smooth surface through every profile, not a straight one
        /// between each two.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        smooth: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<Reference>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation: Option<SweepMode>,
    },
    /// Sweeps a profile along a path: the points of a sketch's point set,
    /// joined in order by straight segments.
    SweepPath {
        profile: Reference,
        path: Reference,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<Reference>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation: Option<SweepMode>,
    },
    /// Rounds the edges between each pair of named faces. Output role: `body`.
    EdgeFillet {
        target: Reference,
        edges: Vec<[FaceName; 2]>,
        radius: Scalar,
    },
    /// Bevels the edges between each pair of named faces, set back `distance`
    /// on both. Output role: `body`.
    Chamfer {
        target: Reference,
        edges: Vec<[FaceName; 2]>,
        distance: Scalar,
    },
    /// Hollows the body to walls of one thickness, open at the named faces.
    Shell {
        target: Reference,
        open: Vec<FaceName>,
        thickness: Scalar,
    },
    /// Repeats a boss, a pocket or a revolve. Output role: `body`.
    Pattern {
        target: Reference,
        of: Reference,
        layout: Layout,
    },
}

/// Where the copies of a pattern go, in the sketch plane of the feature
/// repeated. `count` includes the original.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Layout {
    /// Copy k is moved k times (dx, dy) along the sketch's axes.
    Linear { dx: Scalar, dy: Scalar, count: Scalar },
    /// Copies are turned about the sketch's normal through `center`, spread
    /// over `angle` degrees: evenly round a full circle (the default), or
    /// with a copy at each end of a part circle.
    Circular {
        center: [Scalar; 2],
        count: Scalar,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        angle: Option<Scalar>,
    },
}

impl FeatureDef {
    pub fn type_name(&self) -> &'static str {
        match self {
            FeatureDef::Sketch(_) => "sketch",
            FeatureDef::Extrude { .. } => "extrude",
            FeatureDef::HolePattern { .. } => "hole_pattern",
            FeatureDef::BoxCut { .. } => "box_cut",
            FeatureDef::Cut { .. } => "cut",
            FeatureDef::Fillet { .. } => "fillet",
            FeatureDef::Boss { .. } => "boss",
            FeatureDef::Pocket { .. } => "pocket",
            FeatureDef::Revolve { .. } => "revolve",
            FeatureDef::Loft { .. } => "loft",
            FeatureDef::SweepPath { .. } => "sweep_path",
            FeatureDef::EdgeFillet { .. } => "edge_fillet",
            FeatureDef::Chamfer { .. } => "chamfer",
            FeatureDef::Shell { .. } => "shell",
            FeatureDef::Pattern { .. } => "pattern",
        }
    }
    /// Face roles the feature's result can be referenced by.
    pub fn face_roles(&self) -> &'static [&'static str] {
        match self {
            FeatureDef::Sketch(_) => &[],
            FeatureDef::Extrude { .. } => &["start_cap", "end_cap", "side"],
            FeatureDef::HolePattern { .. } => &["wall", "floor"],
            FeatureDef::BoxCut { .. } | FeatureDef::Cut { .. } => &["wall", "floor"],
            FeatureDef::Fillet { .. } => &["fillet"],
            FeatureDef::Boss { .. } => &["end_cap", "side"],
            FeatureDef::Pocket { .. } => &["wall", "floor"],
            FeatureDef::Revolve { operation: Some(SweepMode::Cut), .. } => &["wall", "floor"],
            FeatureDef::Revolve { .. } => &["side", "start_cap", "end_cap"],
            FeatureDef::Loft { operation: Some(SweepMode::Cut), .. }
            | FeatureDef::SweepPath { operation: Some(SweepMode::Cut), .. } => &["wall", "floor"],
            FeatureDef::Loft { .. } | FeatureDef::SweepPath { .. } => {
                &["side", "start_cap", "end_cap"]
            }
            FeatureDef::EdgeFillet { .. } => &["fillet"],
            FeatureDef::Chamfer { .. } => &["chamfer"],
            FeatureDef::Shell { .. } => &["shell"],
            FeatureDef::Pattern { .. } => &["end_cap", "side", "wall", "floor", "start_cap"],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Feature {
    pub id: String,
    pub version: u32,
    #[serde(flatten)]
    pub def: FeatureDef,
}

/// A deliverable generated from the document.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Output {
    pub id: String,
    pub kind: String,
    /// Named reference the deliverable is generated from.
    pub source: String,
}

/// Something attached to faces of the model: a datum, a mate target, a
/// coating. The annotation is the consumer of its reference, and its
/// `expect` says which interpretation is valid when the faces change.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Annotation {
    pub id: String,
    pub kind: String,
    /// Faces by producing feature, face role, selection (the index within the
    /// role) and expected cardinality.
    pub face: Reference,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Document {
    pub schema_version: u32,
    pub name: String,
    pub unit: String,
    pub tolerance: Tolerance,
    pub parameters: BTreeMap<String, Parameter>,
    pub features: Vec<Feature>,
    /// Stable names for references that commands and checks may use.
    pub names: BTreeMap<String, Reference>,
    pub outputs: Vec<Output>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<Annotation>,
}

impl Document {
    /// A document with nothing in it: where a design starts.
    pub fn empty(name: &str, unit: &str) -> Document {
        Document {
            schema_version: SCHEMA_VERSION,
            name: name.to_string(),
            unit: unit.to_string(),
            tolerance: Tolerance { linear: 1e-6, angular: 1e-9 },
            parameters: BTreeMap::new(),
            features: Vec::new(),
            names: BTreeMap::new(),
            outputs: Vec::new(),
            annotations: Vec::new(),
        }
    }

    pub fn feature(&self, id: &str) -> Option<&Feature> {
        self.features.iter().find(|f| f.id == id)
    }

    /// Structural checks that do not need a rebuild: the schema version, every
    /// size limit, a usable tolerance and unique identifiers.
    pub fn validate(&self) -> Res<()> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(Failure::new(
                FailureCode::UnsupportedSchemaVersion,
                format!("document schema version {} is not supported", self.schema_version),
            )
            .with(json!({ "supported": [SCHEMA_VERSION] })));
        }
        limits::check("parameters", self.parameters.len(), limits::PARAMETERS_MAX)?;
        limits::check("features", self.features.len(), limits::FEATURES_MAX)?;
        limits::check("named references", self.names.len(), limits::NAMED_REFERENCES_MAX)?;
        limits::check("outputs", self.outputs.len(), limits::OUTPUTS_MAX)?;
        limits::check("annotations", self.annotations.len(), limits::ANNOTATIONS_MAX)?;
        let malformed = |m: String| Failure::new(FailureCode::MalformedRequest, m);
        let t = &self.tolerance;
        let linear_ok = t.linear.is_finite() && t.linear >= limits::TOLERANCE_LINEAR_MIN;
        if !(linear_ok && t.angular.is_finite() && t.angular > 0.0) {
            return Err(malformed(format!(
                "document tolerances must be finite, linear at least {} and angular positive",
                limits::TOLERANCE_LINEAR_MIN
            )));
        }
        let ids = self
            .parameters
            .keys()
            .chain(self.names.keys())
            .chain(self.features.iter().map(|f| &f.id))
            .chain(self.annotations.iter().map(|a| &a.id))
            .chain(self.outputs.iter().map(|o| &o.id));
        for id in ids {
            if id.is_empty() {
                return Err(malformed("identifiers must not be empty".into()));
            }
            limits::check("identifier bytes", id.len(), limits::NAME_BYTES_MAX)?;
        }
        let mut seen = BTreeSet::new();
        for id in self.features.iter().map(|f| &f.id) {
            if !seen.insert(id) {
                return Err(malformed(format!("duplicate feature id {id:?}")));
            }
        }
        let mut seen = BTreeSet::new();
        for id in self.annotations.iter().map(|a| &a.id) {
            if !seen.insert(id) {
                return Err(malformed(format!("duplicate annotation id {id:?}")));
            }
        }
        Ok(())
    }
}

/// The kernel operation each feature type needs; a sketch needs none.
const FEATURE_OPS: &[(&str, &str)] = &[
    ("sketch", ""),
    ("extrude", "extrude"),
    ("hole_pattern", "through_holes"),
    ("box_cut", "box_cut"),
    ("cut", "profile_cut"),
    ("fillet", "fillet_corners"),
    ("boss", "sweep"),
    ("pocket", "sweep"),
    ("revolve", "sweep"),
    ("pattern", "sweep"),
    ("loft", "loft"),
    ("sweep_path", "pipe"),
    ("edge_fillet", "blend_edges"),
    ("chamfer", "blend_edges"),
    ("shell", "shell"),
];

/// The feature types a backend with these operations can build.
pub fn features_supported_by(ops: &[&str]) -> Vec<String> {
    FEATURE_OPS
        .iter()
        .filter(|(_, op)| op.is_empty() || ops.contains(op))
        .map(|(feature, _)| feature.to_string())
        .collect()
}

/// What a document can be built from, for `schema`: the feature types with
/// their fields and the roles their results are referenced by, the sketch
/// constraints, and the shape of a reference.
pub fn vocabulary() -> serde_json::Value {
    let scalar = "number, or an expression over parameters such as \"plate.width / 2\"";
    let mut features = vec![sketch_vocabulary()];
    if let serde_json::Value::Array(solids) = feature_vocabulary() {
        features.extend(solids);
    }
    features.extend(sweep_vocabulary());
    features.extend(section_vocabulary());
    features.extend(finishing_vocabulary());
    json!({
        "scalar": scalar,
        "reference": {
            "feature": "id of the producing feature",
            "role": "output role of that feature",
            "select": "\"all\" (default), {\"index\": n} or {\"nearest\": [x, y, z]}",
            "expect": "REQUIRED. How many entities must match: n, or {\"at_least\": n}",
        },
        "features": features,
        "constraints": constraint_vocabulary(),
        "notes": [
            "Every feature has an id and a version (use 1).",
            "A field that is not listed here is refused, so a misspelt one cannot be ignored.",
            "box_cut, cut and the corner fillet work along Z and need a body started by an \
             extrude on the XY plane; on any other body use pocket and edge_fillet.",
            "A part is one body. A feature's target is the feature that last changed the \
             body; an earlier state of the body cannot be targeted or measured.",
            "A parameter's unit is a length, \"deg\" for an angle, or \"count\" for a whole \
             number. Expressions use + - * / and parentheses over parameter ids and numbers, \
             the constant pi, and sqrt, abs, sin, cos, tan, asin, acos, atan (angles in \
             degrees). Every scalar may be an expression, including a pattern's count and \
             the directions of a plane: a plane tilted by a parameter is \
             {\"x\": [\"cos(tilt)\", 0, \"-sin(tilt)\"], \"y\": [0, 1, 0]}.",
            "A sketch needs no profile: one that only has a point set, such as a path, is fine.",
            "A sketch should be fully constrained: dry-run reports remaining degrees of freedom.",
            "Where constraints allow more than one solution, the one that keeps the drawing's \
             handedness is taken: a point stays on the side of a line it was drawn on, a \
             distance along a level, upright or collinear line stays in the direction \
             drawn, parallel lines keep running the same or opposite ways, a perpendicular \
             or tangent keeps its turn, and an angle is the angle asked for, never half a \
             turn from it. So draw the starting positions roughly where they belong. \
             dry-run reports, per sketch, how many such rules there were, how many a \
             re-solve restored, and any the constraints themselves reversed.",
            "One body per document: start it with an extrude or a revolve without a target, then \
             add to it with boss, revolve (join), and remove with hole_pattern, cut, pocket, \
             box_cut, revolve (cut).",
            "Every export is checked for design intent: points spread through the part and \
             through each feature must be inside the built body exactly where the document \
             says. Edge fillets, chamfers, shells, sweeps along a path and lofts between planes \
             that are not parallel have no such model yet; a part that uses \
             them is checked by agreement between the kernel and the independent STEP reader.",
            "Checks and exports refer to named references; add them with set_name.",
            "A later cut can split a face in two. Both pieces keep the face's feature, role and \
             index, so a reference to it with expect 1 fails with AMBIGUOUS_REFERENCE and must \
             be repaired: choose a piece with {\"nearest\": [x, y, z]} or accept both with \
             {\"at_least\": 1}.",
            "A release generates the outputs a document declares: add_output, kind step or mesh.",
        ],
    })
}

/// The feature types, with their fields and the roles of what they produce.
fn sketch_vocabulary() -> serde_json::Value {
    json!({
        "type": "sketch",
        "fields": {
            "points": "{name: [x, y]}: starting positions, which the solver moves",
            "constraints": "list of constraints, each {\"c\": kind, ...}",
            "profiles": "{role: [point names]}: closed outlines; edge i runs from point i to i + 1",
            "point_sets": "{role: [point names]}: ordered points, such as hole centres",
            "arcs": "optional list of {from, to, center, clockwise}: where a profile goes from \
                     `from` straight to `to`, that edge is an arc about the point `center`. The \
                     arc is taken literally: it runs counter-clockwise from `from` to `to` \
                     about the centre unless clockwise is true, so on a counter-clockwise \
                     outline a counter-clockwise arc bulges outwards and a clockwise one cuts \
                     in. The solver keeps both ends equally far from the centre (one equation \
                     per arc). Set the radius with a radius or distance constraint from the centre \
                     to an end. A full circle is a profile of two points joined by two arcs \
                     about one centre, both counter-clockwise: [a, b] with arcs a to b and b to \
                     a; constrain b as well as a (for instance horizontal with the centre). \
                     Start the centre on its intended side of the chord: BRANCH_FLIP reports \
                     a centre that crossed it.",
            "on": "optional reference to a flat face to draw on, written like any reference: \
                   {\"feature\": \"plate.extrude\", \"role\": \"end_cap\", \"expect\": 1} or \
                   {\"feature\": \"plate.extrude\", \"role\": \"side\", \
                   \"select\": {\"index\": 0}, \"expect\": 1}. \
                   Faces that can be drawn on: the floor of a pocket, and the end_cap, \
                   start_cap or a \
                   straight side (by profile edge) of an extrude or a boss. On a pocket's floor \
                   the sketch keeps the pocket sketch's axes. Absent: the XY \
                   plane. The sketch's normal always points out of the body. On an end_cap \
                   the sketch keeps the origin and axes of the sketch that made the feature, \
                   lifted onto the face. On a start_cap, seen from outside, x is kept and y \
                   is reversed. On a side the origin is the start of that profile edge, x \
                   runs along the edge and y along the sweep.",
            "plane": "optional, in place of `on`: {\"origin\": [x, y, z] scalars, \"x\": [..], \
                      \"y\": [..]}, a plane anywhere, at any angle. x is the sketch's x axis; \
                      the sketch's y axis is the part of y square to x; neither needs to be a \
                      unit vector. The normal, which bosses rise along and pockets cut \
                      against, is x cross y.",
            "offset": "optional scalar: moves the sketch plane that far along its normal",
            "notes": "Points that belong to no profile are allowed as construction points. \
                      There is no built-in origin: add a point and fix it.",
        },
        "outputs": "one role per profile (1 entity) and per point set (its points)",
    })
}

/// Features that join several profiles, or carry one along a path.
fn section_vocabulary() -> Vec<serde_json::Value> {
    let onto = "optional reference to a body to join to or cut from";
    let operation = "with a target: \"join\" (default) or \"cut\"";
    vec![
        json!({
            "type": "loft",
            "fields": {
                "profiles": "list of two or more references to sketch profiles, in order, each \
                             on its own sketch plane (use `offset` or `plane`). All need the \
                             same number of points: point i of each is joined to point i of the \
                             next by a straight line, so start them at matching corners and \
                             run them the same way round",
                "smooth": "optional true: with three or more profiles, one curved surface \
                           through all of them in place of a straight one between each two",
                "target": onto, "operation": operation,
            },
            "outputs": { "body": 1 },
            "face_roles": ["start_cap", "end_cap", "side (index = edge of the first profile)"],
        }),
        json!({
            "type": "sweep_path",
            "fields": {
                "profile": "reference to a sketch profile. Its sketch plane must hold the first \
                            point of the path and be square to the path's first segment",
                "path": "reference to a point set of a sketch: the points, in order, joined by \
                         straight segments. Corners are mitred square",
                "target": onto, "operation": operation,
            },
            "outputs": { "body": 1 },
            "face_roles": ["start_cap", "end_cap", "side (index = profile edge, where known)"],
        }),
    ]
}

/// Features that work on the body as built: blends, shell, pattern.
fn finishing_vocabulary() -> Vec<serde_json::Value> {
    let face = "{\"feature\": id, \"role\": face role, \"index\": optional n, \
                \"nearest\": optional [x, y, z]}: the faces a feature made under that role; \
                with an index, those with it; with nearest, only the one whose centre is \
                nearest that point, which picks one inner wall of a shell or one copy of a \
                pattern";
    vec![
        json!({
            "type": "edge_fillet",
            "fields": {
                "target": "reference to a body",
                "edges": "list of pairs [face, face]: every edge the two share is rounded",
                "radius": "scalar",
            },
            "face": face,
            "note": "A face here is not a reference: it has no select or expect. A pair may \
                     name the same role twice, such as [side, side] for the upright edges. \
                     The copies a pattern makes carry the pattern's id, not the original's.",
            "example": { "edges": [[
                { "feature": "plate.extrude", "role": "end_cap" },
                { "feature": "plate.extrude", "role": "side" },
            ]] },
            "outputs": { "body": 1 },
            "face_roles": ["fillet (index = edge pair)"],
        }),
        json!({
            "type": "chamfer",
            "fields": {
                "target": "reference to a body",
                "edges": "list of pairs [face, face], as for edge_fillet",
                "distance": "scalar: how far the bevel is set back on both faces",
            },
            "outputs": { "body": 1 },
            "face_roles": ["chamfer (index = edge pair)"],
        }),
        json!({
            "type": "shell",
            "fields": {
                "target": "reference to a body",
                "open": "list of faces to remove, each written as for edge_fillet",
                "thickness": "scalar: the wall left, measured inwards from the outside",
            },
            "outputs": { "body": 1 },
            "face_roles": ["shell: every inner wall and the inner floor, all index 0; the rim \
                            keeps the role of the opened face"],
            "note": "Several faces may be opened. To build on the inner floor, use a sketch \
                     with an offset.",
        }),
        json!({
            "type": "pattern",
            "fields": {
                "target": "reference to the body as built so far",
                "of": "reference to the body role of the boss, pocket or revolve to repeat; \
                       a pattern cannot itself be repeated",
                "layout": "{\"kind\": \"linear\", \"dx\": scalar, \"dy\": scalar, \"count\": n}: \
                           copy k \
                           is moved k times (dx, dy) along the axes of the repeated feature's \
                           sketch; or {\"kind\": \"circular\", \"center\": [x, y] scalars, \
                           \"count\": n, \"angle\": optional degrees}: copies are turned about the \
                           sketch's normal through center, evenly round a full circle, or \
                           with a copy at each end of a part circle. count includes the original",
            },
            "outputs": { "body": 1 },
            "note": "A copy that would not touch the body is refused. count is a whole number.",
            "face_roles": ["those of the feature repeated; every copy shares them, so pick one \
                            with {\"nearest\": [x, y, z]}"],
        }),
    ]
}

/// Features that sweep a profile on its own sketch plane.
fn sweep_vocabulary() -> Vec<serde_json::Value> {
    vec![
        json!({
            "type": "boss",
            "fields": {
                "target": "reference to a body", "profile": "reference to a sketch profile",
                "height": "scalar: how far the boss rises from the sketch plane, along its normal",
            },
            "outputs": { "body": 1 },
            "face_roles": ["end_cap", "side (index = profile edge)"],
            "note": "Normally drawn on a face of the body (sketch field `on`); `target` is the \
                     body as built so far, which need not be the feature that owns the face.",
        }),
        json!({
            "type": "pocket",
            "fields": {
                "target": "reference to a body", "profile": "reference to a sketch profile",
                "depth": "scalar: how far the pocket goes below the sketch plane, into the \
                          body. Deeper than the material, it cuts through and leaves no floor",
            },
            "outputs": { "body": 1 },
            "face_roles": ["wall (index = profile edge)", "floor"],
            "note": "A round hole in any face is a pocket whose profile is a circle: two points \
                     joined by two arcs about the same centre.",
        }),
        json!({
            "type": "revolve",
            "fields": {
                "profile": "reference to a sketch profile, all on one side of the axis",
                "axis": "\"x\" or \"y\": the sketch axis, through the sketch origin, to turn \
                         about (for a sketch on the XY plane, the world X or Y axis). Edges \
                         may lie on the axis; a cut profile may reach outside the body",
                "angle": "optional scalar in degrees, above 0 and at most 360 (default 360)",
                "target": "optional reference to a body to join to or cut from",
                "operation": "with a target: \"join\" (default) or \"cut\"",
            },
            "outputs": { "body": 1 },
            "face_roles": [
                "side (index = profile edge), or wall for a cut",
                "start_cap and end_cap when the angle is under 360",
            ],
        }),
    ]
}

const HOLE_DEPTH: &str = "optional scalar. Absent, on a body started by an extrude on the XY \
    plane with centres sketched on XY: through the body along Z. Otherwise the holes are cut \
    square to the centres' sketch plane, from it into the body: that deep, or right through \
    when absent. For blind holes in a top face, sketch the centres on that face";

fn feature_vocabulary() -> serde_json::Value {
    json!([
        {
            "type": "extrude",
            "fields": {
                "profile": "reference to a sketch profile",
                "depth": "scalar, along the normal of the profile's sketch plane (+Z on XY)",
            },
            "outputs": { "body": 1, "corner": "one per profile point: the edge on it" },
            "face_roles": ["start_cap", "end_cap", "side (index = profile edge)"],
        },
        {
            "type": "hole_pattern",
            "fields": {
                "target": "reference to a body",
                "centers": "reference to sketch points",
                "diameter": "scalar",
                "depth": HOLE_DEPTH,
            },
            "outputs": { "body": 1, "holes": "one per centre" },
            "face_roles": ["wall (index = hole)", "floor"],
        },
        {
            "type": "box_cut",
            "fields": {
                "target": "reference to a body",
                "min": "[x, y, z] scalars",
                "max": "[x, y, z] scalars",
            },
            "outputs": { "body": 1 },
            "face_roles": ["wall", "floor"],
        },
        {
            "type": "cut",
            "fields": {
                "target": "reference to a body", "profile": "reference to a sketch profile",
                "z_min": "scalar", "z_max": "scalar",
            },
            "outputs": { "body": 1 },
            "face_roles": ["wall (index = profile edge)", "floor"],
        },
        {
            "type": "fillet",
            "fields": {
                "target": "reference to a body",
                "corners": "reference to the corner role of an extrude", "radius": "scalar",
            },
            "outputs": { "body": 1 },
            "face_roles": ["fillet (index = corner)"],
        },
    ])
}

/// The sketch constraints.
fn constraint_vocabulary() -> serde_json::Value {
    let two_lines = json!({ "a": "point", "b": "point", "u": "point", "v": "point" });
    json!([
        { "c": "fix", "fields": { "p": "point", "at": "[x, y]" } },
        { "c": "horizontal", "fields": { "a": "point", "b": "point" } },
        { "c": "vertical", "fields": { "a": "point", "b": "point" } },
        { "c": "distance_x", "fields": { "a": "point", "b": "point", "value": "b.x - a.x" } },
        { "c": "distance_y", "fields": { "a": "point", "b": "point", "value": "b.y - a.y" } },
        { "c": "distance", "fields": { "a": "point", "b": "point", "value": "scalar" } },
        { "c": "midpoint", "fields": { "a": "point", "b": "point", "at": "the point midway" } },
        { "c": "radius", "fields": { "center": "point", "at": "point", "value": "scalar" },
          "means": "the point `at`, an arc's end, is `value` from `center`" },
        { "c": "equal_distance", "fields": two_lines, "means": "|ab| = |uv|" },
        { "c": "parallel", "fields": two_lines, "means": "line ab is parallel to line uv" },
        { "c": "perpendicular", "fields": two_lines,
          "means": "line ab is perpendicular to line uv" },
        { "c": "collinear", "fields": { "a": "point", "b": "point", "on": "point" },
          "means": "the point `on` lies on the line through a and b" },
        { "c": "point_line_distance",
          "fields": { "p": "point", "a": "point", "b": "point", "value": "scalar" },
          "means": "the point `p` is `value` from the line through a and b: positive to the \
                    left of the direction a to b, negative to the right. The sign is part of \
                    the constraint, so the side does not depend on where p was drawn" },
        { "c": "arc_length",
          "fields": { "center": "point", "from": "point", "to": "point", "value": "scalar",
                      "clockwise": "optional, default false" },
          "means": "the arc about `center` from `from` round to `to`, counter-clockwise \
                    unless clockwise is true, is `value` long. The radius is the distance \
                    from the centre to `from`; hold `to` at the same radius with the arc \
                    itself or a radius constraint. Less than one full turn" },
        { "c": "angle", "fields": { "a": "point", "b": "point", "u": "point", "v": "point",
          "value": "degrees, counter-clockwise from direction ab to direction uv" } },
        { "c": "tangent",
          "fields": { "a": "point", "b": "point", "center": "point", "at": "point" },
          "means": "line ab is perpendicular to the radius from `center` to `at` (one \
                    equation). `at` is normally the arc end shared with the line, a or b. It \
                    does not put `at` on the line or set a radius" },
    ])
}
