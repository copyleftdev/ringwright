//! Sketch constraint solver: damped Gauss-Newton over point coordinates.
//!
//! A sketch is first split into parts that can be solved one after another
//! (see `decompose`): a dimension chain becomes a chain of small systems, and
//! two outlines that share only a fixed point become two. Each part is solved
//! by the same Gauss-Newton as the whole would be. When a part does not come
//! out cleanly the sketch is solved whole, as it always was, which is also
//! where a conflict is diagnosed.
//!
//! Returns solved geometry, residuals, remaining degrees of freedom and the
//! constraints that cannot be satisfied. Solving starts from the previous
//! solution and a profile whose orientation flips is rejected.

use crate::chirality::{self, Handedness};
use crate::decompose::Block;
use crate::doc::{Constraint, Sketch};
use crate::limits::{self, SOLVER_ITERATIONS_MAX};
use crate::schema::{Failure, FailureCode, Res};
use nalgebra::{DMatrix, DVector};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Solution {
    pub points: BTreeMap<String, [f64; 2]>,
    pub max_residual: f64,
    pub degrees_of_freedom: usize,
    pub iterations: usize,
    /// How the sketch was split to be solved.
    #[serde(default)]
    pub decomposition: Decomposition,
    /// How the solution was held to the handedness of the drawing.
    #[serde(default)]
    pub handedness: Handedness,
}

pub fn signed_area(poly: &[[f64; 2]]) -> f64 {
    let mut a = 0.0;
    for (p, q) in poly.iter().zip(poly.iter().cycle().skip(1)) {
        a += p[0] * q[1] - q[0] * p[1];
    }
    0.5 * a
}

/// One constraint with its point names resolved to point indices.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Equation {
    Fix {
        p: usize,
        at: [f64; 2],
    },
    Horizontal {
        a: usize,
        b: usize,
    },
    Vertical {
        a: usize,
        b: usize,
    },
    DistanceX {
        a: usize,
        b: usize,
        value: f64,
    },
    DistanceY {
        a: usize,
        b: usize,
        value: f64,
    },
    Distance {
        a: usize,
        b: usize,
        value: f64,
    },
    Midpoint {
        a: usize,
        b: usize,
        at: usize,
    },
    /// |ab| = |cd|. Every arc contributes one: its centre is as far from its
    /// start as from its end.
    EqualDistance {
        a: usize,
        b: usize,
        c: usize,
        d: usize,
    },
    /// ab is perpendicular to cd. A line tangent to a circle is perpendicular
    /// to the radius at the point where they touch.
    Perpendicular {
        a: usize,
        b: usize,
        c: usize,
        d: usize,
    },
    Parallel {
        a: usize,
        b: usize,
        c: usize,
        d: usize,
    },
    Collinear {
        a: usize,
        b: usize,
        c: usize,
    },
    /// c is `value` to the left of the direction ab.
    LineDistance {
        a: usize,
        b: usize,
        c: usize,
        value: f64,
    },
    /// The arc about `centre` from `from` round to `to` is `value` long.
    ArcLength {
        centre: usize,
        from: usize,
        to: usize,
        value: f64,
        clockwise: bool,
    },
    /// The angle from ab round to cd, counter-clockwise.
    Angle {
        a: usize,
        b: usize,
        c: usize,
        d: usize,
        radians: f64,
    },
}

fn unknown_point(feature: &str, name: &str) -> Failure {
    Failure::new(
        FailureCode::UnknownReference,
        format!("sketch {feature} refers to unknown point {name:?}"),
    )
    .with(json!({ "feature": feature, "point": name }))
}

/// Resolves every name the sketch uses. Equation `i` belongs to constraint
/// `i`; the equations after those belong to the arcs, in order.
/// How far past half a turn, in radians, an arc's end may be from where its
/// length puts it and still be brought back the way it came.
const ARC_JUMP_PAST_HALF_TURN: f64 = 0.25;

fn compile(feature: &str, sketch: &Sketch, values: &[f64]) -> Res<Vec<Equation>> {
    // BTreeMap keys are sorted, so a point's index is its rank among the names.
    let names: Vec<&String> = sketch.points.keys().collect();
    let idx = |n: &String| names.binary_search(&n).map_err(|_| unknown_point(feature, n));
    for n in sketch.profiles.values().chain(sketch.point_sets.values()).flatten() {
        idx(n)?;
    }
    let mut out = Vec::with_capacity(sketch.constraints.len() + sketch.arcs.len());
    for (c, value) in sketch.constraints.iter().zip(values) {
        let value = *value;
        out.push(match c {
            Constraint::Fix { p, at } => Equation::Fix { p: idx(p)?, at: *at },
            Constraint::Horizontal { a, b } => Equation::Horizontal { a: idx(a)?, b: idx(b)? },
            Constraint::Vertical { a, b } => Equation::Vertical { a: idx(a)?, b: idx(b)? },
            Constraint::DistanceX { a, b, .. } => {
                Equation::DistanceX { a: idx(a)?, b: idx(b)?, value }
            }
            Constraint::DistanceY { a, b, .. } => {
                Equation::DistanceY { a: idx(a)?, b: idx(b)?, value }
            }
            Constraint::Distance { a, b, .. } => {
                Equation::Distance { a: idx(a)?, b: idx(b)?, value }
            }
            Constraint::Radius { center, at, .. } => {
                Equation::Distance { a: idx(center)?, b: idx(at)?, value }
            }
            Constraint::Midpoint { a, b, at } => {
                Equation::Midpoint { a: idx(a)?, b: idx(b)?, at: idx(at)? }
            }
            Constraint::EqualDistance { a, b, u, v } => {
                Equation::EqualDistance { a: idx(a)?, b: idx(b)?, c: idx(u)?, d: idx(v)? }
            }
            Constraint::Perpendicular { a, b, u, v } => {
                Equation::Perpendicular { a: idx(a)?, b: idx(b)?, c: idx(u)?, d: idx(v)? }
            }
            Constraint::Tangent { a, b, center, at } => {
                Equation::Perpendicular { a: idx(a)?, b: idx(b)?, c: idx(center)?, d: idx(at)? }
            }
            Constraint::Parallel { a, b, u, v } => {
                Equation::Parallel { a: idx(a)?, b: idx(b)?, c: idx(u)?, d: idx(v)? }
            }
            Constraint::Collinear { a, b, on } => {
                Equation::Collinear { a: idx(a)?, b: idx(b)?, c: idx(on)? }
            }
            Constraint::PointLineDistance { p, a, b, .. } => {
                Equation::LineDistance { a: idx(a)?, b: idx(b)?, c: idx(p)?, value }
            }
            Constraint::ArcLength { center, from, to, clockwise, .. } => Equation::ArcLength {
                centre: idx(center)?,
                from: idx(from)?,
                to: idx(to)?,
                value,
                clockwise: *clockwise,
            },
            Constraint::Angle { a, b, u, v, .. } => Equation::Angle {
                a: idx(a)?,
                b: idx(b)?,
                c: idx(u)?,
                d: idx(v)?,
                radians: value.to_radians(),
            },
        });
    }
    for arc in &sketch.arcs {
        let (centre, from, to) = (idx(&arc.center)?, idx(&arc.from)?, idx(&arc.to)?);
        out.push(Equation::EqualDistance { a: centre, b: from, c: centre, d: to });
    }
    assert_eq!(out.len(), sketch.constraints.len() + sketch.arcs.len());
    Ok(out)
}

