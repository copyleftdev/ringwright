//! Lays projected views out on a sheet in third-angle projection.
//!
//! Front in the middle, top above it, bottom below, right to its right, left
//! to its left, back beyond the right view, and the isometric view in the
//! upper right. Views in one column share their x mapping and views in one
//! row share their y mapping, so projection lines stay aligned.

use super::{cull_covered, Anchor, Composed, Dimension, DrawnView, Item, Options, Page, Pen};
use super::{printed, sheet, SCALES, STANDARD_VIEWS};
use crate::geom_api::{LineKind, ProjectedView, ViewLine};
use crate::schema::{Failure, FailureCode, Res};

/// Paper between views, room for a dimension.
const GAP: f64 = 22.0;
/// Margins of the area views may use; the bottom one leaves the title block clear.
const MARGIN: [f64; 4] = [15.0, 15.0, 15.0, 48.0]; // left, right, top, bottom
const BORDER: f64 = 10.0;
const DIM_OFFSET: f64 = 10.0;
const TEXT: f64 = 3.5;
const ARROW: [f64; 2] = [3.0, 0.6]; // length, half width

/// Column and row of each standard view; row 2 is the top of the sheet.
fn slot(name: &str) -> (usize, usize) {
    match name {
        "top" => (1, 2),
        "bottom" => (1, 0),
        "right" => (2, 1),
        "left" => (0, 1),
        "back" => (3, 1),
        "iso" => (3, 2),
        _ => (1, 1),
    }
}

/// A view after culling, with its extent in model units.
struct Prepared {
    name: String,
    lines: Vec<ViewLine>,
    lo: [f64; 2],
    hi: [f64; 2],
}

