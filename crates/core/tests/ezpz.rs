//! Differential test of the sketch solver against the constraint problems of
//! Zoo's `ezpz` solver, and against the answers that solver gave.
//!
//! Each problem is translated into a Ringwright sketch and solved. The
//! solution is then judged three ways, none of which trusts the solver under
//! test: the problem's own constraints are evaluated on it by code written
//! here; its points are compared with the other solver's; and its verdict
//! (solved, or cannot be met) is compared with the other solver's.
//!
//! The problems are not in the repository. Fetch them, then run:
//!
//! ```sh
//! corpus/ezpz/fetch.sh
//! cargo test --release -p ringwright-core --test ezpz -- --ignored --nocapture
//! ```
//!
//! `RINGWRIGHT_CORPUS_BLESS=1` rewrites the pinned verdicts from the current run.
// Test code: a failed unwrap is a failed test, and a scenario reads best in one piece.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::too_many_lines)]

use ringwright_core::doc::{Constraint, Scalar, Sketch};
use ringwright_core::schema::FailureCode;
use ringwright_core::sketch;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The solver's own tolerance for this run.
const SOLVE_TOLERANCE: f64 = 1e-9;
/// A constraint evaluated here on a solution must be met to this.
const RESIDUAL_LIMIT: f64 = 1e-6;
/// Two solvers' answers to a fully constrained problem must agree to this.
const POSITION_LIMIT: f64 = 1e-6;

type P2 = [f64; 2];

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/ezpz")
}

/// One line of a problem, in the other solver's terms.
#[derive(Debug, Clone)]
enum Instr {
    Fix(String, P2),
    FixAxis(String, usize, f64),
    Vertical(String, String),
    Horizontal(String, String),
    Distance(String, String, f64),
    Parallel([String; 4]),
    Perpendicular([String; 4]),
    Angle([String; 4], f64),
    EqualLength([String; 4]),
    Coincident(String, String),
    Midpoint(String, String, String),
    Symmetric([String; 4]),
    CircleRadius(String, f64),
    Tangent(String, String, String),
    ArcRadius(String, f64),
    IsArc(String),
    PointOnArc(String, String),
    /// A point a signed distance from a line: positive to the left of its direction.
    PointLineDistance(String, String, String, f64),
    /// An arc, counter-clockwise from its `a` to its `b`, this long.
    ArcLength(String, f64),
}

struct Problem {
    instrs: Vec<Instr>,
    /// Starting positions, by point name; a circle's rim point is made up.
    guesses: BTreeMap<String, P2>,
    radius_guesses: BTreeMap<String, f64>,
}

fn number(text: &str) -> f64 {
    let t = text.trim();
    if let Some(inner) = t.strip_prefix("sqrt(").and_then(|r| r.strip_suffix(')')) {
        return number(inner).sqrt();
    }
    t.strip_suffix("deg").unwrap_or(t).trim().parse().unwrap_or_else(|_| panic!("number {t:?}"))
}

fn pair(text: &str) -> P2 {
    let inner = text.trim().trim_start_matches('(').trim_end_matches(')');
    let (x, y) = inner.split_once(',').unwrap_or_else(|| panic!("point {text:?}"));
    [number(x), number(y)]
}

fn four(a: &[&str]) -> [String; 4] {
    [a[0].into(), a[1].into(), a[2].into(), a[3].into()]
}

fn call(name: &str, a: &[&str]) -> Option<Instr> {
    let s = |i: usize| a[i].to_string();
    Some(match name {
        "vertical" => Instr::Vertical(s(0), s(1)),
        "horizontal" => Instr::Horizontal(s(0), s(1)),
        "distance" => Instr::Distance(s(0), s(1), number(a[2])),
        "parallel" => Instr::Parallel(four(a)),
        "perpendicular" => Instr::Perpendicular(four(a)),
        "lines_at_angle" => Instr::Angle(four(a), number(a[4])),
        "lines_equal_length" => Instr::EqualLength(four(a)),
        "coincident" => Instr::Coincident(s(0), s(1)),
        "midpoint" => Instr::Midpoint(s(0), s(1), s(2)),
        "symmetric" => Instr::Symmetric(four(a)),
        "radius" => Instr::CircleRadius(s(0), number(a[1])),
        "tangent" => Instr::Tangent(s(0), s(1), s(2)),
        "arc_radius" => Instr::ArcRadius(s(0), number(a[1])),
        "is_arc" => Instr::IsArc(s(0)),
        "point_arc_coincident" => Instr::PointOnArc(s(0), s(1)),
        "point_line_distance" => Instr::PointLineDistance(s(0), s(1), s(2), number(a[3])),
        "arc_length" => Instr::ArcLength(s(0), number(a[1])),
        "line" => return None,
        other => panic!("unknown constraint {other:?}"),
    })
}