/// The residual of one equation. Every row is a length, so that one
/// tolerance serves them all: an angular condition is measured as how far
/// the end of one line is from where it should be.
fn rows(e: &Equation, p: &dyn Fn(usize) -> [f64; 2]) -> Vec<f64> {
    let d = |a: usize, b: usize| [p(b)[0] - p(a)[0], p(b)[1] - p(a)[1]];
    let length = |v: [f64; 2]| v[0].hypot(v[1]);
    let dot = |u: [f64; 2], v: [f64; 2]| u[0] * v[0] + u[1] * v[1];
    let cross = |u: [f64; 2], v: [f64; 2]| u[0] * v[1] - u[1] * v[0];
    // Dividing by one line's length turns a product into a distance.
    let over = |v: [f64; 2]| length(v).max(f64::MIN_POSITIVE);
    match *e {
        Equation::Fix { p: n, at } => vec![p(n)[0] - at[0], p(n)[1] - at[1]],
        Equation::Horizontal { a, b } => vec![d(a, b)[1]],
        Equation::Vertical { a, b } => vec![d(a, b)[0]],
        Equation::DistanceX { a, b, value } => vec![d(a, b)[0] - value],
        Equation::DistanceY { a, b, value } => vec![d(a, b)[1] - value],
        Equation::Distance { a, b, value } => vec![length(d(a, b)) - value],
        Equation::Midpoint { a, b, at } => {
            vec![p(a)[0] + p(b)[0] - 2.0 * p(at)[0], p(a)[1] + p(b)[1] - 2.0 * p(at)[1]]
        }
        Equation::EqualDistance { a, b, c, d: e } => vec![length(d(a, b)) - length(d(c, e))],
        Equation::Perpendicular { a, b, c, d: e } => vec![dot(d(a, b), d(c, e)) / over(d(a, b))],
        Equation::Parallel { a, b, c, d: e } => vec![cross(d(a, b), d(c, e)) / over(d(a, b))],
        Equation::Collinear { a, b, c } => vec![cross(d(a, b), d(a, c)) / over(d(a, b))],
        Equation::LineDistance { a, b, c, value } => {
            vec![cross(d(a, b), d(a, c)) / over(d(a, b)) - value]
        }
        Equation::ArcLength { centre, from, to, value, clockwise } => {
            // How far round `to` is from where the length puts it, as a length
            // along the arc, so it is smooth at the answer. An angle has to jump
            // somewhere on the circle. The jump is put a little past half a turn,
            // not at it: an end drawn exactly opposite its place is a likely
            // drawing, and at the jump the solver cannot tell which way to go.
            let (u, v) = (d(centre, from), d(centre, to));
            let radius = over(u);
            let turned = cross(u, v).atan2(dot(u, v)) * if clockwise { -1.0 } else { 1.0 };
            let low = ARC_JUMP_PAST_HALF_TURN - std::f64::consts::PI;
            let off = (turned - value / radius - low).rem_euclid(std::f64::consts::TAU) + low;
            vec![radius * off]
        }
        Equation::Angle { a, b, c, d: e, radians } => {
            let (u, v) = (d(a, b), d(c, e));
            vec![(cross(u, v) * radians.cos() - dot(u, v) * radians.sin()) / over(u)]
        }
    }
}

/// Residuals, with the index of the equation each row belongs to.
fn residuals(equations: &[Equation], x: &DVector<f64>) -> (DVector<f64>, Vec<usize>) {
    let p = |i: usize| [x[2 * i], x[2 * i + 1]];
    let mut r = Vec::new();
    let mut owner = Vec::new();
    for (ci, e) in equations.iter().enumerate() {
        let rows = rows(e, &p);
        owner.extend(std::iter::repeat_n(ci, rows.len()));
        r.extend(rows);
    }
    (DVector::from_vec(r), owner)
}

/// Central-difference Jacobian of the residuals.
fn jacobian(equations: &[Equation], x: &DVector<f64>) -> DMatrix<f64> {
    const STEP: f64 = 1e-6;
    let rows = residuals(equations, x).0.len();
    let mut j = DMatrix::zeros(rows, x.len());
    for k in 0..x.len() {
        let (mut hi, mut lo) = (x.clone(), x.clone());
        hi[k] += STEP;
        lo[k] -= STEP;
        let d = (residuals(equations, &hi).0 - residuals(equations, &lo).0) / (2.0 * STEP);
        j.set_column(k, &d);
    }
    j
}

/// Gauss-Newton with minimum-norm steps, so under-constrained points stay
/// where they were. Returns the Jacobian rank and the iterations used.
fn iterate(equations: &[Equation], x: &mut DVector<f64>) -> Res<(usize, usize)> {
    let mut rank = 0;
    for iteration in 1..=SOLVER_ITERATIONS_MAX {
        let (r, _) = residuals(equations, x);
        let svd = jacobian(equations, x).svd(true, true);
        let eps = 1e-9 * svd.singular_values.max().max(1.0);
        rank = svd.rank(eps);
        let step = svd.solve(&r, eps).map_err(Failure::internal)?;
        *x -= &step;
        if step.amax() < 1e-13 {
            return Ok((rank, iteration));
        }
    }
    Ok((rank, SOLVER_ITERATIONS_MAX))
}

/// The unknowns each row of an equation involves: `2 i` is the x of point
/// `i` and `2 i + 1` its y. One list per row, in the order `rows` gives them.
fn touches(e: &Equation) -> Vec<Vec<usize>> {
    let (x, y) = (|i: usize| 2 * i, |i: usize| 2 * i + 1);
    let both = |points: &[usize]| points.iter().flat_map(|i| [x(*i), y(*i)]).collect::<Vec<_>>();
    match *e {
        Equation::Fix { p, .. } => vec![vec![x(p)], vec![y(p)]],
        Equation::Horizontal { a, b } | Equation::DistanceY { a, b, .. } => vec![vec![y(a), y(b)]],
        Equation::Vertical { a, b } | Equation::DistanceX { a, b, .. } => vec![vec![x(a), x(b)]],
        Equation::Distance { a, b, .. } => vec![both(&[a, b])],
        Equation::Midpoint { a, b, at } => vec![vec![x(a), x(b), x(at)], vec![y(a), y(b), y(at)]],
        Equation::EqualDistance { a, b, c, d }
        | Equation::Perpendicular { a, b, c, d }
        | Equation::Parallel { a, b, c, d }
        | Equation::Angle { a, b, c, d, .. } => vec![both(&[a, b, c, d])],
        Equation::Collinear { a, b, c } | Equation::LineDistance { a, b, c, .. } => {
            vec![both(&[a, b, c])]
        }
        Equation::ArcLength { centre, from, to, .. } => vec![both(&[centre, from, to])],
    }
}

/// Every row of the system: the unknowns it touches, and the equation and
/// the row within it that it is.
fn row_table(equations: &[Equation]) -> (Vec<Vec<usize>>, Vec<(usize, usize)>) {
    let mut incidence = Vec::new();
    let mut origin = Vec::new();
    for (ei, e) in equations.iter().enumerate() {
        for (k, mut vars) in touches(e).into_iter().enumerate() {
            vars.sort_unstable();
            vars.dedup();
            incidence.push(vars);
            origin.push((ei, k));
        }
    }
    (incidence, origin)
}

/// The residuals of some rows of the system. `rows` are (equation, row
/// within it), in the order `row_table` lists them.
fn part_residuals(
    equations: &[Equation],
    rows: &[(usize, usize)],
    x: &DVector<f64>,
) -> DVector<f64> {
    let p = |i: usize| [x[2 * i], x[2 * i + 1]];
    let mut out = Vec::with_capacity(rows.len());
    let mut held: Option<(usize, Vec<f64>)> = None;
    for &(ei, k) in rows {
        // Two rows of one equation are neighbours: work it out once.
        if held.as_ref().is_none_or(|(e, _)| *e != ei) {
            held = Some((ei, self::rows(&equations[ei], &p)));
        }
        out.push(held.as_ref().and_then(|(_, values)| values.get(k)).copied().unwrap_or(f64::NAN));
    }
    DVector::from_vec(out)
}

/// What solving one part of the system came to.
struct PartOutcome {
    rank: usize,
    iterations: usize,
    /// The largest residual among the part's rows afterwards.
    residual: f64,
}

/// What the limit on a part's size is called in a failure.
const COUPLED: &str = "sketch unknowns that must be solved together";

