//! Versioned command schema shared by every adapter.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FailureCode {
    UnsupportedSchemaVersion,
    MalformedRequest,
    UnknownDocument,
    UnknownRevision,
    StaleRevision,
    UnknownParameter,
    UnitMismatch,
    InvalidValue,
    UnsupportedOperation,
    LimitExceeded,
    UnknownReference,
    AlreadyExists,
    AmbiguousReference,
    MissingReference,
    DependencyCycle,
    ConstraintConflict,
    BranchFlip,
    InvalidGeometry,
    CheckFailed,
    CandidateNotFound,
    IdempotencyConflict,
    ReleaseConflict,
    WorkerCrashed,
    Timeout,
    ExportValidationFailed,
    StoreCorrupt,
    Internal,
}

impl FailureCode {
    pub const ALL: &'static [FailureCode] = &[
        FailureCode::UnsupportedSchemaVersion,
        FailureCode::MalformedRequest,
        FailureCode::UnknownDocument,
        FailureCode::UnknownRevision,
        FailureCode::StaleRevision,
        FailureCode::UnknownParameter,
        FailureCode::UnitMismatch,
        FailureCode::InvalidValue,
        FailureCode::UnsupportedOperation,
        FailureCode::LimitExceeded,
        FailureCode::UnknownReference,
        FailureCode::AlreadyExists,
        FailureCode::AmbiguousReference,
        FailureCode::MissingReference,
        FailureCode::DependencyCycle,
        FailureCode::ConstraintConflict,
        FailureCode::BranchFlip,
        FailureCode::InvalidGeometry,
        FailureCode::CheckFailed,
        FailureCode::CandidateNotFound,
        FailureCode::IdempotencyConflict,
        FailureCode::ReleaseConflict,
        FailureCode::WorkerCrashed,
        FailureCode::Timeout,
        FailureCode::ExportValidationFailed,
        FailureCode::StoreCorrupt,
        FailureCode::Internal,
    ];
}

/// Machine-readable diagnosis returned by every failing command.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Failure {
    pub code: FailureCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub details: Value,
}

