//! Hidden lines that lie under visible ones are not drawn.
//!
//! The kernel reports a far edge as hidden even where a near edge covers it
//! exactly (the back edges of a box seen from the front). Drafting draws only
//! the visible line there, so each hidden line is cut into pieces and a piece
//! is kept only where no visible line passes within the tolerance.

use crate::geom_api::ViewLine;

/// Most grid cells the visible lines are bucketed into.
const CELLS_MAX: usize = 1 << 20;
/// Most pieces one hidden segment is cut into.
const PIECES_MAX: usize = 4096;

type Seg = [[f64; 2]; 2];

/// Visible segments bucketed by grid cell, so a point is tested only against
/// the segments that pass near it.
struct Grid {
    lo: [f64; 2],
    cell: f64,
    nx: usize,
    ny: usize,
    buckets: Vec<Vec<u32>>,
    segs: Vec<Seg>,
    /// For each segment, the line it came from.
    owner: Vec<usize>,
}

/// The cell holding coordinate `v` along an axis that starts at `lo` and has
/// `n` cells, clamped into range.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn cell_of(v: f64, lo: f64, cell: f64, n: usize) -> usize {
    let k = ((v - lo) / cell).floor();
    // Clamped to [0, n - 1] before the cast, so it neither wraps nor truncates.
    k.clamp(0.0, (n.max(1) - 1) as f64) as usize
}

impl Grid {
    fn new(segs: Vec<Seg>, owner: Vec<usize>, tol: f64) -> Grid {
        assert_eq!(segs.len(), owner.len(), "every segment has an owner");
        let mut lo = [f64::INFINITY; 2];
        let mut hi = [f64::NEG_INFINITY; 2];
        for p in segs.iter().flatten() {
            for k in 0..2 {
                lo[k] = lo[k].min(p[k] - tol);
                hi[k] = hi[k].max(p[k] + tol);
            }
        }
        if segs.is_empty() {
            (lo, hi) = ([0.0; 2], [1.0; 2]);
        }
        let span = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(tol);
        let cell = (span / 512.0).max(tol);
        let count = |k: usize| cell_of(hi[k], lo[k], cell, usize::MAX) + 1;
        let (nx, ny) = (count(0).min(1024), count(1).min(1024));
        assert!(nx * ny <= CELLS_MAX, "the grid is bounded");
        let mut buckets = vec![Vec::new(); nx * ny];
        for (i, s) in segs.iter().enumerate() {
            let (x0, x1) = (s[0][0].min(s[1][0]) - tol, s[0][0].max(s[1][0]) + tol);
            let (y0, y1) = (s[0][1].min(s[1][1]) - tol, s[0][1].max(s[1][1]) + tol);
            let (cx0, cx1) = (cell_of(x0, lo[0], cell, nx), cell_of(x1, lo[0], cell, nx));
            let (cy0, cy1) = (cell_of(y0, lo[1], cell, ny), cell_of(y1, lo[1], cell, ny));
            let id = u32::try_from(i).unwrap_or(u32::MAX);
            for cy in cy0..=cy1 {
                for cx in cx0..=cx1 {
                    buckets[cy * nx + cx].push(id);
                }
            }
        }
        Grid { lo, cell, nx, ny, buckets, segs, owner }
    }

    /// A segment of a line before `before` passes within `tol` of `p`.
    fn near(&self, p: [f64; 2], tol: f64, before: usize) -> bool {
        let cx = cell_of(p[0], self.lo[0], self.cell, self.nx);
        let cy = cell_of(p[1], self.lo[1], self.cell, self.ny);
        self.buckets[cy * self.nx + cx].iter().any(|&i| {
            let i = i as usize;
            let s = self.segs.get(i);
            self.owner.get(i).is_some_and(|o| *o < before)
                && s.is_some_and(|s| distance(p, s) <= tol)
        })
    }
}

fn distance(p: [f64; 2], s: &Seg) -> f64 {
    let (d, q) = ([s[1][0] - s[0][0], s[1][1] - s[0][1]], [p[0] - s[0][0], p[1] - s[0][1]]);
    let len2 = d[0] * d[0] + d[1] * d[1];
    let u = if len2 > 0.0 { ((q[0] * d[0] + q[1] * d[1]) / len2).clamp(0.0, 1.0) } else { 0.0 };
    (q[0] - u * d[0]).hypot(q[1] - u * d[1])
}

fn segments(line: &ViewLine) -> impl Iterator<Item = Seg> + '_ {
    line.points.windows(2).map(|w| [w[0], w[1]])
}

