//! Every input has an explicit upper bound.
//!
//! A bound that is hit is a `LIMIT_EXCEEDED` failure naming the limit, the
//! value and the maximum. Nothing in the engine grows with its input beyond
//! these, so every loop over input has a known ceiling. Agents discover the
//! limits through `inspect` and `schema`.

use crate::schema::{Failure, FailureCode, Res};
use serde_json::{json, Value};

pub const TRANSACTION_BYTES_MAX: usize = 1 << 20;
pub const OPERATIONS_MAX: usize = 256;
pub const CHECKS_MAX: usize = 64;
/// Most parts in one assembly.
pub const ASSEMBLY_PARTS_MAX: usize = 256;
/// Most pairs of parts one assembly check measures.
pub const ASSEMBLY_PAIRS_MAX: usize = 4096;

pub const DOCUMENT_BYTES_MAX: usize = 64 << 20;
pub const NAME_BYTES_MAX: usize = 128;
pub const PARAMETERS_MAX: usize = 4096;
pub const FEATURES_MAX: usize = 4096;
pub const NAMED_REFERENCES_MAX: usize = 4096;
pub const OUTPUTS_MAX: usize = 256;
pub const ANNOTATIONS_MAX: usize = 4096;
pub const EXPRESSION_BYTES_MAX: usize = 1024;
/// Nested parentheses in one expression.
pub const EXPRESSION_DEPTH_MAX: usize = 32;

pub const SKETCH_POINTS_MAX: usize = 4096;
pub const SKETCH_CONSTRAINTS_MAX: usize = 16384;
/// Unknowns (a point has two) that the solver may have to find together.
/// A sketch is solved in parts, each no bigger than it must be, and the time
/// a part takes grows with the cube of its size: about 9 s at 1,024 unknowns
/// and over a minute at this limit. It is what bounds the solver's time; the
/// number of points does not, since a sketch whose points are placed one
/// from another comes apart into parts of one or two unknowns.
pub const SKETCH_COUPLED_UNKNOWNS_MAX: usize = 2048;
/// Gauss-Newton iterations before the solver reports what it has.
pub const SOLVER_ITERATIONS_MAX: usize = 60;

pub const PROFILE_POINTS_MAX: usize = 1024;
pub const HOLES_MAX: usize = 4096;
pub const BOX_CUTS_MAX: usize = 256;
/// Profiles joined by one loft.
pub const LOFT_SECTIONS_MAX: usize = 64;
/// Copies in one pattern, the original included.
pub const PATTERN_COUNT_MAX: usize = 1024;

/// Revisions `history` walks back from the head.
pub const HISTORY_ENTRIES_MAX: usize = 1000;

/// Smallest linear tolerance a document may declare, in document units.
pub const TOLERANCE_LINEAR_MIN: f64 = 1e-9;
/// Largest coordinate magnitude a worker may report, in document units.
pub const COORDINATE_ABS_MAX: f64 = 1e9;

/// What a geometry worker may send back.
pub const WORKER_REPLY_BYTES_MAX: usize = 1 << 30;
pub const MESH_VERTICES_MAX: usize = 1 << 24;
pub const MESH_TRIANGLES_MAX: usize = 1 << 24;
pub const BODY_FACES_MAX: usize = 1 << 16;
pub const BODY_EDGES_MAX: usize = 1 << 18;
pub const EDGE_POINTS_MAX: usize = 1 << 16;
pub const STEP_BYTES_MAX: usize = 256 << 20;
/// Views one drawing may ask the worker to project.
pub const VIEWS_MAX: usize = 16;
/// Lines in one projected view.
pub const VIEW_LINES_MAX: usize = 1 << 20;

/// Fails with `LIMIT_EXCEEDED` when `value` is above `max`.
pub fn check(limit: &str, value: usize, max: usize) -> Res<()> {
    if value <= max {
        return Ok(());
    }
    Err(Failure::new(
        FailureCode::LimitExceeded,
        format!("{limit} is {value}, above the limit of {max}"),
    )
    .with(json!({ "limit": limit, "value": value, "max": max })))
}

/// The limits an agent can run into, for `inspect` and `schema`.
pub fn advertised() -> Value {
    json!({
        "transaction_bytes_max": TRANSACTION_BYTES_MAX,
        "operations_max": OPERATIONS_MAX,
        "checks_max": CHECKS_MAX,
        "assembly_parts_max": ASSEMBLY_PARTS_MAX,
        "assembly_pairs_max": ASSEMBLY_PAIRS_MAX,
        "name_bytes_max": NAME_BYTES_MAX,
        "parameters_max": PARAMETERS_MAX,
        "features_max": FEATURES_MAX,
        "annotations_max": ANNOTATIONS_MAX,
        "expression_bytes_max": EXPRESSION_BYTES_MAX,
        "expression_depth_max": EXPRESSION_DEPTH_MAX,
        "sketch_points_max": SKETCH_POINTS_MAX,
        "sketch_constraints_max": SKETCH_CONSTRAINTS_MAX,
        "sketch_coupled_unknowns_max": SKETCH_COUPLED_UNKNOWNS_MAX,
        "profile_points_max": PROFILE_POINTS_MAX,
        "holes_max": HOLES_MAX,
        "box_cuts_max": BOX_CUTS_MAX,
        "mesh_triangles_max": MESH_TRIANGLES_MAX,
        "step_bytes_max": STEP_BYTES_MAX,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_at_the_limit_passes_and_one_above_fails() {
        assert!(check("operations", OPERATIONS_MAX, OPERATIONS_MAX).is_ok());
        let err = check("operations", OPERATIONS_MAX + 1, OPERATIONS_MAX).unwrap_err();
        assert_eq!(err.code, FailureCode::LimitExceeded);
        assert_eq!(err.details["max"], OPERATIONS_MAX);
    }
}