/// Gauss-Newton on some rows for some unknowns, the rest of `x` held as it
/// is. Steps are minimum-norm, so what the rows leave free stays put.
fn solve_part(
    equations: &[Equation],
    rows: &[(usize, usize)],
    vars: &[usize],
    x: &mut DVector<f64>,
) -> Res<PartOutcome> {
    const STEP: f64 = 1e-6;
    let mut outcome = PartOutcome { rank: 0, iterations: 0, residual: 0.0 };
    if rows.is_empty() || vars.is_empty() {
        return Ok(outcome);
    }
    limits::check(COUPLED, vars.len(), limits::SKETCH_COUPLED_UNKNOWNS_MAX)?;
    for iteration in 1..=SOLVER_ITERATIONS_MAX {
        outcome.iterations = iteration;
        let r = part_residuals(equations, rows, x);
        let mut j = DMatrix::zeros(rows.len(), vars.len());
        for (column, &v) in vars.iter().enumerate() {
            let at = x[v];
            x[v] = at + STEP;
            let above = part_residuals(equations, rows, x);
            x[v] = at - STEP;
            let below = part_residuals(equations, rows, x);
            x[v] = at;
            j.set_column(column, &((above - below) / (2.0 * STEP)));
        }
        let svd = j.svd(true, true);
        let eps = 1e-9 * svd.singular_values.max().max(1.0);
        outcome.rank = svd.rank(eps);
        let step = svd.solve(&r, eps).map_err(Failure::internal)?;
        for (column, &v) in vars.iter().enumerate() {
            x[v] -= step[column];
        }
        if step.amax() < 1e-13 {
            break;
        }
    }
    outcome.residual = part_residuals(equations, rows, x).amax();
    Ok(outcome)
}

/// How a sketch was solved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decomposition {
    /// Parts solved one after another; 1 when the sketch was solved whole.
    pub parts: usize,
    /// Unknowns in the largest part.
    pub largest_part: usize,
}

/// Solves the system part by part, in the order `decompose::plan` gives:
/// the over-determined part, each square block, the under-determined part.
/// Returns the degrees of freedom left, the iterations used and how it was
/// split.
///
/// A square block can be short of rank although it has as many equations as
/// unknowns: two of them say the same thing. What the blocks before it found
/// still stands, because they depend on nothing later. That block and
/// everything after it are then solved together as one part, where the rank
/// is counted from the numbers.
///
/// `None` when rows are left unsatisfied. The caller then solves the system
/// whole, which also yields the diagnosis.
fn solve_in_parts(
    equations: &[Equation],
    x: &mut DVector<f64>,
    tol: f64,
) -> Res<Option<(usize, usize, Decomposition)>> {
    let (incidence, origin) = row_table(equations);
    // Equations beyond what the unknowns need usually repeat what the others
    // imply: an arc's centre that two midpoints already place. Setting them
    // aside keeps them from tying the parts they touch into one. That is
    // sound when what is left settles every unknown and the result satisfies
    // the spare equations too; otherwise they take their place in the plan.
    let spare = crate::decompose::spare_rows(&incidence, x.len());
    if !spare.is_empty() {
        let start = x.clone();
        let mut lean = incidence.clone();
        for &row in &spare {
            lean[row].clear();
        }
        let aside: Vec<(usize, usize)> = spare.iter().map(|r| origin[*r]).collect();
        if let Some(solved) = solve_staged(equations, (&lean, &origin), x, tol)? {
            if solved.0 == 0 && part_residuals(equations, &aside, x).amax() <= tol {
                return Ok(Some(solved));
            }
        }
        *x = start;
    }
    solve_staged(equations, (&incidence, &origin), x, tol)
}

/// `solve_in_parts` for one table of rows: `table` is what each row touches
/// and which equation it is. A row that touches nothing is left out.
fn solve_staged(
    equations: &[Equation],
    table: (&[Vec<usize>], &[(usize, usize)]),
    x: &mut DVector<f64>,
    tol: f64,
) -> Res<Option<(usize, usize, Decomposition)>> {
    let (incidence, origin) = table;
    let plan = crate::decompose::plan(incidence, x.len());
    let rows_of = |block: &Block| block.rows.iter().map(|r| origin[*r]).collect::<Vec<_>>();
    let stages: Vec<&Block> = std::iter::once(&plan.over)
        .chain(plan.square.iter())
        .chain(std::iter::once(&plan.under))
        .filter(|b| !b.vars.is_empty())
        .collect();
    let start = x.clone();
    let mut split = Decomposition::default();
    let (mut free, mut iterations) = (0, 0);
    let mut tally = |block: &Block, outcome: &PartOutcome| {
        free += block.vars.len() - outcome.rank;
        iterations += outcome.iterations;
        split.parts += 1;
        split.largest_part = split.largest_part.max(block.vars.len());
    };
    for (at, block) in stages.iter().enumerate() {
        let outcome = solve_part(equations, &rows_of(block), &block.vars, x)?;
        // Only a square block is expected to settle every unknown it has.
        let square = block.rows.len() == block.vars.len() && at > 0;
        // NaN compares false: written so that it counts as unsatisfied.
        let clean = outcome.residual <= tol && !(square && outcome.rank < block.vars.len());
        if clean {
            tally(block, &outcome);
            continue;
        }
        // This block and all after it, together, from where they were drawn.
        let mut rest = Block::default();
        for later in &stages[at..] {
            rest.rows.extend(&later.rows);
            rest.vars.extend(&later.vars);
        }
        rest.rows.sort_unstable();
        rest.vars.sort_unstable();
        if rest.vars.len() > limits::SKETCH_COUPLED_UNKNOWNS_MAX {
            // Too much to solve as one. The stages after this one are solved in
            // turn on what it left, so that what stays unsatisfied is this
            // stage's own trouble and not everything drawn after it.
            for later in &stages[at + 1..] {
                solve_part(equations, &rows_of(later), &later.vars, x)?;
            }
            return Ok(None);
        }
        for &v in &rest.vars {
            x[v] = start[v];
        }
        let outcome = solve_part(equations, &rows_of(&rest), &rest.vars, x)?;
        if outcome.residual.is_nan() || outcome.residual > tol {
            return Ok(None);
        }
        tally(&rest, &outcome);
        break;
    }
    Ok(Some((free, iterations, split)))
}

/// The constraints whose residual is above tolerance, as a failure.
fn conflict(
    feature: &str,
    sketch: &Sketch,
    r: &DVector<f64>,
    owner: &[usize],
    tol: f64,
) -> Failure {
    let worst = |equation: usize| {
        r.iter()
            .zip(owner)
            .filter(|(_, o)| **o == equation)
            .map(|(v, _)| v.abs())
            .fold(0.0, f64::max)
    };
    let mut conflicting: Vec<serde_json::Value> = Vec::new();
    for (ci, c) in sketch.constraints.iter().enumerate() {
        if worst(ci) > tol {
            conflicting.push(json!({ "index": ci, "constraint": c, "residual": worst(ci) }));
        }
    }
    // An arc's own condition: its centre is equally far from both its ends.
    for (k, arc) in sketch.arcs.iter().enumerate() {
        let residual = worst(sketch.constraints.len() + k);
        if residual > tol {
            conflicting.push(json!({ "arc": k, "definition": arc, "residual": residual }));
        }
    }
    let max_residual = r.amax();
    Failure::new(
        FailureCode::ConstraintConflict,
        format!("sketch {feature} cannot satisfy {} constraint(s)", conflicting.len()),
    )
    .with(json!({ "feature": feature, "max_residual": max_residual, "conflicting": conflicting }))
}

/// Rejects a solve that turned a profile inside out.
fn check_orientation(
    feature: &str,
    sketch: &Sketch,
    solved: &BTreeMap<String, [f64; 2]>,
    tol: f64,
) -> Res<()> {
    for (role, names) in &sketch.profiles {
        let before: Vec<[f64; 2]> =
            names.iter().filter_map(|n| sketch.points.get(n).copied()).collect();
        let after: Vec<[f64; 2]> = names.iter().filter_map(|n| solved.get(n).copied()).collect();
        assert_eq!(before.len(), names.len(), "profile names were validated by compile");
        assert_eq!(after.len(), names.len());
        let (a0, a1) = (signed_area(&before), signed_area(&after));
        if a0.abs() > tol && a0.signum() != a1.signum() {
            return Err(Failure::new(
                FailureCode::BranchFlip,
                format!("profile {feature}/{role} changed orientation during the solve"),
            )
            .with(
                json!({ "feature": feature, "role": role, "area_before": a0, "area_after": a1 }),
            ));
        }
    }
    // An arc whose centre crosses its chord bulges the other way.
    for (k, arc) in sketch.arcs.iter().enumerate() {
        let side = |points: &BTreeMap<String, [f64; 2]>| {
            let at = |name: &String| points.get(name).copied().unwrap_or([0.0; 2]);
            let (c, from, to) = (at(&arc.center), at(&arc.from), at(&arc.to));
            (from[0] - c[0]) * (to[1] - c[1]) - (from[1] - c[1]) * (to[0] - c[0])
        };
        let (before, after) = (side(&sketch.points), side(solved));
        if before.abs() > tol && after.abs() > tol && before.signum() != after.signum() {
            return Err(Failure::new(
                FailureCode::BranchFlip,
                format!(
                    "arc {k} of sketch {feature} flipped to the other side of its chord: its \
                     centre was solved across the line through its ends from where it was \
                     drawn. Start the centre nearer its intended place, or constrain it"
                ),
            )
            .with(json!({ "feature": feature, "arc": k, "definition": arc })));
        }
    }
    Ok(())
}