fn parse(text: &str) -> Problem {
    let mut p =
        Problem { instrs: Vec::new(), guesses: BTreeMap::new(), radius_guesses: BTreeMap::new() };
    let mut guessing = false;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(header) = line.strip_prefix('#') {
            guessing = header.trim() == "guesses";
        } else if guessing {
            let (name, value) = line.split_once(" roughly ").unwrap();
            match name.strip_suffix(".radius") {
                Some(circle) => drop(p.radius_guesses.insert(circle.into(), number(value))),
                None => drop(p.guesses.insert(name.into(), pair(value))),
            }
        } else if let Some((name, value)) = line.split_once('=') {
            let (name, value) = (name.trim(), value.trim());
            p.instrs.push(match (name.strip_suffix(".x"), name.strip_suffix(".y")) {
                (Some(point), _) => Instr::FixAxis(point.into(), 0, number(value)),
                (_, Some(point)) => Instr::FixAxis(point.into(), 1, number(value)),
                _ => Instr::Fix(name.into(), pair(value)),
            });
        } else if let Some((name, rest)) = line.split_once('(') {
            let args: Vec<&str> = split_args(rest.strip_suffix(')').unwrap());
            p.instrs.extend(call(name.trim(), &args));
        }
        // Declarations (`point p`, `circle a`, `arc a`) add nothing: the guesses name every point.
    }
    p
}

