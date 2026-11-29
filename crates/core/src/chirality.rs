//! Which of several valid solutions a sketch means.
//!
//! Constraints often leave a choice. Two distances place a point at either
//! of two mirror images. A point at a distance along a line can be on either
//! side. A parallel line can run the same way or the opposite way. Every
//! choice satisfies the equations; only one is what was drawn.
//!
//! The rule is that a solve keeps the handedness of the drawing. Each
//! constraint that leaves such a choice yields a signed quantity, measured
//! on the sketch as drawn: which side of a line a point is on, which way
//! along an axis, whether two directions agree. After a solve the same
//! quantities are measured again. Where a sign has changed, the solver has
//! landed on a mirror image: the point is moved to its reflection and the
//! sketch solved again from there.
//!
//! One rule is not about the drawing. An angle constraint's equation is
//! also satisfied half a turn away from the angle asked for; that answer is
//! wrong however the sketch was drawn, and is never accepted.
//!
//! A sign that cannot be kept, because the other constraints leave no
//! mirror image to move to, is reported as forced rather than refused: the
//! constraints have decided, and the drawing was only a starting point.

use crate::sketch::Equation;
use nalgebra::DVector;
use serde::{Deserialize, Serialize};

type P2 = [f64; 2];

/// A signed quantity whose sign says which of two solutions this is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Rule {
    /// Which side of the line from `u` to `v` the point `p` is on. From two
    /// distances that meet at `p`, or an arc's centre and its two ends.
    Side { p: usize, u: usize, v: usize },
    /// Which way `b` lies from `a` along an axis (0 is x, 1 is y). From a
    /// distance between two points whose other coordinate is tied.
    Along { a: usize, b: usize, axis: usize },
    /// Whether `c` to `d` runs the same way as `a` to `b`. From a parallel
    /// constraint, or a point at a distance along a line.
    Sense { a: usize, b: usize, c: usize, d: usize },
    /// Whether `c` to `d` turns left or right from `a` to `b`. From a
    /// perpendicular or a tangent constraint.
    Turn { a: usize, b: usize, c: usize, d: usize },
    /// That the angle from `a` to `b` round to `c` to `d` is the one asked
    /// for and not half a turn from it. Always kept positive.
    Angle { a: usize, b: usize, c: usize, d: usize, radians: f64 },
}

fn sub(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}