/// When each point is solved: the place in the plan of the later of its two
/// coordinates. Points solved together share a place.
fn solve_order(equations: &[Equation], points: usize) -> Vec<usize> {
    let (incidence, _) = row_table(equations);
    let plan = crate::decompose::plan(&incidence, 2 * points);
    let mut order = vec![0; points];
    let stages =
        std::iter::once(&plan.over).chain(plan.square.iter()).chain(std::iter::once(&plan.under));
    for (place, block) in stages.enumerate() {
        for &v in &block.vars {
            order[v / 2] = order[v / 2].max(place);
        }
    }
    order
}

/// Solves the system from where `x` stands: in parts when asked and when
/// that comes out cleanly, whole otherwise. Returns the degrees of freedom
/// left, the iterations used and how the system was split.
fn solve_system(
    equations: &[Equation],
    x: &mut DVector<f64>,
    tol: f64,
    in_parts: bool,
) -> Res<(usize, usize, Decomposition)> {
    let start = x.clone();
    let parts = match in_parts {
        true => solve_in_parts(equations, x, tol)?,
        false => None,
    };
    if let Some(solved) = parts {
        return Ok(solved);
    }
    if x.len() > limits::SKETCH_COUPLED_UNKNOWNS_MAX {
        // Too big to solve whole. If rows are left unsatisfied, `x` stands where
        // the parts got to and the caller reports those rows; if none are, the
        // sketch has a part that is itself too big.
        let r = residuals(equations, x).0;
        if r.is_empty() || r.amax() <= tol {
            limits::check(COUPLED, x.len(), limits::SKETCH_COUPLED_UNKNOWNS_MAX)?;
        }
        return Ok((0, 0, Decomposition::default()));
    }
    // Whole, from where the sketch stood.
    *x = start;
    let (rank, iterations) = iterate(equations, x)?;
    assert!(rank <= x.len());
    Ok((x.len() - rank, iterations, Decomposition { parts: 1, largest_part: x.len() }))
}

/// Solves a sketch. `values[i]` is the evaluated dimension of constraint `i`
/// (ignored for constraints without one).
pub fn solve(feature: &str, sketch: &Sketch, values: &[f64], tol: f64) -> Res<Solution> {
    solve_with(feature, sketch, values, tol, true)
}

