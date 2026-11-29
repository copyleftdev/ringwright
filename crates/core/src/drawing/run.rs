//! `Engine::drawing`: rebuild, project, lay out, check and write.

use super::{compose, dxf, pdf, requests, svg, Dimension, DrawnView, Format, Options};
use crate::digest::sha256_hex;
use crate::engine::{Engine, CHORD_TOLERANCE};
use crate::eval::evaluate;
use crate::schema::{Failure, FailureCode, Res};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;

/// What to draw, from the caller.
#[derive(Debug, Clone)]
pub struct DrawingRequest {
    pub document: String,
    pub revision: Option<String>,
    pub candidate: Option<String>,
    pub views: Vec<String>,
    pub sheet: String,
    pub scale: Option<(u32, u32)>,
    pub hidden: bool,
    /// The file to write; its extension picks the format.
    pub out: String,
}

/// What was drawn and written.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DrawingResult {
    pub document: String,
    pub shown: String,
    pub path: String,
    pub format: Format,
    pub bytes: usize,
    pub sha256: String,
    pub sheet: String,
    pub scale: String,
    pub views: Vec<DrawnView>,
    /// Each overall dimension on the sheet, beside the kernel's own figure.
    /// They agree to the printed precision, or nothing is written.
    pub dimensions: Vec<Dimension>,
    pub diagnostics: Vec<String>,
}

/// Every printed dimension must read the same as the kernel's extent (gate D6).
fn dimensions_agree(dims: &[Dimension], tol: f64) -> Res<()> {
    let wrong: Vec<&Dimension> =
        dims.iter().filter(|d| (d.value - d.kernel).abs() > 0.005 + tol).collect();
    if wrong.is_empty() {
        return Ok(());
    }
    Err(Failure::new(
        FailureCode::CheckFailed,
        "a dimension on the drawing differs from the kernel's own extent",
    )
    .with(json!({ "dimensions": wrong })))
}

impl Engine<'_> {
    /// Projects a revision (the head when none is named) or a candidate into
    /// standard views and writes them as one drawing sheet.
    pub fn drawing(&self, req: &DrawingRequest) -> Res<DrawingResult> {
        let format = Format::of_path(&req.out)?;
        let views = requests(&req.views)?;
        let (doc, shown) =
            self.resolve(&req.document, req.revision.as_deref(), req.candidate.as_deref())?;
        let ev = evaluate(&doc)?;
        if ev.plan.ops.is_empty() {
            return Err(Failure::new(FailureCode::InvalidGeometry, "the document has no body yet"));
        }
        let (resp, _) = self.build(&doc, &ev, None, &views)?;
        let kernel = resp.kernel.as_ref().ok_or_else(|| {
            Failure::new(
                FailureCode::UnsupportedOperation,
                "the backend reports no bounding box; use --backend occt for a drawing",
            )
        })?;
        let extent: [f64; 3] = std::array::from_fn(|k| kernel.bbox_max[k] - kernel.bbox_min[k]);
        let size = extent.iter().fold(0.0f64, |a, b| a.max(*b));
        let tol = 2.0 * CHORD_TOLERANCE + 1e-9 * size;
        let opts = Options {
            views: req.views.clone(),
            sheet: req.sheet.to_ascii_uppercase(),
            scale: req.scale,
            hidden: req.hidden,
            title: format!("{} {shown}", req.document),
            unit: doc.unit.clone(),
            made_by: format!("RINGWRIGHT {} / {}", crate::ENGINE_VERSION, resp.backend.version),
        };
        let composed = compose(&resp.views, extent, tol, &opts)?;
        dimensions_agree(&composed.dimensions, tol)?;
        let bytes = match format {
            Format::Svg => svg(&composed.page),
            Format::Pdf => pdf(&composed.page),
            Format::Dxf => dxf(&composed.page),
        };
        crate::store::write_atomic(Path::new(&req.out), &bytes)?;
        Ok(DrawingResult {
            document: req.document.clone(),
            shown,
            path: req.out.clone(),
            format,
            bytes: bytes.len(),
            sha256: sha256_hex(&bytes),
            sheet: opts.sheet,
            scale: format!("{}:{}", composed.scale.0, composed.scale.1),
            views: composed.views,
            dimensions: composed.dimensions,
            diagnostics: composed.diagnostics,
        })
    }
}