/// The pieces of one hidden line that no visible line covers.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn uncovered(line: &ViewLine, grid: &Grid, tol: f64, before: usize) -> Vec<ViewLine> {
    let mut out = Vec::new();
    let mut run: Vec<[f64; 2]> = Vec::new();
    // The segment the run's last point lies on: pieces of one straight
    // segment extend the run's last span rather than adding a point.
    let mut last_seg = usize::MAX;
    let lerp =
        |s: &Seg, t: f64| [s[0][0] + t * (s[1][0] - s[0][0]), s[0][1] + t * (s[1][1] - s[0][1])];
    for (si, s) in segments(line).enumerate() {
        let len = (s[1][0] - s[0][0]).hypot(s[1][1] - s[0][1]);
        // Clamped below PIECES_MAX before the cast; NaN casts to 0, then to 1.
        let pieces = ((len / (2.0 * tol)).ceil().min(PIECES_MAX as f64) as usize).max(1);
        for k in 0..pieces {
            let (t0, t1) = (k as f64 / pieces as f64, (k + 1) as f64 / pieces as f64);
            let (a, b) = (lerp(&s, t0), lerp(&s, t1));
            let covered =
                [a, lerp(&s, 0.5 * (t0 + t1)), b].iter().all(|p| grid.near(*p, tol, before));
            if covered {
                if run.len() >= 2 {
                    out.push(ViewLine { points: std::mem::take(&mut run), ..line.clone() });
                }
                run.clear();
                last_seg = usize::MAX;
                continue;
            }
            if run.last() != Some(&a) {
                if run.len() >= 2 {
                    out.push(ViewLine { points: std::mem::take(&mut run), ..line.clone() });
                }
                run = vec![a];
                last_seg = usize::MAX;
            }
            let extend = last_seg == si && run.len() >= 2;
            match run.last_mut() {
                Some(end) if extend => *end = b,
                _ => run.push(b),
            }
            last_seg = si;
        }
    }
    if run.len() >= 2 {
        out.push(ViewLine { points: run, ..line.clone() });
    }
    out
}

/// The view's lines with the parts of hidden lines that lie under visible
/// lines, or under hidden lines kept before them, removed. Visible lines are
/// returned unchanged and first.
pub fn cull_covered(lines: &[ViewLine], tol: f64) -> Vec<ViewLine> {
    assert!(tol > 0.0 && tol.is_finite(), "a culling tolerance is positive");
    let visible: Vec<ViewLine> = lines.iter().filter(|l| !l.hidden).cloned().collect();
    let segs: Vec<Seg> = visible.iter().flat_map(segments).collect();
    let grid = Grid::new(segs.clone(), vec![0; segs.len()], tol);
    let mut kept: Vec<ViewLine> = Vec::new();
    for l in lines.iter().filter(|l| l.hidden) {
        kept.extend(uncovered(l, &grid, tol, 1));
    }
    // Hidden lines drawn twice over (two holes behind one another) are drawn once.
    let mut segs = Vec::new();
    let mut owner = Vec::new();
    for (i, l) in kept.iter().enumerate() {
        for s in segments(l) {
            segs.push(s);
            owner.push(i);
        }
    }
    let hidden_grid = Grid::new(segs, owner, tol);
    let mut out = visible;
    for (i, l) in kept.iter().enumerate() {
        out.extend(uncovered(l, &hidden_grid, tol, i));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom_api::LineKind;

    fn line(hidden: bool, pts: &[[f64; 2]]) -> ViewLine {
        ViewLine { kind: LineKind::Sharp, hidden, points: pts.to_vec() }
    }

    fn length(lines: &[ViewLine], hidden: bool) -> f64 {
        let seg = |w: &[[f64; 2]]| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
        lines.iter().filter(|l| l.hidden == hidden).flat_map(|l| l.points.windows(2).map(seg)).sum()
    }

    #[test]
    fn a_hidden_line_under_a_visible_one_is_dropped() {
        let lines =
            [line(false, &[[0.0, 0.0], [10.0, 0.0]]), line(true, &[[10.0, 0.0], [0.0, 0.0]])];
        let out = cull_covered(&lines, 0.01);
        assert_eq!(length(&out, true), 0.0);
        assert_eq!(length(&out, false), 10.0);
    }

    #[test]
    fn only_the_covered_part_of_a_hidden_line_is_dropped() {
        let lines =
            [line(false, &[[0.0, 0.0], [4.0, 0.0]]), line(true, &[[0.0, 0.0], [10.0, 0.0]])];
        let out = cull_covered(&lines, 0.01);
        assert!((length(&out, true) - 6.0).abs() < 0.03, "{}", length(&out, true));
        assert!(out.iter().filter(|l| l.hidden).all(|l| l.points.iter().all(|p| p[0] >= 3.97)));
    }

    #[test]
    fn two_hidden_lines_on_top_of_each_other_are_drawn_once() {
        let lines =
            [line(true, &[[0.0, 1.0], [10.0, 1.0]]), line(true, &[[10.0, 1.0], [0.0, 1.0]])];
        let out = cull_covered(&lines, 0.01);
        assert!((length(&out, true) - 10.0).abs() < 1e-9, "{}", length(&out, true));
    }

    #[test]
    fn a_hidden_line_apart_from_every_visible_one_is_kept_whole() {
        let lines =
            [line(false, &[[0.0, 0.0], [10.0, 0.0]]), line(true, &[[0.0, 1.0], [10.0, 1.0]])];
        let out = cull_covered(&lines, 0.01);
        assert!((length(&out, true) - 10.0).abs() < 1e-9);
    }
}
