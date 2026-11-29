//! What the document means, without a kernel.
//!
//! A build plan defines a solid as a set of points: inside the extrusion,
//! less each hole and cut, plus each boss, and so on in order. That set can
//! be decided for any one point with a few lines of arithmetic, and none of
//! it touches a geometry kernel.
//!
//! The export oracle uses it to check design intent. Points are spread
//! through the part and through every feature, and each is asked two
//! questions: does the plan say it is inside, and is it inside the body the
//! kernel built? A kernel or bridge that drops a feature, misplaces one, or
//! cuts where it should join answers differently, however self-consistent
//! its own measurements are.

use crate::geom_api::Section;
use crate::geom_api::{
    BuildPlan, Frame3, GeomOp, Mesh, ProfileArc, SweepAxis, SweepKind, SweepMode,
};
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;

type P2 = [f64; 2];
type P3 = [f64; 3];

/// Points spread through the whole body.
pub const GLOBAL_SAMPLES: u32 = 4096;
/// Points spread through each feature's own region, so that a small feature
/// is probed however large the part is.
pub const FEATURE_SAMPLES: u32 = 192;
/// Features probed one by one; a plan with more is probed globally only past this.
pub const FEATURE_REGIONS_MAX: usize = 256;

fn cross2(a: P2, b: P2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn sub2(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}

/// Whether `p` is inside the closed polygon through `points`.
fn in_polygon(p: P2, points: &[P2]) -> bool {
    let mut inside = false;
    for (i, a) in points.iter().enumerate() {
        let b = points[(i + 1) % points.len()];
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            inside = !inside;
        }
    }
    inside
}

/// Whether `p` is inside a profile whose edges may be arcs.
///
/// An arc replaces its chord, which moves the outline across the sliver
/// between the two: the part of the arc's disc beyond the chord. A point in
/// that sliver has changed sides, so each sliver flips the polygon's answer.
pub fn in_profile(p: P2, points: &[P2], arcs: &[ProfileArc]) -> bool {
    let mut inside = in_polygon(p, points);
    for arc in arcs {
        let (Some(a), Some(b)) = (points.get(arc.edge), points.get((arc.edge + 1) % points.len()))
        else {
            continue;
        };
        let radius = (a[0] - arc.center[0]).hypot(a[1] - arc.center[1]);
        let within = (p[0] - arc.center[0]).hypot(p[1] - arc.center[1]) < radius;
        // A counter-clockwise arc from a to b lies to the right of the chord a to b.
        let side = cross2(sub2(*b, *a), sub2(p, *a));
        let beyond = if arc.clockwise { side > 0.0 } else { side < 0.0 };
        if within && beyond {
            inside = !inside;
        }
    }
    inside
}

/// Whether a fillet of radius `r` on the corner of `profile` at `corner`
/// removes the point `p`. `None` when the corner has no closed form here: it
/// is not a corner of the profile, it is concave, or an arc meets it.
fn fillet_removes(profile: &[P2], arcs: &[ProfileArc], corner: P2, r: f64, p: P2) -> Option<bool> {
    let n = profile.len();
    let i = profile.iter().position(|q| (q[0] - corner[0]).hypot(q[1] - corner[1]) < 1e-9)?;
    let before = (i + n - 1) % n;
    if arcs.iter().any(|a| a.edge == i || a.edge == before) {
        return None;
    }
    let unit = |v: P2| {
        let length = v[0].hypot(v[1]);
        (length > 0.0).then(|| [v[0] / length, v[1] / length])
    };
    let u = unit(sub2(profile[before], corner))?;
    let v = unit(sub2(profile[(i + 1) % n], corner))?;
    let turn = cross2(u, v);
    // On a counter-clockwise outline a convex corner turns clockwise from the
    // edge behind it to the edge ahead.
    let convex = turn * crate::profile::area(profile, arcs) < 0.0;
    let half = (u[0] * v[0] + u[1] * v[1]).clamp(-1.0, 1.0).acos() / 2.0;
    if !convex || half <= 0.0 || half >= TAU / 4.0 - 1e-12 {
        return None;
    }
    let bisector = unit([u[0] + v[0], u[1] + v[1]])?;
    let reach = r / half.sin();
    let centre = [corner[0] + bisector[0] * reach, corner[1] + bisector[1] * reach];
    let d = sub2(p, corner);
    let tangent = r / half.tan();
    // The corner piece: between the two edges, short of both tangent points.
    let in_wedge = cross2(u, d) * turn >= 0.0 && cross2(d, v) * turn >= 0.0;
    let near = d[0] * u[0] + d[1] * u[1] <= tangent && d[0] * v[0] + d[1] * v[1] <= tangent;
    Some(in_wedge && near && (p[0] - centre[0]).hypot(p[1] - centre[1]) > r)
}

