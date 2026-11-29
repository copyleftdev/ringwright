//! Ringwright document engine.
//!
//! Owns the command schema, the native document model, parameter expressions,
//! the sketch solver, reference resolution, revision transactions and the
//! backend-neutral measurements used by checks. Geometry kernels live behind
//! [`geom_api::GeometryWorker`].

pub mod assembly;
pub mod author;
pub mod checks;
pub mod chirality;
pub mod decompose;
pub mod digest;
pub mod doc;
pub mod drawing;
pub mod engine;
pub mod eval;
pub mod expr;
pub mod fit;
pub mod fixtures;
pub mod geom_api;
pub mod limits;
pub mod measure;
pub mod oracle;
pub mod overhang;
pub mod planes;
pub mod probe;
pub mod profile;
pub mod provenance;
pub mod refs;
pub mod review;
pub mod schema;
pub mod sketch;
pub mod solid;
pub mod stepunit;
pub mod store;
pub mod thickness;
pub mod units;
pub mod view;

pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");