fn cross(a: P2, b: P2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn dot(a: P2, b: P2) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

impl Rule {
    /// The rule's quantity, as a length, for the positions `at` gives.
    pub fn value(&self, at: &dyn Fn(usize) -> P2) -> f64 {
        let over = |v: P2| v[0].hypot(v[1]).max(f64::MIN_POSITIVE);
        match *self {
            Rule::Side { p, u, v } => {
                let line = sub(at(v), at(u));
                cross(line, sub(at(p), at(u))) / over(line)
            }
            Rule::Along { a, b, axis } => at(b)[axis] - at(a)[axis],
            Rule::Sense { a, b, c, d } => {
                let first = sub(at(b), at(a));
                dot(first, sub(at(d), at(c))) / over(first)
            }
            Rule::Turn { a, b, c, d } => {
                let first = sub(at(b), at(a));
                cross(first, sub(at(d), at(c))) / over(first)
            }
            Rule::Angle { a, b, c, d, radians } => {
                let (first, second) = (sub(at(b), at(a)), sub(at(d), at(c)));
                let along = dot(first, second) * radians.cos();
                (along + cross(first, second) * radians.sin()) / over(first)
            }
        }
    }

    /// The ways to move to the mirror image: each is a point and where to
    /// put it. Tried in order until one gives a solution with the sign kept.
    fn mirrors(&self, at: &dyn Fn(usize) -> P2) -> Vec<(usize, P2)> {
        let through = |p: usize, centre: usize| {
            let (q, c) = (at(p), at(centre));
            (p, [2.0 * c[0] - q[0], 2.0 * c[1] - q[1]])
        };
        match *self {
            Rule::Side { p, u, v } => {
                // The reflection of `p` in the line through `u` and `v`.
                let (line, from) = (sub(at(v), at(u)), sub(at(p), at(u)));
                let along = dot(from, line) / dot(line, line).max(f64::MIN_POSITIVE);
                let foot = [at(u)[0] + along * line[0], at(u)[1] + along * line[1]];
                vec![(p, [2.0 * foot[0] - at(p)[0], 2.0 * foot[1] - at(p)[1]])]
            }
            Rule::Along { a, b, axis } => {
                let flip = |moved: usize, about: usize| {
                    let mut q = at(moved);
                    q[axis] = 2.0 * at(about)[axis] - q[axis];
                    (moved, q)
                };
                vec![flip(b, a), flip(a, b)]
            }
            Rule::Sense { a, b, c, d }
            | Rule::Turn { a, b, c, d }
            | Rule::Angle { a, b, c, d, .. } => {
                vec![through(d, c), through(c, d), through(b, a), through(a, b)]
            }
        }
    }
}

/// The rules a system of equations gives rise to. `order[i]` is when point
/// `i` is solved: a point is placed by what is solved before it or with it.
pub(crate) fn rules(equations: &[Equation], order: &[usize]) -> Vec<Rule> {
    let mut out = Vec::new();
    // Each point's partners at a set distance, in the order they appear.
    let mut partners: Vec<(usize, usize)> = Vec::new();
    for e in equations {
        match *e {
            Equation::Distance { a, b, .. } => partners.extend([(a, b), (b, a)]),
            Equation::EqualDistance { a, b, c, d } => {
                partners.extend([(a, b), (b, a), (c, d), (d, c)]);
            }
            Equation::Parallel { a, b, c, d } => out.push(Rule::Sense { a, b, c, d }),
            Equation::Perpendicular { a, b, c, d } => out.push(Rule::Turn { a, b, c, d }),
            Equation::Angle { a, b, c, d, radians } => {
                out.push(Rule::Angle { a, b, c, d, radians });
            }
            _ => {}
        }
    }
    out.extend(along_rules(equations));
    // A point with two partners: which side of the line between them it is
    // on. Only where the two distances place the point, which is when both
    // partners are solved no later than it is. A point that two others are
    // merely measured from is on no particular side of the line between them.
    partners.sort_unstable();
    partners.dedup();
    let when = |i: usize| order.get(i).copied().unwrap_or(0);
    for pair in partners.windows(2) {
        let ((p, u), (q, v)) = (pair[0], pair[1]);
        if p == q && u != v && when(u) <= when(p) && when(v) <= when(p) {
            out.push(Rule::Side { p, u, v });
        }
    }
    out
}

/// Rules for a distance between two points that another constraint lines up:
/// level or upright, so the distance leaves left or right, up or down; or on
/// one line with a third point, so it leaves ahead or behind.
fn along_rules(equations: &[Equation]) -> Vec<Rule> {
    let same = |a: usize, b: usize, c: usize, d: usize| (a, b) == (c, d) || (a, b) == (d, c);
    let mut out = Vec::new();
    for e in equations {
        let Equation::Distance { a, b, .. } = *e else { continue };
        for other in equations {
            match *other {
                Equation::Horizontal { a: c, b: d } | Equation::DistanceY { a: c, b: d, .. }
                    if same(a, b, c, d) =>
                {
                    out.push(Rule::Along { a, b, axis: 0 });
                }
                Equation::Vertical { a: c, b: d } | Equation::DistanceX { a: c, b: d, .. }
                    if same(a, b, c, d) =>
                {
                    out.push(Rule::Along { a, b, axis: 1 });
                }
                // `on` lies on the line from `c` to `d`, at a distance from `c`.
                Equation::Collinear { a: c, b: d, c: on } if same(a, b, c, on) => {
                    out.push(Rule::Sense { a: c, b: d, c, d: on });
                }
                _ => {}
            }
        }
    }
    out
}

/// A rule with the sign it has in the drawing.
#[derive(Debug, Clone, Copy)]
struct Kept {
    rule: Rule,
    drawn: f64,
}

impl Kept {
    /// Whether the solved positions have the other sign. A quantity that is
    /// nothing in the drawing, or nothing in the solution, decides nothing.
    fn broken(&self, x: &DVector<f64>, tol: f64) -> bool {
        let now = self.rule.value(&|i| [x[2 * i], x[2 * i + 1]]);
        now.abs() > tol && now.signum() != self.drawn.signum()
    }
}

/// What keeping the drawing's handedness came to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handedness {
    /// Signed quantities the drawing settles.
    pub rules: usize,
    /// Of those, how many the first solve got wrong and a re-solve put right.
    pub restored: usize,
    /// Rules whose sign the constraints themselves reverse: no mirror image
    /// satisfies them, so the drawing's side could not be kept.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forced: Vec<String>,
    /// Whether an angle is half a turn from what was asked and could not be
    /// put right. The caller refuses such a solution.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub angle_reversed: bool,
}

/// Re-solves that one handedness pass may make.
pub const RESOLVES_MAX: usize = 64;