/// Splits on the commas that are not inside brackets.
fn split_args(text: &str) -> Vec<&str> {
    let (mut out, mut depth, mut from) = (Vec::new(), 0, 0);
    for (i, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(text[from..i].trim());
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(text[from..].trim());
    out
}

fn sub(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}
fn len(a: P2) -> f64 {
    a[0].hypot(a[1])
}
fn cross(a: P2, b: P2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
fn dot(a: P2, b: P2) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

/// The made-up point on a circle's rim.
fn rim(circle: &str) -> String {
    format!("{circle}.rim")
}
fn centre(shape: &str) -> String {
    format!("{shape}.center")
}

/// The problem as a Ringwright sketch: its points where the guesses put
/// them, and its constraints with their dimensions.
fn translate(p: &Problem) -> (Sketch, Vec<f64>) {
    let mut points = p.guesses.clone();
    points.insert("origin".into(), [0.0, 0.0]);
    let mut cs: Vec<(Constraint, f64)> =
        vec![(Constraint::Fix { p: "origin".into(), at: [0.0, 0.0] }, 0.0)];
    let s = |t: &str| t.to_string();
    let n = Scalar::Num;
    let mut extra = 0;
    for instr in &p.instrs {
        match instr {
            Instr::Fix(a, at) => cs.push((Constraint::Fix { p: s(a), at: *at }, 0.0)),
            Instr::FixAxis(a, 0, v) => {
                cs.push((Constraint::DistanceX { a: s("origin"), b: s(a), value: n(*v) }, *v));
            }
            Instr::FixAxis(a, _, v) => {
                cs.push((Constraint::DistanceY { a: s("origin"), b: s(a), value: n(*v) }, *v));
            }
            Instr::Vertical(a, b) => cs.push((Constraint::Vertical { a: s(a), b: s(b) }, 0.0)),
            Instr::Horizontal(a, b) => cs.push((Constraint::Horizontal { a: s(a), b: s(b) }, 0.0)),
            Instr::Distance(a, b, d) => {
                cs.push((Constraint::Distance { a: s(a), b: s(b), value: n(*d) }, *d));
            }
            Instr::Parallel([a, b, u, v]) => {
                cs.push((Constraint::Parallel { a: s(a), b: s(b), u: s(u), v: s(v) }, 0.0));
            }
            Instr::Perpendicular([a, b, u, v]) => {
                cs.push((Constraint::Perpendicular { a: s(a), b: s(b), u: s(u), v: s(v) }, 0.0));
            }
            Instr::Angle([a, b, u, v], deg) => {
                let turn = deg.rem_euclid(360.0);
                let c = Constraint::Angle { a: s(a), b: s(b), u: s(u), v: s(v), value: n(turn) };
                cs.push((c, turn));
            }
            Instr::EqualLength([a, b, u, v]) => {
                cs.push((Constraint::EqualDistance { a: s(a), b: s(b), u: s(u), v: s(v) }, 0.0));
            }
            Instr::Coincident(a, b) => {
                cs.push((Constraint::DistanceX { a: s(a), b: s(b), value: n(0.0) }, 0.0));
                cs.push((Constraint::DistanceY { a: s(a), b: s(b), value: n(0.0) }, 0.0));
            }
            Instr::Midpoint(a, b, at) => {
                cs.push((Constraint::Midpoint { a: s(a), b: s(b), at: s(at) }, 0.0));
            }
            Instr::Symmetric([lp, lq, a, b]) => {
                // The middle of ab is on the line, and ab is square to it.
                extra += 1;
                let mid = format!("mirror.{extra}");
                let (ga, gb) = (points[a.as_str()], points[b.as_str()]);
                points.insert(mid.clone(), [(ga[0] + gb[0]) / 2.0, (ga[1] + gb[1]) / 2.0]);
                cs.push((Constraint::Midpoint { a: s(a), b: s(b), at: mid.clone() }, 0.0));
                cs.push((Constraint::Collinear { a: s(lp), b: s(lq), on: mid }, 0.0));
                cs.push((Constraint::Perpendicular { a: s(a), b: s(b), u: s(lp), v: s(lq) }, 0.0));
            }
            Instr::CircleRadius(circle, r) => {
                let c = points[centre(circle).as_str()];
                points.entry(rim(circle)).or_insert([c[0], c[1] + r]);
                let value = n(*r);
                cs.push((
                    Constraint::Radius { center: centre(circle), at: rim(circle), value },
                    *r,
                ));
            }
            Instr::Tangent(a, b, circle) => {
                // The rim point is where the line touches: on the line, and
                // the radius to it square to the line.
                let (ga, gb, c) = (points[a.as_str()], points[b.as_str()], points[&centre(circle)]);
                let along = sub(gb, ga);
                let t = dot(sub(c, ga), along) / dot(along, along);
                points.insert(rim(circle), [ga[0] + along[0] * t, ga[1] + along[1] * t]);
                cs.push((Constraint::Collinear { a: s(a), b: s(b), on: rim(circle) }, 0.0));
                let touch = Constraint::Tangent {
                    a: s(a),
                    b: s(b),
                    center: centre(circle),
                    at: rim(circle),
                };
                cs.push((touch, 0.0));
            }
            Instr::ArcRadius(arc, r) => {
                for end in ["a", "b"] {
                    let at = format!("{arc}.{end}");
                    cs.push((Constraint::Radius { center: centre(arc), at, value: n(*r) }, *r));
                }
            }
            Instr::IsArc(arc) => {
                let (c, a, b) = (centre(arc), format!("{arc}.a"), format!("{arc}.b"));
                cs.push((Constraint::EqualDistance { a: c.clone(), b: a, u: c, v: b }, 0.0));
            }
            Instr::PointOnArc(point, arc) => {
                let (c, a) = (centre(arc), format!("{arc}.a"));
                let on = Constraint::EqualDistance { a: c.clone(), b: a, u: c, v: s(point) };
                cs.push((on, 0.0));
            }
            Instr::PointLineDistance(point, a, b, d) => {
                let held =
                    Constraint::PointLineDistance { p: s(point), a: s(a), b: s(b), value: n(*d) };
                cs.push((held, *d));
            }
            Instr::ArcLength(arc, length) => {
                let long = Constraint::ArcLength {
                    center: centre(arc),
                    from: format!("{arc}.a"),
                    to: format!("{arc}.b"),
                    value: n(*length),
                    clockwise: false,
                };
                cs.push((long, *length));
            }
        }
    }
    let (constraints, values): (Vec<_>, Vec<_>) = cs.into_iter().unzip();
    let sketch = Sketch {
        points,
        constraints,
        profiles: BTreeMap::new(),
        point_sets: BTreeMap::new(),
        arcs: vec![],
        on: None,
        plane: None,
        offset: None,
    };
    (sketch, values)
}

/// How far a solution is from meeting one of the problem's constraints, as
/// the problem states it. Shares nothing with the solver.
fn residual(instr: &Instr, at: &BTreeMap<String, P2>) -> f64 {
    let p = |name: &str| *at.get(name).unwrap_or_else(|| panic!("no point {name:?}"));
    let dir = |a: &str, b: &str| {
        let d = sub(p(b), p(a));
        let l = len(d).max(f64::MIN_POSITIVE);
        [d[0] / l, d[1] / l]
    };
    let radius = |c: &str, e: &str| len(sub(p(e), p(c)));
    match instr {
        Instr::Fix(a, to) => len(sub(p(a), *to)),
        Instr::FixAxis(a, k, v) => (p(a)[*k] - v).abs(),
        Instr::Vertical(a, b) => (p(a)[0] - p(b)[0]).abs(),
        Instr::Horizontal(a, b) => (p(a)[1] - p(b)[1]).abs(),
        Instr::Distance(a, b, d) => (len(sub(p(b), p(a))) - d).abs(),
        Instr::Parallel([a, b, u, v]) => cross(dir(a, b), dir(u, v)).abs(),
        Instr::Perpendicular([a, b, u, v]) => dot(dir(a, b), dir(u, v)).abs(),
        Instr::Angle([a, b, u, v], deg) => {
            let (d, e) = (dir(a, b), dir(u, v));
            let turn = cross(d, e).atan2(dot(d, e)) - deg.to_radians();
            turn.sin().atan2(turn.cos()).abs()
        }
        Instr::EqualLength([a, b, u, v]) => (len(sub(p(b), p(a))) - len(sub(p(v), p(u)))).abs(),
        Instr::Coincident(a, b) => len(sub(p(a), p(b))),
        Instr::Midpoint(a, b, m) => {
            len(sub([(p(a)[0] + p(b)[0]) / 2.0, (p(a)[1] + p(b)[1]) / 2.0], p(m)))
        }
        Instr::Symmetric([lp, lq, a, b]) => {
            // b is a, reflected in the line.
            let (d, from) = (dir(lp, lq), sub(p(a), p(lp)));
            let on = dot(from, d);
            let image =
                [2.0 * on * d[0] - from[0] + p(lp)[0], 2.0 * on * d[1] - from[1] + p(lp)[1]];
            len(sub(image, p(b)))
        }
        Instr::CircleRadius(circle, r) => (radius(&centre(circle), &rim(circle)) - r).abs(),
        Instr::Tangent(a, b, circle) => {
            let away = cross(dir(a, b), sub(p(&centre(circle)), p(a))).abs();
            (away - radius(&centre(circle), &rim(circle))).abs()
        }
        Instr::ArcRadius(arc, r) => ["a", "b"]
            .iter()
            .map(|e| (radius(&centre(arc), &format!("{arc}.{e}")) - r).abs())
            .fold(0.0, f64::max),
        Instr::IsArc(arc) => {
            let c = centre(arc);
            (radius(&c, &format!("{arc}.a")) - radius(&c, &format!("{arc}.b"))).abs()
        }
        Instr::PointOnArc(point, arc) => {
            let c = centre(arc);
            (radius(&c, &format!("{arc}.a")) - radius(&c, point)).abs()
        }
        Instr::PointLineDistance(point, a, b, d) => {
            (cross(dir(a, b), sub(p(point), p(a))) - d).abs()
        }
        Instr::ArcLength(arc, length) => {
            let c = p(&centre(arc));
            let (u, v) = (sub(p(&format!("{arc}.a")), c), sub(p(&format!("{arc}.b")), c));
            let round = cross(u, v).atan2(dot(u, v)).rem_euclid(std::f64::consts::TAU);
            (len(u) * round - length).abs()
        }
    }
}

/// What happened to one problem, in a word, and the figures behind it.
fn judge(name: &str, problem: &Problem, theirs: &Value) -> Value {
    let (sketch, values) = translate(problem);
    let they_solved = theirs["satisfied"] == true;
    let solved = match sketch::solve(name, &sketch, &values, SOLVE_TOLERANCE) {
        Ok(s) => s,
        Err(f) => {
            let both = !they_solved && f.code == FailureCode::ConstraintConflict;
            let verdict = match (both, f.code) {
                (true, _) => "both refuse",
                (false, FailureCode::LimitExceeded) => "over ringwright's limit",
                (false, _) => "only ringwright refuses",
            };
            return json!({ "verdict": verdict, "code": f.code, "message": f.message });
        }
    };
    let worst = problem.instrs.iter().map(|i| residual(i, &solved.points)).fold(0.0, f64::max);
    // The other solver's points, where it gave a point of the same name.
    let apart = theirs["points"]
        .as_object()
        .unwrap()
        .iter()
        .filter_map(|(point, at)| {
            let ours = solved.points.get(point)?;
            Some(len(sub(*ours, [at[0].as_f64()?, at[1].as_f64()?])))
        })
        .fold(0.0, f64::max);
    // The made-up points of the translation are not the problem's freedom.
    let made_up = sketch.points.keys().filter(|k| k.ends_with(".rim")).count();
    let verdict = if worst > RESIDUAL_LIMIT {
        "ringwright's answer does not meet the problem"
    } else if !they_solved {
        "only ringwright solves"
    } else if apart <= POSITION_LIMIT {
        "same answer"
    } else if solved.degrees_of_freedom > 0 {
        "both valid, problem leaves freedom"
    } else {
        "both valid, different answers"
    };
    json!({
        "verdict": verdict, "worst_residual": worst, "apart": apart,
        "degrees_of_freedom": solved.degrees_of_freedom, "made_up_points": made_up,
        "handedness_rules": solved.handedness.rules, "restored": solved.handedness.restored,
    })
}

#[test]
#[ignore = "needs the problem files: run corpus/ezpz/fetch.sh"]
fn the_sketch_solver_against_another_solvers_problems_and_answers() {
    let dir = corpus_dir();
    let pinned_path = dir.join("expected.json");
    let mut pinned: Value =
        serde_json::from_str(&std::fs::read_to_string(&pinned_path).unwrap()).unwrap();
    let names: Vec<String> = pinned["answers"].as_object().unwrap().keys().cloned().collect();
    assert_eq!(names.len(), 28, "the pinned answers cover the whole corpus");
    let mut found = BTreeMap::new();
    for name in &names {
        let path = dir.join("files").join(name).join("problem.md");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|_| panic!("{} is missing: run corpus/ezpz/fetch.sh", path.display()));
        let problem = parse(&text);
        let result = judge(name, &problem, &pinned["answers"][name]);
        println!(
            "{name:28} {:44} dof {:<3} apart {:<10.3e} residual {:.1e}",
            result["verdict"].as_str().unwrap(),
            result["degrees_of_freedom"].as_u64().map_or("-".to_string(), |d| d.to_string()),
            result["apart"].as_f64().unwrap_or(f64::NAN),
            result["worst_residual"].as_f64().unwrap_or(f64::NAN),
        );
        if let Some(message) = result["message"].as_str() {
            println!("{:28} {message}", "");
        }
        found.insert(name.clone(), result);
    }
    // Whatever else is true, an answer Ringwright gives must meet the problem.
    for (name, r) in &found {
        assert_ne!(r["verdict"], "ringwright's answer does not meet the problem", "{name}: {r:#}");
    }
    let verdicts: BTreeMap<&String, &Value> =
        found.iter().map(|(n, r)| (n, &r["verdict"])).collect();
    if std::env::var_os("RINGWRIGHT_CORPUS_BLESS").is_some() {
        pinned["ringwright"] = json!(verdicts);
        std::fs::write(&pinned_path, serde_json::to_string_pretty(&pinned).unwrap() + "\n")
            .unwrap();
        return;
    }
    assert_eq!(json!(verdicts), pinned["ringwright"], "verdicts changed; see corpus/ezpz");
}