fn prepare(views: &[ProjectedView], tol: f64, hidden: bool) -> (Vec<Prepared>, Vec<String>) {
    let mut out = Vec::new();
    let mut notes = Vec::new();
    for v in views {
        let mut lines = cull_covered(&v.lines, tol);
        // A pictorial view is drawn without hidden lines, by convention.
        if !hidden || v.name == "iso" {
            lines.retain(|l| !l.hidden);
        }
        let mut lo = [f64::INFINITY; 2];
        let mut hi = [f64::NEG_INFINITY; 2];
        for p in lines.iter().flat_map(|l| &l.points) {
            for k in 0..2 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        if lines.is_empty() {
            notes.push(format!("view {:?} has no lines and is left out", v.name));
            continue;
        }
        out.push(Prepared { name: v.name.clone(), lines, lo, hi });
    }
    (out, notes)
}

/// Widths of the four columns and heights of the three rows, in model units.
fn cells(views: &[Prepared]) -> ([f64; 4], [f64; 3]) {
    let (mut cols, mut rows) = ([0.0f64; 4], [0.0f64; 3]);
    for v in views {
        let (c, r) = slot(&v.name);
        cols[c] = cols[c].max(v.hi[0] - v.lo[0]);
        rows[r] = rows[r].max(v.hi[1] - v.lo[1]);
    }
    (cols, rows)
}

/// Paper an arrangement of cells takes at scale `s`: the cells and the gaps
/// between the ones in use.
fn span(sizes: &[f64], s: f64, used: &[bool]) -> f64 {
    let n = used.iter().filter(|u| **u).count();
    sizes.iter().sum::<f64>() * s + GAP * n.saturating_sub(1) as f64
}

fn choose_scale(
    views: &[Prepared],
    area: [f64; 2],
    asked: Option<(u32, u32)>,
    notes: &mut Vec<String>,
) -> (u32, u32) {
    let (cols, rows) = cells(views);
    let mut used_c = [false; 4];
    let mut used_r = [false; 3];
    for v in views {
        let (c, r) = slot(&v.name);
        (used_c[c], used_r[r]) = (true, true);
    }
    let fits = |(a, b): (u32, u32)| {
        let s = f64::from(a) / f64::from(b);
        span(&cols, s, &used_c) <= area[0] && span(&rows, s, &used_r) <= area[1]
    };
    if let Some(s) = asked {
        if !fits(s) {
            notes.push(format!("at {}:{} the views do not fit the sheet", s.0, s.1));
        }
        return s;
    }
    let chosen = SCALES.iter().copied().find(|s| fits(*s));
    chosen.unwrap_or_else(|| {
        notes.push("the views do not fit the sheet even at 1:1000".into());
        (1, 1000)
    })
}

/// Where each view's model origin lands on the sheet: the view's centre goes
/// to its cell's centre.
fn place(views: &[Prepared], s: f64, area_lo: [f64; 2], area: [f64; 2]) -> Vec<[f64; 2]> {
    let (cols, rows) = cells(views);
    let (mut used_c, mut used_r) = ([false; 4], [false; 3]);
    for v in views {
        let (c, r) = slot(&v.name);
        (used_c[c], used_r[r]) = (true, true);
    }
    let starts = |sizes: &[f64], used: &[bool], total: f64, origin: f64| {
        let mut at = origin + 0.5 * (total - span(sizes, s, used));
        let mut out = Vec::with_capacity(sizes.len());
        for (size, u) in sizes.iter().zip(used) {
            out.push(at + 0.5 * size * s);
            if *u {
                at += size * s + GAP;
            }
        }
        out
    };
    let xs = starts(&cols, &used_c, area[0], area_lo[0]);
    let ys = starts(&rows, &used_r, area[1], area_lo[1]);
    views
        .iter()
        .map(|v| {
            let (c, r) = slot(&v.name);
            let centre = [0.5 * (v.lo[0] + v.hi[0]), 0.5 * (v.lo[1] + v.hi[1])];
            [xs[c] - s * centre[0], ys[r] - s * centre[1]]
        })
        .collect()
}

fn pen(l: &ViewLine) -> Pen {
    match (l.hidden, l.kind) {
        (true, _) => Pen::Hidden,
        (false, LineKind::Smooth) => Pen::Thin,
        (false, _) => Pen::Thick,
    }
}

fn arrow(tip: [f64; 2], dir: [f64; 2]) -> Item {
    let (l, w) = (ARROW[0], ARROW[1]);
    let back = [tip[0] - l * dir[0], tip[1] - l * dir[1]];
    let side = [-dir[1] * w, dir[0] * w];
    Item::Arrow {
        points: [
            tip,
            [back[0] + side[0], back[1] + side[1]],
            [back[0] - side[0], back[1] - side[1]],
        ],
    }
}

/// A dimension between `a` and `b` (on the view's edge), drawn `DIM_OFFSET`
/// away along `normal`, with its text. A span too short for arrows and text
/// between them gets its arrows outside, pointing in, and its text beyond.
fn dimension(items: &mut Vec<Item>, a: [f64; 2], b: [f64; 2], normal: [f64; 2], text: String) {
    let at = |p: [f64; 2], d: f64| [p[0] + d * normal[0], p[1] + d * normal[1]];
    for p in [a, b] {
        items
            .push(Item::Line { pen: Pen::Thin, points: vec![at(p, 1.5), at(p, DIM_OFFSET + 1.5)] });
    }
    let (da, db) = (at(a, DIM_OFFSET), at(b, DIM_OFFSET));
    let len = (db[0] - da[0]).hypot(db[1] - da[1]).max(1e-9);
    let dir = [(db[0] - da[0]) / len, (db[1] - da[1]) / len];
    let room = 2.0 * ARROW[0] + 0.6 * TEXT * text.chars().count() as f64 + 2.0;
    let along = |p: [f64; 2], d: f64| [p[0] + d * dir[0], p[1] + d * dir[1]];
    let horizontal = dir[0].abs() >= dir[1].abs();
    let degrees = if horizontal { 0.0 } else { 90.0 };
    let up = if horizontal { [0.0, 1.0] } else { [-1.0, 0.0] };
    let (anchor, base) = if len >= room {
        items.push(Item::Line { pen: Pen::Thin, points: vec![da, db] });
        items.push(arrow(db, dir));
        items.push(arrow(da, [-dir[0], -dir[1]]));
        (Anchor::Middle, [0.5 * (da[0] + db[0]), 0.5 * (da[1] + db[1])])
    } else {
        let tail = 2.0 * ARROW[0];
        items.push(Item::Line { pen: Pen::Thin, points: vec![along(da, -tail), along(db, tail)] });
        items.push(arrow(db, [-dir[0], -dir[1]]));
        items.push(arrow(da, dir));
        (Anchor::Start, along(db, tail + 1.0))
    };
    let at_text = [base[0] + 1.2 * up[0], base[1] + 1.2 * up[1]];
    items.push(Item::Text { at: at_text, height: TEXT, text, anchor, degrees });
}

/// The world axis (0 x, 1 y, 2 z) a view's drawing axis runs along, and
/// whether it runs that way or backwards.
fn world_axis(view: &str, vertical: bool) -> Option<usize> {
    let (_, t, x) = STANDARD_VIEWS.iter().find(|v| v.0 == view)?;
    let y = [t[1] * x[2] - t[2] * x[1], t[2] * x[0] - t[0] * x[2], t[0] * x[1] - t[1] * x[0]];
    let d = if vertical { y } else { *x };
    let k = (0..3).find(|&k| d[k].abs() > 0.999)?;
    Some(k)
}

/// Each world axis's overall extent, dimensioned once on the first
/// orthographic view that shows it.
fn dimensions(
    views: &[Prepared],
    origins: &[[f64; 2]],
    s: f64,
    kernel: [f64; 3],
    items: &mut Vec<Item>,
) -> Vec<Dimension> {
    let order = ["front", "top", "right", "left", "back", "bottom"];
    let mut done = [false; 3];
    let mut out = Vec::new();
    for name in order {
        let Some(i) = views.iter().position(|v| v.name == name) else { continue };
        let (v, o) = (&views[i], origins[i]);
        let map = |p: [f64; 2]| [o[0] + s * p[0], o[1] + s * p[1]];
        for vertical in [false, true] {
            let Some(axis) = world_axis(name, vertical).filter(|a| !done[*a]) else { continue };
            done[axis] = true;
            let k = usize::from(vertical);
            let value = v.hi[k] - v.lo[k];
            let (a, b, normal) = if vertical {
                (map([v.lo[0], v.lo[1]]), map([v.lo[0], v.hi[1]]), [-1.0, 0.0])
            } else {
                (map([v.lo[0], v.lo[1]]), map([v.hi[0], v.lo[1]]), [0.0, -1.0])
            };
            dimension(items, a, b, normal, printed(value));
            let axis_name = ["x", "y", "z"][axis].to_string();
            out.push(Dimension {
                axis: axis_name,
                view: name.into(),
                value,
                printed: printed(value),
                kernel: kernel[axis],
            });
        }
    }
    out
}

fn frame(items: &mut Vec<Item>, w: f64, h: f64, opts: &Options, scale: (u32, u32)) {
    let b = BORDER;
    let rect =
        |x0: f64, y0: f64, x1: f64, y1: f64| vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]];
    items.push(Item::Line { pen: Pen::Border, points: rect(b, b, w - b, h - b) });
    let (x0, x1, y0, y1) = (w - b - 170.0, w - b, b, b + 30.0);
    items.push(Item::Line { pen: Pen::Thin, points: rect(x0, y0, x1, y1) });
    for y in [y0 + 10.0, y0 + 20.0] {
        items.push(Item::Line { pen: Pen::Thin, points: vec![[x0, y], [x1, y]] });
    }
    let text = |at: [f64; 2], height: f64, text: String| Item::Text {
        at,
        height,
        text,
        anchor: Anchor::Start,
        degrees: 0.0,
    };
    items.push(text([x0 + 3.0, y0 + 22.5], 5.0, opts.title.clone()));
    let line2 = format!(
        "SCALE {}:{}   UNITS {}   THIRD ANGLE PROJECTION   SHEET {}",
        scale.0, scale.1, opts.unit, opts.sheet
    );
    items.push(text([x0 + 3.0, y0 + 13.0], 3.2, line2));
    items.push(text([x0 + 3.0, y0 + 3.5], 2.5, opts.made_by.clone()));
}