/// Whether `p` is inside what a sweep makes.
fn in_sweep(sweep: &SweepKind, profile: &[P2], arcs: &[ProfileArc], frame: &Frame3, p: P3) -> bool {
    let q = frame.local_point(p);
    match sweep {
        SweepKind::Prism { from, to } => {
            q[2] > *from && q[2] < *to && in_profile([q[0], q[1]], profile, arcs)
        }
        SweepKind::Revolve { axis, degrees } => {
            // (along the axis, across it in the sketch, out of the sketch plane).
            let (along, across) = if *axis == SweepAxis::X { (q[0], q[1]) } else { (q[1], q[0]) };
            let out = q[2];
            // The profile lies wholly on one side of the axis.
            let (lo, hi) = crate::profile::extents(profile, arcs);
            let k = usize::from(*axis == SweepAxis::X);
            let side = if lo[k] + hi[k] >= 0.0 { 1.0 } else { -1.0 };
            let radius = across.hypot(out);
            // A right-handed turn about x takes +y towards +z; about y, +x towards -z.
            let turned = if *axis == SweepAxis::X { out * side } else { -out * side };
            let angle = turned.atan2(across * side).rem_euclid(TAU);
            let at =
                if *axis == SweepAxis::X { [along, side * radius] } else { [side * radius, along] };
            angle <= degrees.to_radians() && in_profile(at, profile, arcs)
        }
    }
}

/// Whether `p` is inside a loft. `None` unless the sections are polygons on
/// parallel planes with the same axes: there, each level between two
/// sections is the polygon part way from one to the other.
fn in_loft(sections: &[Section], p: P3) -> Option<bool> {
    let base = sections.first()?.frame;
    let q = base.local_point(p);
    // Each section as a polygon in the first section's coordinates, and its height.
    let mut levels: Vec<(f64, Vec<P2>)> = Vec::with_capacity(sections.len());
    for s in sections {
        let same = |a: P3, b: P3| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-12);
        if !s.arcs.is_empty() || !same(s.frame.x, base.x) || !same(s.frame.y, base.y) {
            return None;
        }
        let height = base.local_point(s.frame.origin)[2];
        let polygon = s
            .profile
            .iter()
            .map(|u| {
                let w = base.local_point(s.frame.at(u[0], u[1], 0.0));
                [w[0], w[1]]
            })
            .collect();
        levels.push((height, polygon));
    }
    for pair in levels.windows(2) {
        let ((h0, a), (h1, b)) = (&pair[0], &pair[1]);
        if (h1 - h0).abs() < 1e-12 || a.len() != b.len() {
            return None;
        }
        let t = (q[2] - h0) / (h1 - h0);
        if t > 0.0 && t < 1.0 {
            let level: Vec<P2> = a
                .iter()
                .zip(b)
                .map(|(u, v)| [u[0] + t * (v[0] - u[0]), u[1] + t * (v[1] - u[1])])
                .collect();
            return Some(in_polygon([q[0], q[1]], &level));
        }
    }
    Some(false)
}

