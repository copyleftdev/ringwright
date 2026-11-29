//! A 2D drawing of a body: standard views projected by the kernel with hidden
//! lines removed, laid out in third-angle projection on a sheet at a standard
//! scale, with each axis's overall extent dimensioned once, and written as
//! SVG, PDF or DXF.
//!
//! Gates in docs/testing.md. Feature dimensions are not drawn yet.

mod cull;
mod layout;
mod run;
mod write;

pub use cull::cull_covered;
pub use layout::compose;
pub use run::{DrawingRequest, DrawingResult};
pub use write::{dxf, pdf, svg};

use crate::geom_api::ViewRequest;
use crate::schema::{Failure, FailureCode, Res};
use serde::{Deserialize, Serialize};

/// Views a drawing can show, with the direction the eye looks from and the
/// drawing's x axis. Z is up in every view but `top` and `bottom`.
pub const STANDARD_VIEWS: [(&str, [f64; 3], [f64; 3]); 7] = [
    ("front", [0.0, -1.0, 0.0], [1.0, 0.0, 0.0]),
    ("top", [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
    ("right", [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
    ("left", [-1.0, 0.0, 0.0], [0.0, -1.0, 0.0]),
    ("back", [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]),
    ("bottom", [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]),
    ("iso", [1.0, -1.0, 1.0], [1.0, 1.0, 0.0]),
];

/// The views a drawing shows when none are named.
pub const DEFAULT_VIEWS: [&str; 4] = ["front", "top", "right", "iso"];

/// Sheets, landscape, in millimetres.
pub const SHEETS: [(&str, f64, f64); 4] =
    [("A4", 297.0, 210.0), ("A3", 420.0, 297.0), ("A2", 594.0, 420.0), ("A1", 841.0, 594.0)];

/// Scales a drawing may be drawn at (ISO 5455), as sheet : model.
pub const SCALES: [(u32, u32); 15] = [
    (50, 1),
    (20, 1),
    (10, 1),
    (5, 1),
    (2, 1),
    (1, 1),
    (1, 2),
    (1, 5),
    (1, 10),
    (1, 20),
    (1, 50),
    (1, 100),
    (1, 200),
    (1, 500),
    (1, 1000),
];

/// File formats a drawing is written in.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Svg,
    Pdf,
    Dxf,
}

impl Format {
    /// The format a file name asks for, by its extension.
    pub fn of_path(path: &str) -> Res<Format> {
        let ext = path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
        match ext.as_str() {
            "svg" => Ok(Format::Svg),
            "pdf" => Ok(Format::Pdf),
            "dxf" => Ok(Format::Dxf),
            _ => Err(Failure::new(
                FailureCode::MalformedRequest,
                format!("{path:?}: a drawing is written as .svg, .pdf or .dxf"),
            )),
        }
    }
}

/// What a drawing shows and how.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Options {
    pub views: Vec<String>,
    pub sheet: String,
    /// Sheet : model; the largest standard scale that fits when absent.
    pub scale: Option<(u32, u32)>,
    pub hidden: bool,
    /// Title block text: what is drawn.
    pub title: String,
    /// Title block text: the document's length unit.
    pub unit: String,
    /// Title block text: the program and backend that made the drawing.
    pub made_by: String,
}

/// How a line is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pen {
    /// Visible edges and silhouettes.
    Thick,
    /// Hidden edges, dashed.
    Hidden,
    /// Dimensions, tangent edges and the title block's rules.
    Thin,
    /// The sheet's border.
    Border,
}

/// Where a text's anchor point is along its baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    Start,
    Middle,
}

/// One thing drawn on a sheet. Coordinates are millimetres from the sheet's
/// lower left corner.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Line {
        pen: Pen,
        points: Vec<[f64; 2]>,
    },
    /// A filled triangle: an arrowhead.
    Arrow {
        points: [[f64; 2]; 3],
    },
    Text {
        at: [f64; 2],
        height: f64,
        text: String,
        anchor: Anchor,
        degrees: f64,
    },
}

/// A laid-out sheet, ready to write.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub width: f64,
    pub height: f64,
    pub items: Vec<Item>,
}