fn length(lines: &[ViewLine], hidden: bool) -> f64 {
    let seg = |w: &[[f64; 2]]| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
    let lengths =
        lines.iter().filter(|l| l.hidden == hidden).flat_map(|l| l.points.windows(2).map(seg));
    lengths.fold(0.0, |a, b| a + b)
}

/// Lays the projected views out on the sheet and dimensions them.
/// `tol` is how close a hidden line may be to a visible one and still count
/// as under it; `kernel_extent` is the kernel's bounding box size per axis.
pub fn compose(
    views: &[ProjectedView],
    kernel_extent: [f64; 3],
    tol: f64,
    opts: &Options,
) -> Res<Composed> {
    let (w, h) = sheet(&opts.sheet)?;
    let (prepared, mut diagnostics) = prepare(views, tol, opts.hidden);
    if prepared.is_empty() {
        return Err(Failure::new(FailureCode::InvalidGeometry, "no view has anything to draw"));
    }
    let area_lo = [MARGIN[0], MARGIN[3]];
    let area = [w - MARGIN[0] - MARGIN[1], h - MARGIN[2] - MARGIN[3]];
    let scale = choose_scale(&prepared, area, opts.scale, &mut diagnostics);
    let s = f64::from(scale.0) / f64::from(scale.1);
    let origins = place(&prepared, s, area_lo, area);
    let mut items = Vec::new();
    for (v, o) in prepared.iter().zip(&origins) {
        for l in &v.lines {
            let points = l.points.iter().map(|p| [o[0] + s * p[0], o[1] + s * p[1]]).collect();
            items.push(Item::Line { pen: pen(l), points });
        }
    }
    let dims = dimensions(&prepared, &origins, s, kernel_extent, &mut items);
    frame(&mut items, w, h, opts, scale);
    let drawn = prepared
        .iter()
        .map(|v| DrawnView {
            name: v.name.clone(),
            visible_lines: v.lines.iter().filter(|l| !l.hidden).count(),
            hidden_lines: v.lines.iter().filter(|l| l.hidden).count(),
            visible_length: length(&v.lines, false),
            hidden_length: length(&v.lines, true),
            extent: [v.hi[0] - v.lo[0], v.hi[1] - v.lo[1]],
        })
        .collect();
    let page = Page { width: w, height: h, items };
    Ok(Composed { page, scale, views: drawn, dimensions: dims, diagnostics })
}