fn sub3(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot3(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: P3, b: P3) -> P3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit3(a: P3) -> Option<P3> {
    let length = dot3(a, a).sqrt();
    (length > 1e-12).then(|| a.map(|v| v / length))
}

/// `v` carried round a corner of a path: turned by the least rotation that
/// takes the direction `from` to the direction `to` (Rodrigues' formula).
fn carried(v: P3, from: P3, to: P3) -> P3 {
    let axis = cross3(from, to);
    let (sin, cos) = (dot3(axis, axis).sqrt(), dot3(from, to));
    let Some(k) = unit3(axis) else { return v };
    let (kxv, kv) = (cross3(k, v), dot3(k, v));
    [0, 1, 2].map(|i| v[i] * cos + kxv[i] * sin + k[i] * kv * (1.0 - cos))
}

/// Whether `p` is inside a profile swept along straight segments with mitred
/// corners. Each segment is a prism of the profile, carried round the corner
/// before it and cut off by the planes that halve the corners at its ends.
/// `None` for a path that doubles back or closes on itself.
fn in_pipe(
    profile: &[P2],
    arcs: &[ProfileArc],
    frame: &Frame3,
    path: &[P3],
    p: P3,
) -> Option<bool> {
    let (first, last) = (path.first()?, path.last()?);
    if dot3(sub3(*last, *first), sub3(*last, *first)).sqrt() < 1e-9 {
        return None;
    }
    let mut directions = Vec::with_capacity(path.len());
    for pair in path.windows(2) {
        directions.push(unit3(sub3(pair[1], pair[0]))?);
    }
    // Where the path starts, in the profile's own coordinates.
    let start = frame.local_point(*first);
    let (mut x, mut y) = (frame.x, frame.y);
    let mut inside = false;
    for (k, d) in directions.iter().enumerate() {
        if k > 0 {
            let before = directions[k - 1];
            if dot3(before, *d) < -1.0 + 1e-9 {
                return None;
            }
            (x, y) = (carried(x, before, *d), carried(y, before, *d));
        }
        // The plane a segment starts or ends on: square to it at an end of the
        // path, halving the corner anywhere else.
        let entry = match k {
            0 => *d,
            _ => unit3([0, 1, 2].map(|i| directions[k - 1][i] + d[i]))?,
        };
        let exit = match directions.get(k + 1) {
            Some(next) => unit3([0, 1, 2].map(|i| d[i] + next[i]))?,
            None => *d,
        };
        let from_start = sub3(p, path[k]);
        let between = dot3(from_start, entry) > 0.0 && dot3(sub3(p, path[k + 1]), exit) < 0.0;
        let at = [start[0] + dot3(from_start, x), start[1] + dot3(from_start, y)];
        inside |= between && in_profile(at, profile, arcs);
    }
    Some(inside)
}

/// Applies one operation of the plan to the answer so far. `depth` is the
/// extrusion's, which through-holes are cut across. `None`: no closed form.
fn apply(op: &GeomOp, plan: &BuildPlan, depth: f64, inside: bool, p: P3) -> Option<bool> {
    let xy = [p[0], p[1]];
    Some(match op {
        GeomOp::Extrude { profile, depth, arcs, .. } => {
            p[2] > 0.0 && p[2] < *depth && in_profile(xy, profile, arcs)
        }
        GeomOp::ThroughHoles { centers, diameter, .. } => {
            let within = |c: &P2| (xy[0] - c[0]).hypot(xy[1] - c[1]) < diameter / 2.0;
            let reached = p[2] > -depth && p[2] < 2.0 * depth;
            inside && !(reached && centers.iter().any(within))
        }
        GeomOp::BoxCut { boxes, .. } => {
            let within = |b: &[f64; 6]| (0..3).all(|k| p[k] > b[k] && p[k] < b[k + 3]);
            inside && !boxes.iter().any(within)
        }
        GeomOp::ProfileCut { profile, z0, z1, arcs, .. } => {
            inside && !(p[2] > *z0 && p[2] < *z1 && in_profile(xy, profile, arcs))
        }
        GeomOp::FilletCorners { target, corners, radius, .. } => {
            let extruded = plan.ops.iter().find(|o| o.feature() == target);
            let Some(GeomOp::Extrude { profile, arcs, .. }) = extruded else { return None };
            let mut removed = false;
            for corner in corners {
                removed |= fillet_removes(profile, arcs, *corner, *radius, xy)?;
            }
            inside && !removed
        }
        GeomOp::Sweep { mode, sweep, profile, arcs, frame, .. } => {
            let within = in_sweep(sweep, profile, arcs, frame, p);
            match mode {
                SweepMode::New => within,
                SweepMode::Join => inside || within,
                SweepMode::Cut => inside && !within,
            }
        }
        GeomOp::Loft { mode, sections, smooth, .. } => {
            // A smooth loft's sides are the kernel's own fit: no closed form.
            if *smooth && sections.len() > 2 {
                return None;
            }
            let within = in_loft(sections, p)?;
            match mode {
                SweepMode::New => within,
                SweepMode::Join => inside || within,
                SweepMode::Cut => inside && !within,
            }
        }
        GeomOp::Pipe { mode, profile, arcs, frame, path, .. } => {
            let within = in_pipe(profile, arcs, frame, path, p)?;
            match mode {
                SweepMode::New => within,
                SweepMode::Join => inside || within,
                SweepMode::Cut => inside && !within,
            }
        }
        // A blend only moves the surface near the edges it works on. The
        // answer away from every surface stands; `blend_reach` says how far.
        GeomOp::BlendEdges { .. } => inside,
        GeomOp::Shell { .. } | GeomOp::ImportStep { .. } => return None,
    })
}

/// Whether the plan's solid contains `p`. `None` when some operation of the
/// plan has no closed form here.
pub fn contains(plan: &BuildPlan, p: P3) -> Option<bool> {
    let depth = plan
        .ops
        .iter()
        .find_map(|op| match op {
            GeomOp::Extrude { depth, .. } => Some(*depth),
            _ => None,
        })
        .unwrap_or(0.0);
    let mut inside = false;
    for op in &plan.ops {
        inside = apply(op, plan, depth, inside, p)?;
    }
    Some(inside)
}

/// The box that holds every point, grown by `reach` each way.
fn box_round(points: impl Iterator<Item = P3>, reach: f64) -> (P3, P3) {
    let mut out = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for q in points {
        for (k, v) in q.into_iter().enumerate() {
            out.0[k] = out.0[k].min(v - reach);
            out.1[k] = out.1[k].max(v + reach);
        }
    }
    out
}

/// The box a feature works in: where its own points are sampled.
fn region(op: &GeomOp, whole: (P3, P3)) -> Vec<(P3, P3)> {
    let (lo, hi) = whole;
    let column = |c: &P2, r: f64| ([c[0] - r, c[1] - r, lo[2]], [c[0] + r, c[1] + r, hi[2]]);
    let framed = |frame: &Frame3, a: P3, b: P3| {
        let mut out = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for corner in 0..8u8 {
            let pick = |k: usize| if corner >> k & 1 == 0 { a[k] } else { b[k] };
            for (k, w) in frame.at(pick(0), pick(1), pick(2)).into_iter().enumerate() {
                out.0[k] = out.0[k].min(w);
                out.1[k] = out.1[k].max(w);
            }
        }
        out
    };
    match op {
        GeomOp::ThroughHoles { centers, diameter, .. } => {
            centers.iter().map(|c| column(c, diameter / 2.0)).collect()
        }
        GeomOp::FilletCorners { corners, radius, .. } => {
            corners.iter().map(|c| column(c, *radius)).collect()
        }
        GeomOp::BoxCut { boxes, .. } => {
            boxes.iter().map(|b| ([b[0], b[1], b[2]], [b[3], b[4], b[5]])).collect()
        }
        GeomOp::ProfileCut { profile, arcs, z0, z1, .. } => {
            let (a, b) = crate::profile::extents(profile, arcs);
            vec![([a[0], a[1], *z0], [b[0], b[1], *z1])]
        }
        GeomOp::Sweep { sweep, profile, arcs, frame, .. } => {
            let (a, b) = crate::profile::extents(profile, arcs);
            match sweep {
                SweepKind::Prism { from, to } => {
                    vec![framed(frame, [a[0], a[1], *from], [b[0], b[1], *to])]
                }
                SweepKind::Revolve { axis, .. } => {
                    let k = usize::from(*axis == SweepAxis::X);
                    let r = a[k].abs().max(b[k].abs());
                    let (mut low, mut high) = ([-r, -r, -r], [r, r, r]);
                    (low[1 - k], high[1 - k]) = (a[1 - k], b[1 - k]);
                    vec![framed(frame, low, high)]
                }
            }
        }
        GeomOp::Loft { sections, .. } => {
            let corners =
                sections.iter().flat_map(|s| s.profile.iter().map(|u| s.frame.at(u[0], u[1], 0.0)));
            vec![box_round(corners, 0.0)]
        }
        GeomOp::Pipe { profile, arcs, path, .. } => {
            // The path's box, grown by how far the profile reaches from it.
            let (a, b) = crate::profile::extents(profile, arcs);
            let reach = a[0].hypot(a[1]).max(b[0].hypot(b[1]));
            vec![box_round(path.iter().copied(), reach)]
        }
        GeomOp::Extrude { .. }
        | GeomOp::BlendEdges { .. }
        | GeomOp::Shell { .. }
        | GeomOp::ImportStep { .. } => vec![],
    }
}

/// Term `i` of the Halton sequence in base `base`: evenly spread in [0, 1).
fn halton(mut i: u32, base: u32) -> f64 {
    let (mut f, mut out) = (1.0, 0.0);
    while i > 0 {
        f /= f64::from(base);
        out += f * f64::from(i % base);
        i /= base;
    }
    out
}

/// `count` points spread evenly through a box grown by a tenth each way.
fn spread(bounds: (P3, P3), count: u32, out: &mut Vec<P3>) {
    let (lo, hi) = bounds;
    for i in 1..=count {
        let t = [halton(i, 2), halton(i, 3), halton(i, 5)];
        out.push([0, 1, 2].map(|k| {
            let margin = 0.1 * (hi[k] - lo[k]);
            lo[k] - margin + t[k] * (hi[k] - lo[k] + 2.0 * margin)
        }));
    }
}

/// How a ray from `p` along `d` meets a triangle: a clean crossing, a miss,
/// or a graze along an edge or vertex that cannot be counted either way.
enum Hit {
    Miss,
    Crossing,
    Graze,
}

fn ray_triangle(p: P3, d: P3, t: [P3; 3]) -> Hit {
    let sub = |a: P3, b: P3| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let dot = |a: P3, b: P3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cross = |a: P3, b: P3| {
        [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
    };
    let (e1, e2) = (sub(t[1], t[0]), sub(t[2], t[0]));
    let h = cross(d, e2);
    let det = dot(e1, h);
    let scale = dot(e1, e1).max(dot(e2, e2));
    if det.abs() <= 1e-14 * scale {
        return Hit::Miss;
    }
    let s = sub(p, t[0]);
    let u = dot(s, h) / det;
    let q = cross(s, e1);
    let v = dot(d, q) / det;
    let along = dot(e2, q) / det;
    let edge = 1e-9;
    if u < -edge || v < -edge || u + v > 1.0 + edge || along <= 0.0 {
        return Hit::Miss;
    }
    if u < edge || v < edge || u + v > 1.0 - edge {
        return Hit::Graze;
    }
    Hit::Crossing
}

/// Whether `p` is inside a closed mesh, by counting crossings of one ray.
/// `None` when the ray grazes an edge and the count cannot be trusted.
fn in_mesh(mesh: &Mesh, p: P3) -> Option<bool> {
    // No two components in a simple ratio, so the ray follows no mesh edge.
    const RAY: P3 = [0.371_390_676, 0.557_086_015, 0.742_781_353];
    let mut crossings = 0u32;
    for t in &mesh.triangles {
        let corner = |k: usize| mesh.positions.get(t[k] as usize).copied();
        let (Some(a), Some(b), Some(c)) = (corner(0), corner(1), corner(2)) else { return None };
        // The ray climbs along every axis: a triangle wholly behind `p` on
        // any of them cannot be met.
        if (0..3).any(|k| a[k].max(b[k]).max(c[k]) < p[k]) {
            continue;
        }
        match ray_triangle(p, RAY, [a, b, c]) {
            Hit::Miss => {}
            Hit::Crossing => crossings += 1,
            Hit::Graze => return None,
        }
    }
    Some(crossings % 2 == 1)
}

/// The outcome of comparing the plan's solid with the body that was built.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Intent {
    /// `point_membership`, or `unavailable` with the reason in `note`.
    pub method: String,
    pub passed: bool,
    /// Whether anything was compared. An `unavailable` result passes without
    /// having checked anything.
    pub checked: bool,
    /// Points tried.
    pub samples: u32,
    /// Points clear of every surface, where both answers are firm.
    pub compared: u32,
    /// Of those, the points the plan puts inside the solid.
    pub inside: u32,
    /// Points where the plan and the body disagree. Any is a failure.
    pub disagreements: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_disagreement: Option<P3>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl Intent {
    /// A plan with an operation that has no closed form is not judged.
    fn unavailable(why: &str) -> Intent {
        Intent {
            method: "unavailable".into(),
            passed: true,
            checked: false,
            samples: 0,
            compared: 0,
            inside: 0,
            disagreements: 0,
            first_disagreement: None,
            note: why.to_string(),
        }
    }
}

/// The plan's answer at `p`, when it is the same all round `p` at distance
/// `band`: a point that close to a surface is left out, because the mesh is
/// only that close to the true shape.
fn firm(plan: &BuildPlan, p: P3, band: f64) -> Option<bool> {
    let here = contains(plan, p)?;
    for k in 0..3 {
        for sign in [-1.0, 1.0] {
            let mut q = p;
            q[k] += sign * band;
            if contains(plan, q)? != here {
                return None;
            }
        }
    }
    Some(here)
}

/// How far from a surface of the unblended solid an edge fillet or chamfer
/// can have moved material: nothing further than this is affected. Twice the
/// largest blend, which allows for a surface at any angle to the axes the
/// neighbourhood of a point is probed along.
fn blend_reach(plan: &BuildPlan) -> f64 {
    plan.ops
        .iter()
        .filter_map(|op| match op {
            GeomOp::BlendEdges { size, .. } => Some(2.0 * size),
            _ => None,
        })
        .fold(0.0, f64::max)
}

/// Compares the plan's solid with a mesh of the body, point by point.
/// `bounds` is the body's bounding box and `band` how far the mesh may lie
/// from the true surface.
pub fn compare(plan: &BuildPlan, mesh: &Mesh, bounds: (P3, P3), band: f64) -> Intent {
    assert!(band > 0.0);
    let centre = [0, 1, 2].map(|k| (bounds.0[k] + bounds.1[k]) / 2.0);
    if contains(plan, centre).is_none() {
        return Intent::unavailable(
            "the plan has an operation with no closed form here: an import, a shell, a smooth \
             loft, a loft between planes that are not parallel, a path that closes or doubles \
             back, or a \
             corner fillet on a corner that is concave or meets an arc",
        );
    }
    let blended = blend_reach(plan);
    let band = band.max(blended);
    let mut points = Vec::new();
    spread(bounds, GLOBAL_SAMPLES, &mut points);
    let regions = plan.ops.iter().flat_map(|op| region(op, bounds)).take(FEATURE_REGIONS_MAX);
    for r in regions {
        spread(r, FEATURE_SAMPLES, &mut points);
    }
    let mut out = Intent {
        method: "point_membership".into(),
        passed: false,
        checked: true,
        samples: u32::try_from(points.len()).unwrap_or(u32::MAX),
        compared: 0,
        inside: 0,
        disagreements: 0,
        first_disagreement: None,
        note: match blended > 0.0 {
            true => format!(
                "edge fillets and chamfers have no point model: points within {blended} of a \
                 surface of the part before blending were left out"
            ),
            false => String::new(),
        },
    };
    for p in points {
        // The plan is asked first: it is cheap, and most points near a surface stop here.
        let Some(planned) = firm(plan, p, band) else { continue };
        let Some(built) = in_mesh(mesh, p) else { continue };
        out.compared += 1;
        out.inside += u32::from(planned);
        if planned != built {
            out.disagreements += 1;
            out.first_disagreement.get_or_insert(p);
        }
    }
    // A part no thicker than its blends reach has no interior left to look at.
    if blended > 0.0 && out.inside == 0 && out.disagreements == 0 {
        return Intent::unavailable(
            "edge fillets and chamfers have no point model, and this part is too thin for any \
             point inside it to be clear of them",
        );
    }
    // A comparison that never looked inside the part has shown nothing.
    out.passed = out.disagreements == 0 && out.inside > 0;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(half: f64) -> Vec<P2> {
        vec![[-half, -half], [half, -half], [half, half], [-half, half]]
    }

    fn block() -> GeomOp {
        GeomOp::Extrude { feature: "block".into(), profile: square(10.0), depth: 4.0, arcs: vec![] }
    }

    /// The block as twelve outward triangles.
    fn block_mesh() -> Mesh {
        let corner = |i: u32| {
            let pick = |bit: u32, lo: f64, hi: f64| if i >> bit & 1 == 0 { lo } else { hi };
            [pick(0, -10.0, 10.0), pick(1, -10.0, 10.0), pick(2, 0.0, 4.0)]
        };
        let quads =
            [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let triangles =
            quads.iter().flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]).collect();
        Mesh { positions: (0..8).map(corner).collect(), triangles }
    }

    const BOUNDS: (P3, P3) = ([-10.0, -10.0, 0.0], [10.0, 10.0, 4.0]);

    #[test]
    fn a_profile_with_arcs_contains_its_bulges_and_not_its_bites() {
        // A square with a half disc added on the right and one bitten out of the left.
        let points = square(2.0);
        let arcs = [
            ProfileArc { edge: 1, center: [2.0, 0.0], clockwise: false },
            ProfileArc { edge: 3, center: [-2.0, 0.0], clockwise: true },
        ];
        assert!(in_profile([0.0, 0.0], &points, &arcs));
        assert!(in_profile([3.5, 0.0], &points, &arcs), "the bulge is inside");
        assert!(!in_profile([4.1, 0.0], &points, &arcs));
        assert!(!in_profile([-1.0, 0.0], &points, &arcs), "the bite is outside");
        assert!(in_profile([-1.0, 1.9], &points, &arcs));
        // A circle is two points joined by two arcs.
        let circle = [[-3.0, 0.0], [3.0, 0.0]];
        let round = [
            ProfileArc { edge: 0, center: [0.0, 0.0], clockwise: false },
            ProfileArc { edge: 1, center: [0.0, 0.0], clockwise: false },
        ];
        assert!(
            in_profile([2.0, 2.0], &circle, &round) && in_profile([-2.0, -2.0], &circle, &round)
        );
        assert!(!in_profile([2.2, 2.2], &circle, &round));
    }

    #[test]
    fn the_plan_decides_membership_feature_by_feature() {
        let top = Frame3 { origin: [0.0, 0.0, 4.0], ..Frame3::default() };
        let sweep = |feature: &str, mode, sweep, half| GeomOp::Sweep {
            feature: feature.into(),
            target: Some("block".into()),
            mode,
            sweep,
            profile: square(half),
            arcs: vec![],
            frame: top,
        };
        let plan = BuildPlan {
            ops: vec![
                block(),
                GeomOp::ThroughHoles {
                    feature: "hole".into(),
                    target: "block".into(),
                    centers: vec![[7.0, 7.0]],
                    diameter: 2.0,
                },
                sweep("boss", SweepMode::Join, SweepKind::Prism { from: 0.0, to: 3.0 }, 4.0),
                sweep("well", SweepMode::Cut, SweepKind::Prism { from: -5.0, to: 0.0 }, 1.0),
            ],
        };
        let at = |x, y, z| contains(&plan, [x, y, z]);
        assert_eq!(at(5.0, 5.0, 2.0), Some(true));
        assert_eq!(at(7.0, 7.0, 2.0), Some(false), "in the hole");
        assert_eq!(at(3.0, 3.0, 6.0), Some(true), "in the boss");
        assert_eq!(at(5.0, 5.0, 6.0), Some(false), "beside the boss");
        assert_eq!(at(0.0, 0.0, 3.0), Some(false), "in the well, cut from the plate's top");
        assert_eq!(at(0.0, 0.0, 5.0), Some(true), "the well starts at the plate's top");
        assert_eq!(at(0.0, 0.0, -0.5), Some(false));
    }

    #[test]
    fn a_revolve_is_decided_by_radius_height_and_angle() {
        let section = vec![[5.0, 0.0], [8.0, 0.0], [8.0, 10.0], [5.0, 10.0]];
        let ring = |axis, degrees, profile: Vec<P2>| BuildPlan {
            ops: vec![GeomOp::Sweep {
                feature: "ring".into(),
                target: None,
                mode: SweepMode::New,
                sweep: SweepKind::Revolve { axis, degrees },
                profile,
                arcs: vec![],
                frame: Frame3::default(),
            }],
        };
        let full = ring(SweepAxis::Y, 360.0, section.clone());
        assert_eq!(contains(&full, [0.0, 5.0, -6.0]), Some(true));
        assert_eq!(contains(&full, [0.0, 5.0, -4.0]), Some(false), "in the bore");
        // A quarter turn about +Y starts at +X and runs towards -Z.
        let quarter = ring(SweepAxis::Y, 90.0, section.clone());
        assert_eq!(contains(&quarter, [4.5, 5.0, -4.5]), Some(true));
        assert_eq!(contains(&quarter, [4.5, 5.0, 4.5]), Some(false));
        // About +X, +Y turns towards +Z.
        let turned: Vec<P2> = section.iter().map(|p| [p[1], p[0]]).rev().collect();
        let about_x = ring(SweepAxis::X, 90.0, turned);
        assert_eq!(contains(&about_x, [5.0, 4.5, 4.5]), Some(true));
        assert_eq!(contains(&about_x, [5.0, 4.5, -4.5]), Some(false));
    }

    #[test]
    fn a_swept_profile_is_decided_segment_by_segment() {
        // A 4 x 2 bar on the YZ plane, swept along +X for 30 then +Y for 20.
        let plan = BuildPlan {
            ops: vec![GeomOp::Pipe {
                feature: "bar".into(),
                target: None,
                mode: SweepMode::New,
                profile: vec![[-2.0, -1.0], [2.0, -1.0], [2.0, 1.0], [-2.0, 1.0]],
                arcs: vec![],
                frame: Frame3 { origin: [0.0; 3], x: [0.0, 1.0, 0.0], y: [0.0, 0.0, 1.0] },
                path: vec![[0.0, 0.0, 0.0], [30.0, 0.0, 0.0], [30.0, 20.0, 0.0]],
            }],
        };
        let at = |x, y, z| contains(&plan, [x, y, z]);
        assert_eq!(at(10.0, 1.5, 0.5), Some(true), "in the first leg");
        assert_eq!(at(10.0, 2.5, 0.5), Some(false), "beside it");
        assert_eq!(at(10.0, 0.0, 1.5), Some(false), "above it");
        assert_eq!(at(29.0, 10.0, 0.0), Some(true), "in the second leg, carried round the corner");
        assert_eq!(at(31.0, -1.5, 0.0), Some(true), "the outside of the mitre");
        assert_eq!(at(33.0, 10.0, 0.0), Some(false));
        assert_eq!(at(-1.0, 0.0, 0.0), Some(false), "before the start");
        assert_eq!(at(30.0, 21.0, 0.0), Some(false), "past the end");
    }

    #[test]
    fn a_fillet_removes_the_corner_beyond_its_arc() {
        let fillet = GeomOp::FilletCorners {
            feature: "round".into(),
            target: "block".into(),
            corners: vec![[10.0, 10.0]],
            radius: 3.0,
        };
        let plan = BuildPlan { ops: vec![block(), fillet] };
        assert_eq!(contains(&plan, [9.8, 9.8, 2.0]), Some(false), "the tip of the corner");
        assert_eq!(contains(&plan, [8.0, 8.0, 2.0]), Some(true), "within the arc");
        assert_eq!(contains(&plan, [9.8, 5.0, 2.0]), Some(true), "along the edge");
        assert_eq!(contains(&plan, [-9.8, -9.8, 2.0]), Some(true), "another corner");
    }

    #[test]
    fn a_body_that_is_what_the_plan_says_agrees_everywhere() {
        let plan = BuildPlan { ops: vec![block()] };
        let intent = compare(&plan, &block_mesh(), BOUNDS, 0.05);
        assert!(intent.passed, "{intent:?}");
        assert!(intent.compared > 3000 && intent.inside > 1000, "{intent:?}");
    }

    #[test]
    fn a_body_missing_a_feature_or_with_one_misplaced_is_caught() {
        let hole = |at: P2| GeomOp::ThroughHoles {
            feature: "hole".into(),
            target: "block".into(),
            centers: vec![at],
            diameter: 1.0,
        };
        // The kernel "forgot" a hole that takes a quarter of a percent of the volume.
        let plan = BuildPlan { ops: vec![block(), hole([6.0, -3.0])] };
        let intent = compare(&plan, &block_mesh(), BOUNDS, 0.05);
        assert!(!intent.passed && intent.disagreements > 0, "{intent:?}");
        let p = intent.first_disagreement.unwrap();
        assert!((p[0] - 6.0).hypot(p[1] + 3.0) < 0.5, "{p:?}");
        // A pocket that the kernel never cut.
        let pocket = GeomOp::Sweep {
            feature: "well".into(),
            target: Some("block".into()),
            mode: SweepMode::Cut,
            sweep: SweepKind::Prism { from: -1.0, to: 0.0 },
            profile: square(0.5),
            arcs: vec![],
            frame: Frame3 { origin: [-7.0, 7.0, 4.0], ..Frame3::default() },
        };
        let plan = BuildPlan { ops: vec![block(), pocket] };
        assert!(!compare(&plan, &block_mesh(), BOUNDS, 0.05).passed);
    }

    #[test]
    fn a_plan_with_no_closed_form_is_not_judged() {
        let plan = BuildPlan {
            ops: vec![GeomOp::ImportStep { feature: "in".into(), step: String::new() }],
        };
        let intent = compare(&plan, &block_mesh(), BOUNDS, 0.05);
        assert_eq!((intent.method.as_str(), intent.passed), ("unavailable", true));
    }
}