/// Brings a solution back to the drawing's handedness.
///
/// `drawn` is the sketch as drawn, `x` a solution of it and `order` when each
/// point is solved (see `rules`). `resolve` solves
/// the sketch again from the positions it is given, returning false when
/// that does not converge on a solution. Each broken rule is tried at each
/// of its mirror images; a move is kept only when it leaves fewer rules
/// broken than before, so the pass always ends. After a move, rules that
/// could not be put right are tried again: one flip often explains several.
pub(crate) fn keep(
    equations: &[Equation],
    order: &[usize],
    drawn: &DVector<f64>,
    x: &mut DVector<f64>,
    tol: f64,
    resolve: &mut dyn FnMut(&mut DVector<f64>) -> bool,
) -> Handedness {
    let kept: Vec<Kept> = rules(equations, order)
        .into_iter()
        .filter_map(|rule| {
            // An angle's sign is fixed by what it means, not by the drawing.
            let value = match rule {
                Rule::Angle { .. } => 1.0,
                _ => rule.value(&|i| [drawn[2 * i], drawn[2 * i + 1]]),
            };
            (value.abs() > tol).then_some(Kept { rule, drawn: value })
        })
        .collect();
    let broken = |x: &DVector<f64>| kept.iter().filter(|k| k.broken(x, tol)).count();
    let mut out = Handedness { rules: kept.len(), ..Handedness::default() };
    // Rules tried at every mirror image without gain since the last move.
    let mut given_up = vec![false; kept.len()];
    let mut resolves = 0;
    while let Some(at) = (0..kept.len()).find(|i| !given_up[*i] && kept[*i].broken(x, tol)) {
        let before = broken(x);
        given_up[at] = true;
        for (point, to) in kept[at].rule.mirrors(&|i| [x[2 * i], x[2 * i + 1]]) {
            if resolves >= RESOLVES_MAX {
                break;
            }
            resolves += 1;
            let mut trial = x.clone();
            (trial[2 * point], trial[2 * point + 1]) = (to[0], to[1]);
            // A move must leave fewer rules broken, so the moves come to an end.
            if resolve(&mut trial) && broken(&trial) < before {
                out.restored += before - broken(&trial);
                *x = trial;
                // What could not be put right before may be now.
                given_up.iter_mut().for_each(|g| *g = false);
                break;
            }
        }
    }
    // What is still reversed, the constraints themselves have reversed.
    for k in kept.iter().filter(|k| k.broken(x, tol)) {
        out.angle_reversed |= matches!(k.rule, Rule::Angle { .. });
        out.forced.push(format!("{:?}", k.rule));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(points: &[P2]) -> impl Fn(usize) -> P2 + '_ {
        |i| points[i]
    }

    #[test]
    fn each_rule_changes_sign_at_its_mirror_image() {
        // u, v on the x axis; p above them; q further along; r up from u.
        let points = [[0.0, 0.0], [10.0, 0.0], [4.0, 3.0], [16.0, 0.0], [0.0, 5.0]];
        let cases = [
            Rule::Side { p: 2, u: 0, v: 1 },
            Rule::Along { a: 0, b: 1, axis: 0 },
            Rule::Sense { a: 0, b: 1, c: 1, d: 3 },
            Rule::Turn { a: 0, b: 1, c: 0, d: 4 },
            Rule::Angle { a: 0, b: 1, c: 0, d: 4, radians: std::f64::consts::FRAC_PI_2 },
        ];
        for rule in cases {
            let drawn = rule.value(&at(&points));
            assert!(drawn > 1.0, "{rule:?}: {drawn}");
            let (point, to) = rule.mirrors(&at(&points))[0];
            let mut moved = points;
            moved[point] = to;
            let mirrored = rule.value(&at(&moved));
            assert!((mirrored + drawn).abs() < 1e-12, "{rule:?}: {mirrored} vs {drawn}");
        }
        // The reflection of p in the line through u and v.
        assert_eq!(Rule::Side { p: 2, u: 0, v: 1 }.mirrors(&at(&points)), [(2, [4.0, -3.0])]);
    }

    #[test]
    fn constraints_that_leave_a_choice_give_rules() {
        let equations = [
            Equation::Distance { a: 0, b: 2, value: 5.0 },
            Equation::Distance { a: 1, b: 2, value: 5.0 },
            Equation::Horizontal { a: 0, b: 1 },
            Equation::Distance { a: 0, b: 1, value: 6.0 },
            Equation::Parallel { a: 0, b: 1, c: 2, d: 3 },
            Equation::Collinear { a: 0, b: 1, c: 4 },
            Equation::Distance { a: 0, b: 4, value: 2.0 },
        ];
        let found = rules(&equations, &[0; 5]);
        assert!(found.contains(&Rule::Sense { a: 0, b: 1, c: 2, d: 3 }));
        assert!(found.contains(&Rule::Along { a: 0, b: 1, axis: 0 }));
        assert!(found.contains(&Rule::Sense { a: 0, b: 1, c: 0, d: 4 }), "{found:?}");
        // Point 2 is a set distance from 0 and from 1: a side of the line between them.
        assert!(found.contains(&Rule::Side { p: 2, u: 0, v: 1 }), "{found:?}");
        // A lone distance leaves a circle of solutions, not two: no rule.
        assert!(rules(&[Equation::Distance { a: 0, b: 1, value: 3.0 }], &[0; 2]).is_empty());
        // Points 1 and 2 are each a distance from point 0, which is solved
        // first: nothing places point 0 on a side of the line between them.
        let spokes = [
            Equation::Distance { a: 0, b: 1, value: 5.0 },
            Equation::Distance { a: 0, b: 2, value: 5.0 },
        ];
        assert!(rules(&spokes, &[0, 1, 2]).is_empty());
        assert_eq!(rules(&spokes, &[2, 0, 1]), [Rule::Side { p: 0, u: 1, v: 2 }]);
    }
}