/// `solve`, with the choice of splitting the sketch into parts or not.
fn solve_with(
    feature: &str,
    sketch: &Sketch,
    values: &[f64],
    tol: f64,
    in_parts: bool,
) -> Res<Solution> {
    assert_eq!(values.len(), sketch.constraints.len(), "one value per constraint");
    assert!(tol > 0.0);
    limits::check("sketch points", sketch.points.len(), limits::SKETCH_POINTS_MAX)?;
    limits::check("sketch constraints", sketch.constraints.len(), limits::SKETCH_CONSTRAINTS_MAX)?;
    let equations = compile(feature, sketch, values)?;

    let mut x = DVector::from_iterator(
        2 * sketch.points.len(),
        sketch.points.values().flat_map(|p| [p[0], p[1]]),
    );
    let drawn = x.clone();
    let mut outcome = solve_system(&equations, &mut x, tol, in_parts)?;

    let (r, owner) = residuals(&equations, &x);
    let max_residual = if r.is_empty() { 0.0 } else { r.amax() };
    if max_residual.is_nan() || max_residual > tol {
        return Err(conflict(feature, sketch, &r, &owner, tol));
    }

    // Of the solutions the constraints allow, the one the drawing means.
    let mut resolve = |trial: &mut DVector<f64>| {
        let solved = solve_system(&equations, trial, tol, in_parts).is_ok();
        let r = residuals(&equations, trial).0;
        solved && (r.is_empty() || r.amax() <= tol)
    };
    let order = solve_order(&equations, sketch.points.len());
    let handedness = chirality::keep(&equations, &order, &drawn, &mut x, tol, &mut resolve);
    if handedness.restored > 0 {
        outcome = solve_system(&equations, &mut x, tol, in_parts)?;
    }
    if handedness.angle_reversed {
        return Err(Failure::new(
            FailureCode::BranchFlip,
            format!(
                "sketch {feature}: an angle can only be met half a turn from what was asked; \
                 the other constraints leave no room for the angle itself"
            ),
        )
        .with(json!({ "feature": feature, "forced": handedness.forced })));
    }
    let (free, iterations, decomposition) = outcome;
    let max_residual = match residuals(&equations, &x).0 {
        r if r.is_empty() => 0.0,
        r => r.amax(),
    };

    let points: BTreeMap<String, [f64; 2]> = sketch
        .points
        .keys()
        .enumerate()
        .map(|(i, n)| (n.clone(), [x[2 * i], x[2 * i + 1]]))
        .collect();
    assert_eq!(points.len(), sketch.points.len());
    check_orientation(feature, sketch, &points, tol)?;

    Ok(Solution {
        points,
        max_residual,
        degrees_of_freedom: free,
        iterations,
        decomposition,
        handedness,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{Scalar, SketchArc};

    fn rect(extra: Vec<Constraint>) -> (Sketch, Vec<f64>) {
        let pts = [
            ("a", [0.0, 0.0]),
            ("b", [9.0, 1.0]),
            ("c", [9.0, 5.0]),
            ("d", [1.0, 5.0]),
            ("o", [0.0, 0.0]),
        ];
        let s = |n: &str| n.to_string();
        let mut constraints = vec![
            Constraint::Fix { p: s("o"), at: [0.0, 0.0] },
            Constraint::Horizontal { a: s("a"), b: s("b") },
            Constraint::Horizontal { a: s("d"), b: s("c") },
            Constraint::Vertical { a: s("a"), b: s("d") },
            Constraint::Vertical { a: s("b"), b: s("c") },
            Constraint::DistanceX { a: s("a"), b: s("b"), value: Scalar::Num(10.0) },
            Constraint::DistanceY { a: s("a"), b: s("d"), value: Scalar::Num(4.0) },
        ];
        constraints.extend(extra);
        let values = constraints
            .iter()
            .map(|c| match c {
                Constraint::DistanceX { value: Scalar::Num(v), .. }
                | Constraint::DistanceY { value: Scalar::Num(v), .. }
                | Constraint::Distance { value: Scalar::Num(v), .. } => *v,
                _ => 0.0,
            })
            .collect();
        let sketch = Sketch {
            points: pts.iter().map(|(n, p)| (s(n), *p)).collect(),
            constraints,
            profiles: [(s("outer"), vec![s("a"), s("b"), s("c"), s("d")])].into(),
            point_sets: Default::default(),
            arcs: vec![],
            on: None,
            plane: None,
            offset: None,
        };
        (sketch, values)
    }

    #[test]
    fn fully_constrained_rectangle_solves_with_zero_dof() {
        let s = |n: &str| n.to_string();
        let (sk, v) = rect(vec![Constraint::Midpoint { a: s("a"), b: s("c"), at: s("o") }]);
        let sol = solve("s", &sk, &v, 1e-9).unwrap();
        assert_eq!(sol.degrees_of_freedom, 0);
        assert!((sol.points["a"][0] + 5.0).abs() < 1e-9 && (sol.points["c"][1] - 2.0).abs() < 1e-9);
    }

    #[test]
    fn reports_remaining_degrees_of_freedom() {
        let (sk, v) = rect(vec![]);
        let sol = solve("s", &sk, &v, 1e-9).unwrap();
        assert_eq!(sol.degrees_of_freedom, 2, "rectangle is free to translate");
    }

    #[test]
    fn a_point_is_held_a_signed_distance_from_a_line() {
        let s = |n: &str| n.to_string();
        // A line from o along +x, then the same line tilted 3-4-5. The point is drawn
        // below it each time; the sign of the distance, not the drawing, picks the side.
        for (end, left) in [([10.0, 0.0], [0.0, 1.0]), ([8.0, 6.0], [-0.6, 0.8])] {
            for value in [4.0, -4.0, 0.0] {
                let (sk, v) = sketch_of(
                    &[("o", [0.0, 0.0]), ("b", [9.0, 1.0]), ("p", [3.0, -2.0]), ("f", [4.0, 0.5])],
                    vec![
                        Constraint::Fix { p: s("o"), at: [0.0, 0.0] },
                        Constraint::Fix { p: s("b"), at: end },
                        Constraint::PointLineDistance {
                            p: s("p"),
                            a: s("o"),
                            b: s("b"),
                            value: Scalar::Num(value),
                        },
                        // p is 5 along the line from o.
                        Constraint::Perpendicular { a: s("o"), b: s("b"), u: s("p"), v: s("f") },
                        Constraint::Collinear { a: s("o"), b: s("b"), on: s("f") },
                        Constraint::Distance { a: s("o"), b: s("f"), value: Scalar::Num(5.0) },
                    ],
                    vec![],
                );
                let sol = solve("s", &sk, &v, 1e-9).unwrap();
                let along = [end[0] / 10.0, end[1] / 10.0];
                let want = [5.0 * along[0] + value * left[0], 5.0 * along[1] + value * left[1]];
                let got = sol.points["p"];
                assert!(
                    (got[0] - want[0]).hypot(got[1] - want[1]) < 1e-8,
                    "{end:?} {value}: {got:?} vs {want:?}"
                );
                assert_eq!(sol.degrees_of_freedom, 0, "{end:?} {value}");
            }
        }
        // At zero it is the same condition as collinear.
        let p = |i: usize| [[0.0, 0.0], [7.0, 2.0], [3.0, 5.0]][i];
        let on = rows(&Equation::Collinear { a: 0, b: 1, c: 2 }, &p);
        let off = rows(&Equation::LineDistance { a: 0, b: 1, c: 2, value: 0.0 }, &p);
        assert_eq!(on, off);
    }

    /// Where the far end of an arc of radius 5 about the origin, starting at
    /// (5, 0), comes to rest when it is drawn at `drawn` and held to `length`.
    fn arc_end(drawn: [f64; 2], length: f64, clockwise: bool) -> [f64; 2] {
        let s = |n: &str| n.to_string();
        let (sk, v) = sketch_of(
            &[("c", [0.2, -0.1]), ("a", [4.8, 0.3]), ("b", drawn)],
            vec![
                Constraint::Fix { p: s("c"), at: [0.0, 0.0] },
                Constraint::Fix { p: s("a"), at: [5.0, 0.0] },
                Constraint::Radius { center: s("c"), at: s("b"), value: Scalar::Num(5.0) },
                Constraint::ArcLength {
                    center: s("c"),
                    from: s("a"),
                    to: s("b"),
                    value: Scalar::Num(length),
                    clockwise,
                },
            ],
            vec![],
        );
        let sol = solve("s", &sk, &v, 1e-9).unwrap();
        assert_eq!(sol.degrees_of_freedom, 0, "{drawn:?} {length} {clockwise}");
        sol.points["b"]
    }

    #[test]
    fn an_arc_is_held_to_a_length_round_its_centre() {
        use std::f64::consts::PI;
        let quarter = 5.0 * PI / 2.0;
        let near =
            |got: [f64; 2], want: [f64; 2]| (got[0] - want[0]).hypot(got[1] - want[1]) < 1e-8;
        // The far end is drawn three quarters of the way round each time; the
        // length and the direction place it.
        for (length, clockwise, want) in [
            (quarter, false, [0.0, 5.0]),
            (quarter, true, [0.0, -5.0]),
            (2.0 * quarter, false, [-5.0, 0.0]),
            (3.0 * quarter, false, [0.0, -5.0]),
            (3.0 * quarter, true, [0.0, 5.0]),
            (5.0 * PI / 6.0, false, [5.0 * (PI / 6.0).cos(), 2.5]),
        ] {
            let got = arc_end([0.4, -4.0], length, clockwise);
            assert!(near(got, want), "{length} clockwise {clockwise}: {got:?} vs {want:?}");
        }
        // Drawn exactly half a turn from where the length puts it, the end still gets there.
        assert!(near(arc_end([0.0, -5.0], quarter, false), [0.0, 5.0]));
        let (short, turn) = (4.0 * quarter - 1e-3, 1e-3_f64 / 5.0);
        assert!(near(arc_end([-5.0, 0.0], short, false), [5.0 * turn.cos(), -5.0 * turn.sin()]));
    }

    #[test]
    fn an_arc_length_sets_a_radius_left_free() {
        let s = |n: &str| n.to_string();
        let (sk, v) = sketch_of(
            &[("c", [0.0, 0.0]), ("a", [3.0, 0.2]), ("b", [0.1, 3.0])],
            vec![
                Constraint::Fix { p: s("c"), at: [0.0, 0.0] },
                Constraint::Horizontal { a: s("c"), b: s("a") },
                Constraint::Vertical { a: s("c"), b: s("b") },
                Constraint::EqualDistance { a: s("c"), b: s("a"), u: s("c"), v: s("b") },
                Constraint::ArcLength {
                    center: s("c"),
                    from: s("a"),
                    to: s("b"),
                    value: Scalar::Num(4.0 * std::f64::consts::PI),
                    clockwise: false,
                },
            ],
            vec![],
        );
        let sol = solve("s", &sk, &v, 1e-9).unwrap();
        // A quarter turn 4 pi long has radius 8.
        assert!((sol.points["a"][0] - 8.0).abs() < 1e-8, "{:?}", sol.points);
        assert!((sol.points["b"][1] - 8.0).abs() < 1e-8, "{:?}", sol.points);
    }

    #[test]
    fn reports_conflicting_constraints() {
        let s = |n: &str| n.to_string();
        let (sk, v) =
            rect(vec![Constraint::DistanceX { a: s("d"), b: s("c"), value: Scalar::Num(12.0) }]);
        let err = solve("s", &sk, &v, 1e-9).unwrap_err();
        assert_eq!(err.code, FailureCode::ConstraintConflict);
        assert!(!err.details["conflicting"].as_array().unwrap().is_empty());
    }

    #[test]
    fn rejects_a_profile_that_flips() {
        let s = |n: &str| n.to_string();
        let (mut sk, mut v) = rect(vec![Constraint::Midpoint { a: s("a"), b: s("c"), at: s("o") }]);
        sk.constraints[5] =
            Constraint::DistanceX { a: s("a"), b: s("b"), value: Scalar::Num(-10.0) };
        v[5] = -10.0;
        assert_eq!(solve("s", &sk, &v, 1e-9).unwrap_err().code, FailureCode::BranchFlip);
    }

    fn sketch_of(
        points: &[(&str, [f64; 2])],
        constraints: Vec<Constraint>,
        arcs: Vec<SketchArc>,
    ) -> (Sketch, Vec<f64>) {
        let values = constraints
            .iter()
            .map(|c| match c {
                Constraint::Distance { value: Scalar::Num(v), .. }
                | Constraint::DistanceX { value: Scalar::Num(v), .. }
                | Constraint::DistanceY { value: Scalar::Num(v), .. }
                | Constraint::Radius { value: Scalar::Num(v), .. }
                | Constraint::PointLineDistance { value: Scalar::Num(v), .. }
                | Constraint::ArcLength { value: Scalar::Num(v), .. }
                | Constraint::Angle { value: Scalar::Num(v), .. } => *v,
                _ => 0.0,
            })
            .collect();
        let sketch = Sketch {
            points: points.iter().map(|(n, p)| (n.to_string(), *p)).collect(),
            constraints,
            profiles: Default::default(),
            point_sets: Default::default(),
            arcs,
            on: None,
            plane: None,
            offset: None,
        };
        (sketch, values)
    }

    #[test]
    fn a_corner_rounded_by_a_tangent_arc() {
        // Two lines along the axes, joined by an arc of radius 5 that touches both.
        let s = |n: &str| n.to_string();
        let (sk, v) = sketch_of(
            &[
                ("p1", [20.0, 0.0]),
                ("p2", [0.0, 20.0]),
                ("t1", [6.0, 0.5]),
                ("t2", [0.5, 6.0]),
                ("c", [6.0, 6.0]),
            ],
            vec![
                Constraint::Fix { p: s("p1"), at: [20.0, 0.0] },
                Constraint::Fix { p: s("p2"), at: [0.0, 20.0] },
                Constraint::Horizontal { a: s("t1"), b: s("p1") },
                Constraint::Vertical { a: s("t2"), b: s("p2") },
                Constraint::Distance { a: s("c"), b: s("t1"), value: Scalar::Num(5.0) },
                Constraint::Tangent { a: s("t1"), b: s("p1"), center: s("c"), at: s("t1") },
                Constraint::Tangent { a: s("t2"), b: s("p2"), center: s("c"), at: s("t2") },
            ],
            vec![SketchArc { from: s("t1"), to: s("t2"), center: s("c"), clockwise: true }],
        );
        let sol = solve("s", &sk, &v, 1e-9).unwrap();
        assert_eq!(sol.degrees_of_freedom, 0);
        for (name, want) in [("t1", [5.0, 0.0]), ("t2", [0.0, 5.0]), ("c", [5.0, 5.0])] {
            let got = sol.points[name];
            assert!((got[0] - want[0]).hypot(got[1] - want[1]) < 1e-8, "{name}: {got:?}");
        }
    }

    #[test]
    fn angle_parallel_perpendicular_collinear_and_equal_length() {
        let s = |n: &str| n.to_string();
        let (sk, v) = sketch_of(
            &[
                ("o", [0.0, 0.0]),
                ("x", [10.0, 0.0]),
                ("b", [8.0, 6.0]),
                ("q", [3.0, 9.0]),
                ("m", [5.0, 2.0]),
                ("r", [1.0, 4.0]),
            ],
            vec![
                Constraint::Fix { p: s("o"), at: [0.0, 0.0] },
                Constraint::Fix { p: s("x"), at: [10.0, 0.0] },
                // ob is 10 long, 30 degrees round from ox.
                Constraint::Distance { a: s("o"), b: s("b"), value: Scalar::Num(10.0) },
                Constraint::Angle {
                    a: s("o"),
                    b: s("x"),
                    u: s("o"),
                    v: s("b"),
                    value: Scalar::Num(30.0),
                },
                // bq is perpendicular to ob and as long as it.
                Constraint::Perpendicular { a: s("o"), b: s("b"), u: s("b"), v: s("q") },
                Constraint::EqualDistance { a: s("o"), b: s("b"), u: s("b"), v: s("q") },
                // m is on ob, half way along.
                Constraint::Collinear { a: s("o"), b: s("b"), on: s("m") },
                Constraint::Distance { a: s("o"), b: s("m"), value: Scalar::Num(5.0) },
                // or is parallel to bq and 4 long.
                Constraint::Parallel { a: s("b"), b: s("q"), u: s("o"), v: s("r") },
                Constraint::Distance { a: s("o"), b: s("r"), value: Scalar::Num(4.0) },
            ],
            vec![],
        );
        let sol = solve("s", &sk, &v, 1e-9).unwrap();
        assert_eq!(sol.degrees_of_freedom, 0);
        let (c, sn) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        let near = |name: &str, want: [f64; 2]| {
            let got = sol.points[name];
            assert!(
                (got[0] - want[0]).hypot(got[1] - want[1]) < 1e-8,
                "{name}: {got:?} vs {want:?}"
            );
        };
        near("b", [10.0 * c, 10.0 * sn]);
        near("q", [10.0 * c - 10.0 * sn, 10.0 * sn + 10.0 * c]);
        near("m", [5.0 * c, 5.0 * sn]);
        near("r", [-4.0 * sn, 4.0 * c]);
    }

    #[test]
    fn an_arc_that_cannot_be_centred_is_a_conflict_naming_the_arc() {
        let s = |n: &str| n.to_string();
        let (sk, v) = sketch_of(
            &[("a", [0.0, 0.0]), ("b", [10.0, 0.0]), ("c", [2.0, 0.0])],
            vec![
                Constraint::Fix { p: s("a"), at: [0.0, 0.0] },
                Constraint::Fix { p: s("b"), at: [10.0, 0.0] },
                Constraint::Fix { p: s("c"), at: [2.0, 0.0] },
            ],
            vec![SketchArc { from: s("a"), to: s("b"), center: s("c"), clockwise: false }],
        );
        let err = solve("s", &sk, &v, 1e-9).unwrap_err();
        assert_eq!(err.code, FailureCode::ConstraintConflict);
        // The solver spreads the misfit over the fixes as well; the arc is among them.
        let conflicting = err.details["conflicting"].as_array().unwrap();
        assert!(conflicting.iter().any(|c| c["arc"] == 0), "{conflicting:?}");
    }

    /// The dimension values of a fixture's sketch, as the evaluator would pass them.
    fn fixture_sketches() -> Vec<(String, Sketch, Vec<f64>)> {
        let mut out = Vec::new();
        for name in crate::fixtures::NAMES {
            let doc = crate::fixtures::by_name(name).unwrap();
            let params = crate::eval::resolve_parameters(&doc).unwrap();
            for f in &doc.features {
                let crate::doc::FeatureDef::Sketch(sk) = &f.def else { continue };
                let values = sk
                    .constraints
                    .iter()
                    .map(|c| match crate::eval::dimension_of(c) {
                        Some(Scalar::Num(v)) => *v,
                        Some(Scalar::Expr(e)) => {
                            crate::expr::evaluate(e, &|n| params.get(n).copied()).unwrap()
                        }
                        None => 0.0,
                    })
                    .collect();
                out.push((format!("{name}/{}", f.id), sk.clone(), values));
            }
        }
        out
    }

    #[test]
    fn solving_in_parts_gives_what_solving_whole_gives() {
        let mut cases = fixture_sketches();
        assert!(cases.len() >= 4);
        let (sk, v) = rect(vec![]);
        cases.push(("rectangle".into(), sk, v));
        for (name, sk, values) in cases {
            let parts = solve_with("s", &sk, &values, 1e-9, true).unwrap();
            let whole = solve_with("s", &sk, &values, 1e-9, false).unwrap();
            assert_eq!(parts.degrees_of_freedom, whole.degrees_of_freedom, "{name}");
            assert_eq!(
                whole.decomposition,
                Decomposition { parts: 1, largest_part: 2 * sk.points.len() }
            );
            // The link's arcs add two equations its midpoints already imply;
            // they are set aside, so it splits like the others.
            assert!(parts.decomposition.parts > 1, "{name}: {:?}", parts.decomposition);
            assert!(parts.decomposition.largest_part < 2 * sk.points.len(), "{name}");
            if whole.degrees_of_freedom == 0 {
                for (point, at) in &whole.points {
                    let got = parts.points[point];
                    assert!((got[0] - at[0]).hypot(got[1] - at[1]) < 1e-9, "{name}/{point}");
                }
            }
        }
    }

    /// `count` rectangles in a row, each placed from the one before it.
    fn row_of_rectangles(count: usize) -> (Sketch, Vec<f64>) {
        let s = |n: String| n;
        let mut points = vec![("o".to_string(), [0.0, 0.0])];
        let mut constraints = vec![Constraint::Fix { p: s("o".into()), at: [0.0, 0.0] }];
        let mut before = "o".to_string();
        for k in 0..count {
            let name = |corner: &str| format!("r{k:03}{corner}");
            let x = 15.0 * f64::from(u32::try_from(k).unwrap());
            // Drawn roughly: the solver has to move every corner.
            for (corner, at) in [
                ("a", [x + 4.0, 0.7]),
                ("b", [x + 13.5, 0.2]),
                ("c", [x + 14.0, 6.5]),
                ("d", [x + 5.5, 7.0]),
            ] {
                points.push((name(corner), at));
            }
            let gap = |value| Scalar::Num(value);
            constraints.extend([
                Constraint::DistanceX { a: before.clone(), b: name("a"), value: gap(5.0) },
                Constraint::Horizontal { a: before.clone(), b: name("a") },
                Constraint::Horizontal { a: name("a"), b: name("b") },
                Constraint::Horizontal { a: name("d"), b: name("c") },
                Constraint::Vertical { a: name("a"), b: name("d") },
                Constraint::Vertical { a: name("b"), b: name("c") },
                Constraint::Distance { a: name("a"), b: name("b"), value: gap(10.0) },
                Constraint::Distance { a: name("b"), b: name("c"), value: gap(6.0) },
            ]);
            before = name("b");
        }
        let (names, at): (Vec<&str>, Vec<[f64; 2]>) =
            points.iter().map(|(n, p)| (n.as_str(), *p)).unzip();
        let listed: Vec<(&str, [f64; 2])> = names.into_iter().zip(at).collect();
        sketch_of(&listed, constraints, vec![])
    }

    #[test]
    fn a_long_sketch_is_solved_as_many_small_parts() {
        let (sk, values) = row_of_rectangles(60);
        let sol = solve("s", &sk, &values, 1e-9).unwrap();
        assert_eq!(sol.degrees_of_freedom, 0);
        // 241 points, 482 unknowns: no part holds more than a few of them.
        assert!(sol.decomposition.parts >= 60, "{:?}", sol.decomposition);
        assert!(sol.decomposition.largest_part <= 8, "{:?}", sol.decomposition);
        for k in [0usize, 31, 59] {
            let x = 15.0 * f64::from(u32::try_from(k).unwrap());
            let (a, c) = (sol.points[&format!("r{k:03}a")], sol.points[&format!("r{k:03}c")]);
            assert!((a[0] - (x + 5.0)).hypot(a[1]) < 1e-9, "rectangle {k}: {a:?}");
            assert!((c[0] - (x + 15.0)).hypot(c[1] - 6.0) < 1e-9, "rectangle {k}: {c:?}");
        }
    }

    #[test]
    #[ignore = "prints timings; not an assertion"]
    fn timing_of_parts_against_whole() {
        for count in [10usize, 40, 120] {
            let (sk, values) = row_of_rectangles(count);
            let clock = std::time::Instant::now();
            let parts = solve_with("s", &sk, &values, 1e-9, true).unwrap();
            let in_parts = clock.elapsed();
            let clock = std::time::Instant::now();
            let whole = solve_with("s", &sk, &values, 1e-9, false).unwrap();
            let as_whole = clock.elapsed();
            assert_eq!(parts.degrees_of_freedom, whole.degrees_of_freedom);
            println!(
                "{} points: in {} parts {in_parts:.2?}, whole {as_whole:.2?}",
                sk.points.len(),
                parts.decomposition.parts
            );
        }
    }

    #[test]
    fn free_redundant_and_degenerate_sketches_come_out_the_same_in_parts() {
        let s = |n: &str| n.to_string();
        let same_both_ways = |sk: &Sketch, v: &[f64]| {
            let parts = solve_with("s", sk, v, 1e-9, true).unwrap();
            let whole = solve_with("s", sk, v, 1e-9, false).unwrap();
            assert_eq!(parts.degrees_of_freedom, whole.degrees_of_freedom);
            assert!(parts.max_residual <= 1e-9);
            parts
        };
        // Free to translate: the rectangle is not tied to the fixed point.
        let (mut sk, mut v) = rect(vec![]);
        assert_eq!(same_both_ways(&sk, &v).degrees_of_freedom, 2);
        // A dimension given twice is redundant, not a conflict.
        sk.constraints.push(Constraint::DistanceX {
            a: s("a"),
            b: s("b"),
            value: Scalar::Num(10.0),
        });
        v.push(10.0);
        assert_eq!(same_both_ways(&sk, &v).degrees_of_freedom, 2);
        // Two equations on two unknowns that say one thing: by its structure
        // the block is square, by its numbers it is not. Solved whole.
        let (sk, v) = sketch_of(
            &[("a", [0.0, 0.0]), ("b", [4.0, 2.0])],
            vec![
                Constraint::Fix { p: s("a"), at: [0.0, 0.0] },
                Constraint::Distance { a: s("a"), b: s("b"), value: Scalar::Num(5.0) },
                Constraint::Distance { a: s("b"), b: s("a"), value: Scalar::Num(5.0) },
            ],
            vec![],
        );
        // The fixed point is settled first; the redundant pair is then one part.
        let sol = same_both_ways(&sk, &v);
        assert_eq!(sol.degrees_of_freedom, 1);
        assert_eq!(sol.decomposition.largest_part, 2, "{:?}", sol.decomposition);
        // A conflict is diagnosed as it was, by the whole solve.
        let (sk, v) =
            rect(vec![Constraint::DistanceX { a: s("a"), b: s("b"), value: Scalar::Num(12.0) }]);
        let mut v = v;
        v[7] = 12.0;
        let err = solve("s", &sk, &v, 1e-9).unwrap_err();
        assert_eq!(err.code, FailureCode::ConstraintConflict);
        assert!(!err.details["conflicting"].as_array().unwrap().is_empty());
    }

    /// A sketch built one point at a time, each placed from earlier points by
    /// a rule chosen at random, then drawn a little off where it belongs.
    /// Returns the sketch, its values and where every point truly is.
    fn random_construction(seed: u64, count: usize) -> (Sketch, Vec<f64>, Vec<[f64; 2]>) {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let name = |i: usize| format!("p{i:02}");
        let num = Scalar::Num;
        let mut truth: Vec<[f64; 2]> = vec![[0.0, 0.0]];
        let mut constraints = vec![Constraint::Fix { p: name(0), at: [0.0, 0.0] }];
        for i in 1..count {
            let pick = |n: u64| usize::try_from(n % (i as u64)).unwrap();
            let (u, v) = (pick(next()), pick(next()));
            // Offsets of 3 to 10 in each direction, never zero.
            let step = |n: u64| 3.0 + f64::from(u32::try_from(n % 8).unwrap());
            let (dx, dy) = (step(next()), step(next()));
            let (from, other) = (truth[u], truth[v]);
            let (a, b, p) = (name(u), name(v), name(i));
            let rule = next() % 4;
            // Two distances place a point at either of two mirror images.
            let at = [from[0] + dx, from[1] + dy];
            let spread =
                (at[0] - from[0]) * (at[1] - other[1]) - (at[1] - from[1]) * (at[0] - other[0]);
            // Half a unit off the line is enough: the drawing is at most a
            // fifth of a unit out, so it still shows which side is meant.
            let base = (from[0] - other[0]).hypot(from[1] - other[1]);
            let apart = spread.abs() > 0.5 * base.max(1.0);
            let settled = match rule {
                1 => [from[0], from[1] + dy],
                2 if apart => at,
                3 => [from[0] + dx, from[1]],
                _ => at,
            };
            let far = |q: [f64; 2]| (settled[0] - q[0]).hypot(settled[1] - q[1]);
            constraints.extend(match rule {
                1 => [
                    Constraint::Vertical { a: a.clone(), b: p.clone() },
                    Constraint::DistanceY { a, b: p, value: num(dy) },
                ],
                2 if apart => [
                    Constraint::Distance { a, b: p.clone(), value: num(far(from)) },
                    Constraint::Distance { a: b, b: p, value: num(far(other)) },
                ],
                3 => [
                    Constraint::Horizontal { a: a.clone(), b: p.clone() },
                    Constraint::DistanceX { a, b: p, value: num(dx) },
                ],
                _ => [
                    Constraint::DistanceX { a: a.clone(), b: p.clone(), value: num(dx) },
                    Constraint::DistanceY { a, b: p, value: num(dy) },
                ],
            });
            truth.push(settled);
        }
        let drawn: Vec<(String, [f64; 2])> = truth
            .iter()
            .enumerate()
            .map(|(i, q)| {
                let off = |n: u64| f64::from(u32::try_from(n % 100).unwrap()) / 400.0 - 0.125;
                (name(i), if i == 0 { *q } else { [q[0] + off(next()), q[1] + off(next())] })
            })
            .collect();
        let listed: Vec<(&str, [f64; 2])> = drawn.iter().map(|(n, q)| (n.as_str(), *q)).collect();
        let (sketch, values) = sketch_of(&listed, constraints, vec![]);
        (sketch, values, truth)
    }

    #[test]
    fn random_constructions_solve_the_same_in_parts_as_whole() {
        for seed in 1..=300u64 {
            let (sk, values, truth) = random_construction(seed, 14);
            let parts = solve_with("s", &sk, &values, 1e-9, true).unwrap();
            let whole = solve_with("s", &sk, &values, 1e-9, false).unwrap();
            assert_eq!((parts.degrees_of_freedom, whole.degrees_of_freedom), (0, 0), "seed {seed}");
            assert!(parts.decomposition.parts >= 13, "seed {seed}: {:?}", parts.decomposition);
            for (i, want) in truth.iter().enumerate() {
                for (how, sol) in [("parts", &parts), ("whole", &whole)] {
                    let got = sol.points[&format!("p{i:02}")];
                    let off = (got[0] - want[0]).hypot(got[1] - want[1]);
                    assert!(off < 1e-7, "seed {seed}, {how}, point {i}: {got:?} vs {want:?}");
                }
            }
            // With one dimension taken away, both agree on what is left free.
            let drop = usize::try_from(seed).unwrap() % (sk.constraints.len() - 1) + 1;
            let mut looser = sk.clone();
            looser.constraints.remove(drop);
            let mut fewer = values.clone();
            fewer.remove(drop);
            let parts = solve_with("s", &looser, &fewer, 1e-9, true).unwrap();
            let whole = solve_with("s", &looser, &fewer, 1e-9, false).unwrap();
            assert_eq!(
                parts.degrees_of_freedom, whole.degrees_of_freedom,
                "seed {seed}, less {drop}"
            );
            assert!(parts.degrees_of_freedom >= 1 && parts.max_residual <= 1e-9, "seed {seed}");
        }
    }

    #[test]
    fn an_angle_is_the_angle_asked_for_not_half_a_turn_from_it() {
        let s = |n: &str| n.to_string();
        // ob is 10 long and 30 degrees round from ox, but drawn pointing the
        // other way: the equation is as well met at 210 degrees, which is nearer.
        let angle = |b: [f64; 2], extra: Vec<Constraint>| {
            let mut constraints = vec![
                Constraint::Fix { p: s("o"), at: [0.0, 0.0] },
                Constraint::Fix { p: s("x"), at: [10.0, 0.0] },
                Constraint::Distance { a: s("o"), b: s("b"), value: Scalar::Num(10.0) },
                Constraint::Angle {
                    a: s("o"),
                    b: s("x"),
                    u: s("o"),
                    v: s("b"),
                    value: Scalar::Num(30.0),
                },
            ];
            constraints.extend(extra);
            sketch_of(&[("o", [0.0, 0.0]), ("x", [10.0, 0.0]), ("b", b)], constraints, vec![])
        };
        let (sk, v) = angle([-8.0, -5.5], vec![]);
        let sol = solve("s", &sk, &v, 1e-9).unwrap();
        let b = sol.points["b"];
        let want = [10.0 * 30f64.to_radians().cos(), 5.0];
        assert!((b[0] - want[0]).hypot(b[1] - want[1]) < 1e-8, "{b:?}");
        assert!(sol.handedness.restored >= 1, "{:?}", sol.handedness);
        // Pinned half a turn away, the angle cannot be had: refused, not passed off.
        let (sk, v) =
            angle([-want[0], -5.0], vec![Constraint::Fix { p: s("b"), at: [-want[0], -5.0] }]);
        let err = solve("s", &sk, &v, 1e-9).unwrap_err();
        assert_eq!(err.code, FailureCode::BranchFlip, "{err:?}");
    }

    #[test]
    fn a_point_stays_on_the_side_it_was_drawn_unless_the_constraints_say_otherwise() {
        let s = |n: &str| n.to_string();
        let level = |b: [f64; 2], extra: Vec<Constraint>| {
            let mut constraints = vec![
                Constraint::Fix { p: s("a"), at: [0.0, 0.0] },
                Constraint::Horizontal { a: s("a"), b: s("b") },
                Constraint::Distance { a: s("a"), b: s("b"), value: Scalar::Num(10.0) },
            ];
            constraints.extend(extra);
            sketch_of(&[("a", [0.0, 0.0]), ("b", b)], constraints, vec![])
        };
        // Drawn to the left, it is solved to the left.
        let (sk, v) = level([-3.0, 0.4], vec![]);
        let sol = solve("s", &sk, &v, 1e-9).unwrap();
        assert!((sol.points["b"][0] + 10.0).abs() < 1e-9, "{:?}", sol.points["b"]);
        assert!(sol.handedness.rules >= 1 && sol.handedness.forced.is_empty());
        // A signed dimension says right. The drawing gives way, and the report says so.
        let signed = Constraint::DistanceX { a: s("a"), b: s("b"), value: Scalar::Num(10.0) };
        let (sk, v) = level([-3.0, 0.4], vec![signed]);
        let sol = solve("s", &sk, &v, 1e-9).unwrap();
        assert!((sol.points["b"][0] - 10.0).abs() < 1e-9, "{:?}", sol.points["b"]);
        assert_eq!(sol.handedness.forced.len(), 1, "{:?}", sol.handedness);
    }

    #[test]
    fn a_solve_that_lands_on_a_mirror_image_is_brought_back() {
        // p is 13 from u and from v, drawn above the line between them. Solved
        // from the mirror image below, it is the drawing that decides.
        let s = |n: &str| n.to_string();
        let (sk, v) = sketch_of(
            &[("u", [0.0, 0.0]), ("v", [10.0, 0.0]), ("p", [5.5, 9.0])],
            vec![
                Constraint::Fix { p: s("u"), at: [0.0, 0.0] },
                Constraint::Fix { p: s("v"), at: [10.0, 0.0] },
                Constraint::Distance { a: s("u"), b: s("p"), value: Scalar::Num(13.0) },
                Constraint::Distance { a: s("v"), b: s("p"), value: Scalar::Num(13.0) },
            ],
            vec![],
        );
        let equations = compile("s", &sk, &v).unwrap();
        let drawn = DVector::from_vec(vec![5.5, 9.0, 0.0, 0.0, 10.0, 0.0]);
        // Points are in name order: p, u, v. The mirror image is a solution too.
        let mut x = DVector::from_vec(vec![5.0, -12.0, 0.0, 0.0, 10.0, 0.0]);
        assert!(residuals(&equations, &x).0.amax() < 1e-12);
        let mut resolve =
            |trial: &mut DVector<f64>| solve_system(&equations, trial, 1e-9, true).is_ok();
        let order = solve_order(&equations, 3);
        let kept = chirality::keep(&equations, &order, &drawn, &mut x, 1e-9, &mut resolve);
        assert_eq!((kept.restored, kept.forced.len()), (1, 0), "{kept:?}");
        assert!((x[0] - 5.0).abs() < 1e-9 && (x[1] - 12.0).abs() < 1e-9, "{x:?}");
    }

    #[test]
    fn roughly_drawn_sketches_keep_the_handedness_they_were_drawn_with() {
        // The same constructions, drawn up to two units out: far enough that
        // a first solve sometimes lands on a mirror image of what was drawn.
        let (mut restored, mut solved, mut forced) = (0, 0, 0);
        for seed in 1..=300u64 {
            let (mut sk, values, _) = random_construction(seed, 14);
            let mut state = seed.wrapping_mul(0xd131_0ba6_98df_b5ac) | 1;
            for (name, at) in sk.points.iter_mut().filter(|(n, _)| n.as_str() != "p00") {
                for coordinate in at.iter_mut() {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    *coordinate += f64::from(u32::try_from(state % 400).unwrap()) / 100.0 - 2.0;
                }
                assert!(!name.is_empty());
            }
            let Ok(sol) = solve("s", &sk, &values, 1e-9) else { continue };
            solved += 1;
            restored += sol.handedness.restored;
            forced += sol.handedness.forced.len();
            // Every sign the drawing settles is kept, or reported as forced.
            let equations = compile("s", &sk, &values).unwrap();
            let names: Vec<&String> = sk.points.keys().collect();
            let drawn = |i: usize| sk.points[names[i]];
            let found = |i: usize| sol.points[names[i]];
            let mut reversed = 0;
            let order = solve_order(&equations, sk.points.len());
            for rule in chirality::rules(&equations, &order) {
                let (before, after) = (rule.value(&drawn), rule.value(&found));
                if before.abs() > 1e-9 && after.abs() > 1e-9 && before.signum() != after.signum() {
                    reversed += 1;
                }
            }
            assert_eq!(reversed, sol.handedness.forced.len(), "seed {seed}: {:?}", sol.handedness);
        }
        assert!(solved > 200, "only {solved} of 300 solved");
        assert!(restored > 0, "no solve needed its handedness restored");
        println!("{solved} solved; restored in {restored} place(s), forced in {forced}");
    }
}