/// One overall dimension written on the sheet, with the kernel's own figure
/// for the same extent (gate D6).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Dimension {
    pub axis: String,
    pub view: String,
    pub value: f64,
    pub printed: String,
    pub kernel: f64,
}

/// What was drawn, for the caller's report.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DrawnView {
    pub name: String,
    pub visible_lines: usize,
    pub hidden_lines: usize,
    /// Total length of the visible and of the hidden lines, in model units.
    pub visible_length: f64,
    pub hidden_length: f64,
    /// Width and height of the view in model units.
    pub extent: [f64; 2],
}

/// A composed sheet and what is on it.
#[derive(Debug, Clone)]
pub struct Composed {
    pub page: Page,
    pub scale: (u32, u32),
    pub views: Vec<DrawnView>,
    pub dimensions: Vec<Dimension>,
    pub diagnostics: Vec<String>,
}

/// The kernel requests for the named views, in order.
pub fn requests(names: &[String]) -> Res<Vec<ViewRequest>> {
    crate::limits::check("views", names.len(), crate::limits::VIEWS_MAX)?;
    let mut out: Vec<ViewRequest> = Vec::with_capacity(names.len());
    for n in names {
        let Some((name, toward, x)) = STANDARD_VIEWS.iter().find(|v| v.0 == n) else {
            let known: Vec<&str> = STANDARD_VIEWS.iter().map(|v| v.0).collect();
            return Err(Failure::new(
                FailureCode::MalformedRequest,
                format!("view {n:?} is not one of {}", known.join(", ")),
            ));
        };
        if out.iter().any(|v| v.name == *name) {
            return Err(Failure::new(
                FailureCode::MalformedRequest,
                format!("view {n:?} is named twice"),
            ));
        }
        out.push(ViewRequest { name: (*name).into(), toward: *toward, x: *x });
    }
    Ok(out)
}

/// A scale written as `2:1` or `1:5`, which must be one of `SCALES`.
pub fn parse_scale(text: &str) -> Res<(u32, u32)> {
    let bad = || {
        let list: Vec<String> = SCALES.iter().map(|(a, b)| format!("{a}:{b}")).collect();
        Failure::new(
            FailureCode::MalformedRequest,
            format!("scale {text:?} is not one of {}", list.join(", ")),
        )
    };
    let (a, b) = text.split_once(':').ok_or_else(bad)?;
    let pair = (a.trim().parse().map_err(|_| bad())?, b.trim().parse().map_err(|_| bad())?);
    SCALES.contains(&pair).then_some(pair).ok_or_else(bad)
}

/// A sheet by name.
pub fn sheet(name: &str) -> Res<(f64, f64)> {
    SHEETS.iter().find(|s| s.0.eq_ignore_ascii_case(name)).map(|s| (s.1, s.2)).ok_or_else(|| {
        let list: Vec<&str> = SHEETS.iter().map(|s| s.0).collect();
        Failure::new(
            FailureCode::MalformedRequest,
            format!("sheet {name:?} is not one of {}", list.join(", ")),
        )
    })
}

/// A length as a drawing prints it: to two decimals, without trailing zeros.
pub fn printed(v: f64) -> String {
    let s = format!("{v:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".into()
    } else {
        s.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_views_have_x_square_to_the_eye() {
        for (name, t, x) in STANDARD_VIEWS {
            let dot: f64 = (0..3).map(|k| t[k] * x[k]).sum();
            assert_eq!(dot, 0.0, "{name}");
        }
    }

    #[test]
    fn printed_lengths_drop_trailing_zeros() {
        assert_eq!(printed(120.0), "120");
        assert_eq!(printed(62.5), "62.5");
        assert_eq!(printed(1.23456), "1.23");
        assert_eq!(printed(-0.001), "0");
    }

    #[test]
    fn scales_and_sheets_are_checked() {
        assert_eq!(parse_scale("2:1").unwrap(), (2, 1));
        assert!(parse_scale("3:1").is_err());
        assert_eq!(sheet("a3").unwrap(), (420.0, 297.0));
        assert!(requests(&["front".into(), "front".into()]).is_err());
        assert!(requests(&["side".into()]).is_err());
    }
}
