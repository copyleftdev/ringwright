//! Geometry worker backends.
//!
//! Each backend turns a [`BuildPlan`] into a B-rep and reports edges, a
//! tessellation, its own validity verdict and, on request, a STEP export.
//! Backends run inside a worker process so a native crash cannot take the
//! document engine down with it.

use ringwright_core::geom_api::{
    self, BackendInfo, BuildPlan, GeomOp, GeomRequest, GeomResponse, GeometryWorker,
};
use ringwright_core::schema::{Failure, FailureCode, Res};
use serde_json::json;

#[cfg(feature = "occt")]
mod occt;
#[cfg(feature = "truck")]
mod truck;

/// Failure-injection backends used by the acceptance suite.
const FAULTS: &[&str] = &["fault-abort", "fault-hang", "fault-open-shell", "fault-swap-faces"];

#[allow(clippy::vec_init_then_push)]
pub fn backends() -> Vec<&'static str> {
    let mut v = Vec::new();
    // The most capable first: it is the default.
    #[cfg(feature = "occt")]
    v.push("occt");
    #[cfg(feature = "truck")]
    v.push("truck");
    v
}

/// Operations of the single-profile sweep that truck and the fault backends build.
const PRISM_OPS: &[&str] = &["extrude", "through_holes"];

pub fn info(name: &str) -> Res<BackendInfo> {
    let list = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    match name {
        #[cfg(feature = "truck")]
        "truck" => Ok(BackendInfo {
            name: name.into(),
            version: truck::VERSION.into(),
            supported_ops: list(PRISM_OPS),
            supported_features: ringwright_core::doc::features_supported_by(PRISM_OPS),
            capabilities: list(&[geom_api::CAP_VALIDITY_CHECK]),
        }),
        #[cfg(feature = "occt")]
        "occt" => Ok(BackendInfo {
            name: name.into(),
            version: occt::version(),
            supported_ops: list(occt::OPS),
            supported_features: ringwright_core::doc::features_supported_by(occt::OPS),
            capabilities: list(&[
                geom_api::CAP_FACE_HISTORY,
                geom_api::CAP_VALIDITY_CHECK,
                geom_api::CAP_MASS_PROPERTIES,
                geom_api::CAP_HIDDEN_LINES,
            ]),
        }),
        n if FAULTS.contains(&n) => Ok(BackendInfo {
            name: name.into(),
            version: "test".into(),
            supported_ops: list(PRISM_OPS),
            supported_features: ringwright_core::doc::features_supported_by(PRISM_OPS),
            capabilities: vec![],
        }),
        _ => Err(Failure::new(
            FailureCode::UnsupportedOperation,
            format!("geometry backend {name:?} is not built into this binary"),
        )
        .with(json!({ "available": backends() }))),
    }
}

/// One extrusion with any number of through-hole sets: a shape that can be
/// swept from a single profile with inner loops, without a boolean.
#[cfg_attr(not(feature = "truck"), allow(dead_code))]
pub(crate) struct Prism {
    pub profile: Vec<[f64; 2]>,
    pub depth: f64,
    pub holes: Vec<([f64; 2], f64)>,
}

#[cfg_attr(not(feature = "truck"), allow(dead_code))]
pub(crate) fn prism(plan: &BuildPlan) -> Res<Prism> {
    let unsupported = |m: &str| {
        Failure::new(FailureCode::UnsupportedOperation, m.to_string())
            .with(json!({ "supported_ops": PRISM_OPS }))
    };
    let mut out: Option<(String, Prism)> = None;
    for op in &plan.ops {
        match op {
            GeomOp::Extrude { feature, profile, depth, arcs } => {
                if !arcs.is_empty() {
                    return Err(unsupported(
                        "profiles with arcs are not supported by this backend",
                    ));
                }
                if out.is_some() {
                    return Err(unsupported(
                        "plans with more than one extrusion are not supported yet",
                    ));
                }
                let mut profile = profile.clone();
                if ringwright_core::sketch::signed_area(&profile) < 0.0 {
                    profile.reverse();
                }
                out = Some((feature.clone(), Prism { profile, depth: *depth, holes: vec![] }));
            }
            GeomOp::ThroughHoles { target, centers, diameter, .. } => match &mut out {
                Some((id, p)) if id == target => {
                    p.holes.extend(centers.iter().map(|c| (*c, *diameter)))
                }
                _ => return Err(unsupported("through_holes must target the extruded body")),
            },
            other => {
                let (feature, operation) = (other.feature(), other.name());
                return Err(Failure::new(
                    FailureCode::UnsupportedOperation,
                    format!(
                        "{feature}: this backend has no boolean or blend, \
                         so it cannot build a {operation}"
                    ),
                )
                .with(json!({
                    "feature": feature, "operation": operation, "supported_ops": PRISM_OPS,
                })));
            }
        }
    }
    out.map(|(_, p)| p).ok_or_else(|| unsupported("plan has no extrusion"))
}

/// Runs a backend in this process. Use a process boundary for isolation.
pub fn run(name: &str, request: &GeomRequest) -> Res<GeomResponse> {
    let backend = info(name)?;
    request.validate()?;
    match name {
        #[cfg(feature = "truck")]
        "truck" => truck::run(backend, request),
        #[cfg(feature = "occt")]
        "occt" => occt::run(backend, request),
        "fault-abort" => std::process::abort(),
        "fault-hang" => loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        },
        #[cfg(feature = "truck")]
        "fault-open-shell" => {
            // A kernel that silently loses a triangle of its shell.
            let mut r = truck::run(backend, request)?;
            r.mesh.triangles.pop();
            Ok(r)
        }
        #[cfg(feature = "occt")]
        "fault-swap-faces" => {
            // A kernel whose history attaches two labels to each other's faces.
            let mut r = occt::run(backend, request)?;
            if let Some(faces) = &mut r.face_provenance {
                let cap = |role: &str| faces.iter().position(|f| f.role == role);
                if let (Some(a), Some(b)) = (cap("start_cap"), cap("end_cap")) {
                    faces[a].role = "end_cap".into();
                    faces[b].role = "start_cap".into();
                }
            }
            Ok(r)
        }
        _ => Err(Failure::new(
            FailureCode::UnsupportedOperation,
            format!("backend {name:?} cannot run here"),
        )),
    }
}

/// In-process worker, for callers that do not need crash isolation.
pub struct InProcess(pub String);

impl GeometryWorker for InProcess {
    fn info(&self) -> Res<BackendInfo> {
        info(&self.0)
    }
    fn run(&self, request: &GeomRequest) -> Res<GeomResponse> {
        run(&self.0, request)
    }
}