impl Failure {
    pub fn new(code: FailureCode, message: impl Into<String>) -> Self {
        Failure { code, message: message.into(), details: Value::Null }
    }
    pub fn with(mut self, details: Value) -> Self {
        self.details = details;
        self
    }
    pub fn internal(message: impl std::fmt::Display) -> Self {
        Failure::new(FailureCode::Internal, message.to_string())
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

pub type Res<T> = Result<T, Failure>;

/// Input to `dry-run`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transaction {
    pub schema_version: u32,
    pub document: String,
    pub base_revision: String,
    pub operations: Vec<Operation>,
    #[serde(default)]
    pub checks: Vec<Check>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    SetParameter {
        id: String,
        value: f64,
        unit: String,
    },
    /// Points an annotation at different faces. This is the only way a
    /// reference changes: the engine never reassigns one on its own, and the
    /// operation is recorded in the revision it produces.
    RepairReference {
        annotation: String,
        face: crate::doc::Reference,
    },
    /// The operations below give a document its structure. A design is built
    /// with them from an empty document, one candidate at a time.
    AddParameter {
        id: String,
        parameter: crate::doc::Parameter,
    },
    RemoveParameter {
        id: String,
    },
    /// Appends a feature. It may refer to any feature already in the document.
    AddFeature {
        feature: crate::doc::Feature,
    },
    /// Replaces the feature with the same id, in place.
    ReplaceFeature {
        feature: crate::doc::Feature,
    },
    RemoveFeature {
        id: String,
    },
    /// Adds a named reference, or points an existing name somewhere else.
    SetName {
        name: String,
        reference: crate::doc::Reference,
    },
    RemoveName {
        name: String,
    },
    AddOutput {
        output: crate::doc::Output,
    },
    RemoveOutput {
        id: String,
    },
    AddAnnotation {
        annotation: crate::doc::Annotation,
    },
    RemoveAnnotation {
        id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Check {
    ValidSolid {
        body: String,
    },
    MinHoleEdgeClearance {
        pattern: String,
        boundary: String,
        at_least: f64,
        unit: String,
    },
    FullyConstrained {
        sketch: String,
    },
    Volume {
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_least: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_most: Option<f64>,
        unit: String,
    },
    /// The body's size along one axis of the document.
    Extent {
        body: String,
        axis: Axis,
        #[serde(flatten)]
        bounds: Bounds,
        unit: String,
    },
    /// The body's mass at a given density.
    Mass {
        body: String,
        density: f64,
        density_unit: String,
        #[serde(flatten)]
        bounds: Bounds,
        unit: String,
    },
    /// One coordinate of the body's centre of mass.
    CenterOfMass {
        body: String,
        axis: Axis,
        #[serde(flatten)]
        bounds: Bounds,
        unit: String,
    },
    /// The thinnest wall of the body.
    MinThickness {
        body: String,
        at_least: f64,
        unit: String,
    },
    /// The area that faces downward and leans too far from upright to be built
    /// in layers without something under it.
    Overhang {
        body: String,
        /// The axis that points up while the part is made.
        up: Axis,
        /// The part is made the other way up: the axis points down.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        flipped: bool,
        /// The lean from upright, in degrees, past which a surface is overhang.
        beyond_deg: f64,
        area_at_most: f64,
        /// Overhang held up on two opposite sides no further apart than this
        /// is a bridge and is not counted. Without it, all overhang counts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bridges_up_to: Option<f64>,
        unit: String,
    },
    /// The gap between two flat, parallel faces.
    FaceDistance {
        from: crate::doc::Reference,
        to: crate::doc::Reference,
        #[serde(flatten)]
        bounds: Bounds,
        unit: String,
    },
}

/// An axis of the document's frame.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    pub fn index(self) -> usize {
        match self {
            Axis::X => 0,
            Axis::Y => 1,
            Axis::Z => 2,
        }
    }
    pub fn name(self) -> &'static str {
        ["x", "y", "z"][self.index()]
    }
}

/// What a measured value must lie within. At least one bound is required.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct Bounds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_least: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_most: Option<f64>,
}

impl Bounds {
    /// Whether `measured` is inside the bounds widened by `slack` each way.
    pub fn admit(&self, measured: f64, slack: f64) -> bool {
        self.at_least.is_none_or(|lo| measured >= lo - slack)
            && self.at_most.is_none_or(|hi| measured <= hi + slack)
    }
    pub fn is_empty(&self) -> bool {
        self.at_least.is_none() && self.at_most.is_none()
    }
    pub fn describe(&self) -> String {
        let show = |v: Option<f64>| v.map_or("-".to_string(), |v| v.to_string());
        format!("required at least {} and at most {}", show(self.at_least), show(self.at_most))
    }
}

pub const OPERATIONS: &[&str] = &[
    "set_parameter",
    "repair_reference",
    "add_parameter",
    "remove_parameter",
    "add_feature",
    "replace_feature",
    "remove_feature",
    "set_name",
    "remove_name",
    "add_output",
    "remove_output",
    "add_annotation",
    "remove_annotation",
];
pub const CHECKS: &[&str] = &[
    "valid_solid",
    "min_hole_edge_clearance",
    "fully_constrained",
    "volume",
    "extent",
    "mass",
    "center_of_mass",
    "face_distance",
    "min_thickness",
    "overhang",
];
pub const EXPORT_FORMATS: &[&str] = &["step", "mesh"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckResult {
    pub kind: String,
    pub passed: bool,
    pub message: String,
    /// Measured values, the entities they were measured between, and tolerances.
    pub evidence: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Generator {
    pub engine: String,
    pub schema_version: u32,
    pub backend: String,
    pub backend_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitReceipt {
    pub document: String,
    pub revision: String,
    pub parent: String,
    pub candidate_digest: String,
    pub document_digest: String,
    pub idempotency_key: String,
    pub committed_at: String,
}
