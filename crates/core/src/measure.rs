//! Backend-neutral measurements over what a geometry worker returns.
//!
//! Checks are computed from the kernel's B-rep edges and tessellation, never
//! from the parameters that drove the build. Sketch entities are attributed to
//! kernel entities by geometric predicate.

use crate::eval::HoleSet;
use crate::geom_api::{EdgeSample, FaceInfo, GeomResponse, Mesh, ProfileArc};
use crate::schema::{Failure, FailureCode, Res};
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
use std::f64::consts::TAU;

type V3 = [f64; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}

#[derive(Debug, Clone, Serialize)]
pub struct MeshReport {
    pub triangles: usize,
    pub vertices: usize,
    /// Every edge is shared by exactly two triangles with opposite directions.
    pub watertight: bool,
    pub open_edges: usize,
    pub non_manifold_edges: usize,
    pub volume: f64,
    /// Total area of the triangles.
    pub area: f64,
}

/// Grid cell of a coordinate, for a grid of pitch `weld`.
/// Worker replies are validated to `COORDINATE_ABS_MAX` and documents to
/// `TOLERANCE_LINEAR_MIN`, which keeps the quotient far inside `i64`.
fn cell(v: f64, weld: f64) -> i64 {
    let q = (v / weld).floor();
    assert!(q.abs() < 9.0e18, "coordinate {v} is outside the weld grid");
    // In range by the assertion above.
    #[allow(clippy::cast_possible_truncation)]
    {
        q as i64
    }
}

/// Merges vertices that lie within `weld` of each other. Returns, for each
/// vertex, the index of the group it joined, and the number of groups.
///
/// Snapping to a grid is not enough: two points a hair apart can straddle a
/// cell boundary. Each vertex is therefore compared, by distance, with the
/// groups in its own cell and the 26 around it, and joins the first within
/// reach. The result depends only on vertex order.
pub(crate) fn weld_vertices(positions: &[V3], weld: f64) -> (Vec<usize>, usize) {
    assert!(weld > 0.0);
    let mut groups: Vec<V3> = Vec::new();
    let mut by_cell: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    let mut remap = Vec::with_capacity(positions.len());
    for p in positions {
        let home = p.map(|v| cell(v, weld));
        let mut found = None;
        'search: for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let near = [home[0] + dx, home[1] + dy, home[2] + dz];
                    let hit = by_cell
                        .get(&near)
                        .into_iter()
                        .flatten()
                        .find(|g| norm(sub(groups[**g], *p)) <= weld);
                    if let Some(g) = hit {
                        found = Some(*g);
                        break 'search;
                    }
                }
            }
        }
        let group = found.unwrap_or_else(|| {
            groups.push(*p);
            by_cell.entry(home).or_default().push(groups.len() - 1);
            groups.len() - 1
        });
        remap.push(group);
    }
    assert_eq!(remap.len(), positions.len());
    (remap, groups.len())
}

pub fn mesh_report(mesh: &Mesh, weld: f64) -> MeshReport {
    let (remap, vertices) = weld_vertices(&mesh.positions, weld);
    let mut edges: HashMap<(usize, usize), (u32, u32)> = HashMap::new();
    let (mut volume, mut area) = (0.0, 0.0);
    let mut triangles = 0;
    for t in &mesh.triangles {
        let [a, b, c] = t.map(|i| remap[i as usize]);
        if a == b || b == c || a == c {
            continue;
        }
        triangles += 1;
        let [p, q, r] = t.map(|i| mesh.positions[i as usize]);
        volume += dot(p, cross(q, r)) / 6.0;
        area += norm(cross(sub(q, p), sub(r, p))) / 2.0;
        for (u, v) in [(a, b), (b, c), (c, a)] {
            let e = edges.entry((u.min(v), u.max(v))).or_default();
            if u < v {
                e.0 += 1;
            } else {
                e.1 += 1;
            }
        }
    }
    let open_edges = edges.values().filter(|(f, b)| f + b == 1).count();
    let non_manifold_edges =
        edges.values().filter(|(f, b)| f + b != 1 && (*f != 1 || *b != 1)).count();
    MeshReport {
        triangles,
        vertices,
        watertight: triangles > 0 && open_edges == 0 && non_manifold_edges == 0,
        open_edges,
        non_manifold_edges,
        volume,
        area,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Rim {
    pub center: V3,
    pub normal: V3,
    pub radius: f64,
    /// Total angle covered by the arcs that make up this rim.
    pub coverage: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BodyFacts {
    pub solids: usize,
    pub kernel_valid: bool,
    /// Exact B-rep volume from the kernel, when it reports one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kernel_volume: Option<f64>,
    pub faces: usize,
    pub mesh: MeshReport,
    pub bbox_min: V3,
    pub bbox_max: V3,
    /// `kernel`: exact, from the B-rep. `tessellation`: from the mesh, so a
    /// curved side falls short by up to the chord tolerance.
    pub bbox_method: &'static str,
    /// Centre of mass at uniform density. `kernel`: exact, from the B-rep.
    /// `tessellation`: from the mesh. Absent when the mesh encloses nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub centroid: Option<V3>,
    pub centroid_method: &'static str,
    /// Where each face came from, when the backend reports face history.
    #[serde(skip)]
    pub face_info: Option<Vec<FaceInfo>>,
    /// The mesh itself, for checks that measure through the body.
    #[serde(skip)]
    pub surface: Mesh,
    /// How many of the mesh's triangles belong to each face, in face order.
    #[serde(skip)]
    pub face_triangles: Option<Vec<u32>>,
    #[serde(skip)]
    pub lines: Vec<[V3; 2]>,
    #[serde(skip)]
    pub rims: Vec<Rim>,
    pub line_edges: usize,
    pub circular_rims: usize,
    pub unclassified_edges: usize,
}

enum EdgeKind {
    Line(V3, V3),
    Arc { center: V3, normal: V3, radius: f64, angle: f64 },
    Other,
}

fn classify(e: &EdgeSample, tol: f64) -> EdgeKind {
    let p = &e.points;
    if p.len() < 2 {
        return EdgeKind::Other;
    }
    let (a, b) = (p[0], p[p.len() - 1]);
    let chord = sub(b, a);
    let len = norm(chord);
    if len > tol && p.iter().all(|q| norm(cross(sub(*q, a), chord)) / len < tol) {
        return EdgeKind::Line(a, b);
    }
    if p.len() < 4 {
        return EdgeKind::Other;
    }
    // Three well separated samples; a closed edge returns to its start.
    let closed = len <= tol;
    let (q1, q2) = if closed { (p[p.len() / 3], p[2 * p.len() / 3]) } else { (p[p.len() / 2], b) };
    let (ab, ac) = (sub(q1, a), sub(q2, a));
    let n = cross(ab, ac);
    let n2 = dot(n, n);
    if n2 < 1e-18 {
        return EdgeKind::Other;
    }
    let t1 = cross(n, ab);
    let t2 = cross(ac, n);
    let center = [0, 1, 2].map(|k| a[k] + (t1[k] * dot(ac, ac) + t2[k] * dot(ab, ab)) / (2.0 * n2));
    let radius = norm(sub(a, center));
    if !p.iter().all(|q| (norm(sub(*q, center)) - radius).abs() < tol) {
        return EdgeKind::Other;
    }
    let mut normal = n.map(|v| v / n2.sqrt());
    let lead = normal.iter().copied().fold(0.0f64, |m, v| if v.abs() > m.abs() { v } else { m });
    if lead < 0.0 {
        normal = normal.map(|v| -v);
    }
    let angle: f64 = p
        .windows(2)
        .map(|w| {
            let (u, v) = (sub(w[0], center), sub(w[1], center));
            norm(cross(u, v)).atan2(dot(u, v))
        })
        .sum();
    EdgeKind::Arc { center, normal, radius, angle }
}

/// Centre of mass of the volume a closed mesh encloses: each triangle and the
/// origin make a tetrahedron, weighted by its signed volume.
fn mesh_centroid(mesh: &Mesh) -> Option<V3> {
    let (mut volume, mut moment) = (0.0, [0.0; 3]);
    for t in &mesh.triangles {
        let corner = |k: usize| mesh.positions.get(t[k] as usize).copied();
        let (Some(p), Some(q), Some(r)) = (corner(0), corner(1), corner(2)) else {
            return None;
        };
        let v = dot(p, cross(q, r)) / 6.0;
        volume += v;
        for k in 0..3 {
            moment[k] += v * (p[k] + q[k] + r[k]) / 4.0;
        }
    }
    (volume.abs() > f64::MIN_POSITIVE).then(|| moment.map(|m| m / volume))
}

pub fn body_facts(resp: &GeomResponse, tol: f64) -> BodyFacts {
    let mut lines = Vec::new();
    let mut rims: Vec<Rim> = Vec::new();
    let mut other = 0;
    for e in &resp.edges {
        match classify(e, tol) {
            EdgeKind::Line(a, b) => lines.push([a, b]),
            EdgeKind::Arc { center, normal, radius, angle } => {
                let same = rims.iter_mut().find(|r| {
                    norm(sub(r.center, center)) < tol
                        && (r.radius - radius).abs() < tol
                        && norm(cross(r.normal, normal)) < 1e-9
                });
                match same {
                    Some(r) => r.coverage += angle,
                    None => rims.push(Rim { center, normal, radius, coverage: angle }),
                }
            }
            EdgeKind::Other => other += 1,
        }
    }
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in &resp.mesh.positions {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    BodyFacts {
        solids: resp.solids,
        kernel_valid: resp.kernel_valid,
        kernel_volume: resp.kernel_volume,
        faces: resp.faces,
        mesh: mesh_report(&resp.mesh, tol),
        bbox_min: resp.kernel.as_ref().map_or(lo, |k| k.bbox_min),
        bbox_max: resp.kernel.as_ref().map_or(hi, |k| k.bbox_max),
        bbox_method: if resp.kernel.is_some() { "kernel" } else { "tessellation" },
        centroid: resp.kernel.as_ref().map(|k| k.centroid).or_else(|| mesh_centroid(&resp.mesh)),
        centroid_method: if resp.kernel.is_some() { "kernel" } else { "tessellation" },
        face_info: resp.face_provenance.clone(),
        surface: resp.mesh.clone(),
        face_triangles: resp.face_triangles.clone(),
        line_edges: lines.len(),
        circular_rims: rims.len(),
        unclassified_edges: other,
        lines,
        rims,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MeasuredHole {
    pub index: usize,
    pub center: [f64; 2],
    pub diameter: f64,
    pub depth: f64,
}

/// Attributes each pattern instance to the kernel's circular rims on its axis.
pub fn match_holes(
    facts: &BodyFacts,
    pattern: &str,
    set: &HoleSet,
    tol: f64,
) -> Res<Vec<MeasuredHole>> {
    let mut out = Vec::new();
    for (i, c) in set.centers.iter().enumerate() {
        let entity = format!("{pattern}[{i}]");
        let coaxial: Vec<&Rim> = facts
            .rims
            .iter()
            .filter(|r| {
                r.normal[2].abs() > 1.0 - 1e-9
                    && (r.center[0] - c[0]).hypot(r.center[1] - c[1]) < tol
            })
            .collect();
        // Other round edges may share the axis, such as an outline arc drawn
        // about the hole. The hole's own rims are the ones of its diameter;
        // when there are none of those, all are reported.
        let own = |r: &&Rim| (2.0 * r.radius - set.diameter).abs() <= tol;
        let on_axis: Vec<&Rim> = match coaxial.iter().any(&own) {
            true => coaxial.iter().copied().filter(own).collect(),
            false => coaxial,
        };
        let describe = || {
            json!(on_axis
                .iter()
                .map(|r| json!({ "center": r.center, "radius": r.radius, "coverage": r.coverage }))
                .collect::<Vec<_>>())
        };
        match on_axis.as_slice() {
            [] => {
                return Err(Failure::new(
                    FailureCode::MissingReference,
                    format!("{entity}: no circular edge on the hole axis"),
                )
                .with(json!({ "entity": entity, "producer": pattern, "expected_center": c })))
            }
            [a, b]
                if (a.radius - b.radius).abs() < tol
                    && (a.coverage - TAU).abs() < 1e-6
                    && (b.coverage - TAU).abs() < 1e-6 =>
            {
                let diameter = a.radius + b.radius;
                if (diameter - set.diameter).abs() > tol {
                    return Err(Failure::new(
                        FailureCode::InvalidGeometry,
                        format!(
                            "{entity}: kernel diameter {diameter} differs from requested {}",
                            set.diameter
                        ),
                    )
                    .with(json!({
                        "entity": entity, "measured": diameter, "requested": set.diameter,
                    })));
                }
                out.push(MeasuredHole {
                    index: i,
                    center: [(a.center[0] + b.center[0]) / 2.0, (a.center[1] + b.center[1]) / 2.0],
                    diameter,
                    depth: (a.center[2] - b.center[2]).abs(),
                });
            }
            _ => {
                return Err(Failure::new(
                    FailureCode::AmbiguousReference,
                    format!(
                    "{entity}: expected two full rims of one diameter on the hole axis, found {}",
                    on_axis.len()
                ),
                )
                .with(json!({ "entity": entity, "producer": pattern, "candidates": describe() })))
            }
        }
    }
    Ok(out)
}

fn point_segment(p: [f64; 2], s: &[[f64; 2]; 2]) -> f64 {
    let d = [s[1][0] - s[0][0], s[1][1] - s[0][1]];
    let l2 = d[0] * d[0] + d[1] * d[1];
    let t = if l2 == 0.0 {
        0.0
    } else {
        (((p[0] - s[0][0]) * d[0] + (p[1] - s[0][1]) * d[1]) / l2).clamp(0.0, 1.0)
    };
    (p[0] - s[0][0] - t * d[0]).hypot(p[1] - s[0][1] - t * d[1])
}

/// Whether `p` is inside the closed polyline `outline`.
fn inside(p: [f64; 2], outline: &[[f64; 2]]) -> bool {
    let mut c = false;
    for (i, a) in outline.iter().enumerate() {
        let (a, b) = (*a, outline[(i + 1) % outline.len()]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            c = !c;
        }
    }
    c
}

/// One edge of an outline, as found among the kernel's edges.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum BoundaryEdge {
    Line([[f64; 2]; 2]),
    Arc { center: [f64; 2], radius: f64, from: [f64; 2], to: [f64; 2], clockwise: bool },
}

impl BoundaryEdge {
    /// Distance from a point to the edge.
    fn distance(&self, p: [f64; 2]) -> f64 {
        match self {
            BoundaryEdge::Line(s) => point_segment(p, s),
            BoundaryEdge::Arc { center, radius, from, to, clockwise } => {
                let ends =
                    (p[0] - from[0]).hypot(p[1] - from[1]).min((p[0] - to[0]).hypot(p[1] - to[1]));
                let angle = |q: &[f64; 2]| (q[1] - center[1]).atan2(q[0] - center[0]);
                // Angles measured from the arc's start, in its own direction of travel.
                let along = |q: &[f64; 2]| {
                    let turn =
                        if *clockwise { angle(from) - angle(q) } else { angle(q) - angle(from) };
                    turn.rem_euclid(TAU)
                };
                let mut span = along(to);
                if span == 0.0 {
                    span = TAU;
                }
                if along(&p) <= span {
                    ((p[0] - center[0]).hypot(p[1] - center[1]) - radius).abs()
                } else {
                    ends
                }
            }
        }
    }
}

/// The kernel's circular edge that an outline arc became: on the sketch
/// plane, about the arc's centre, with its radius.
fn match_arc(facts: &BodyFacts, entity: &str, edge: &BoundaryEdge, tol: f64) -> Res<()> {
    let BoundaryEdge::Arc { center, radius, .. } = edge else { return Ok(()) };
    let found = facts.rims.iter().any(|r| {
        r.normal[2].abs() > 1.0 - 1e-9
            && r.center[2].abs() < tol
            && (r.center[0] - center[0]).hypot(r.center[1] - center[1]) < tol
            && (r.radius - radius).abs() < tol
    });
    if found {
        return Ok(());
    }
    Err(Failure::new(
        FailureCode::MissingReference,
        format!("{entity}: no kernel edge matches this profile arc"),
    )
    .with(json!({ "entity": entity, "arc": edge })))
}

/// Attributes each profile edge to a kernel edge on the sketch plane: a
/// straight one to exactly one line, an arc to a circular edge.
pub fn match_boundary(
    facts: &BodyFacts,
    name: &str,
    profile: &[[f64; 2]],
    arcs: &[ProfileArc],
    tol: f64,
) -> Res<Vec<BoundaryEdge>> {
    let mut out = Vec::new();
    for i in 0..profile.len() {
        let (p, q) = (profile[i], profile[(i + 1) % profile.len()]);
        let entity = format!("{name}.edge[{i}]");
        if let Some(arc) = arcs.iter().find(|a| a.edge == i) {
            let radius = (p[0] - arc.center[0]).hypot(p[1] - arc.center[1]);
            let edge = BoundaryEdge::Arc {
                center: arc.center,
                radius,
                from: p,
                to: q,
                clockwise: arc.clockwise,
            };
            match_arc(facts, &entity, &edge, tol)?;
            out.push(edge);
            continue;
        }
        let near = |a: V3, b: [f64; 2]| a[2].abs() < tol && (a[0] - b[0]).hypot(a[1] - b[1]) < tol;
        let hits: Vec<&[V3; 2]> = facts
            .lines
            .iter()
            .filter(|l| (near(l[0], p) && near(l[1], q)) || (near(l[0], q) && near(l[1], p)))
            .collect();
        match hits.as_slice() {
            [l] => out.push(BoundaryEdge::Line([[l[0][0], l[0][1]], [l[1][0], l[1][1]]])),
            [] => {
                return Err(Failure::new(
                    FailureCode::MissingReference,
                    format!("{entity}: no kernel edge matches this profile segment"),
                )
                .with(json!({ "entity": entity, "producer": name, "segment": [p, q] })))
            }
            many => {
                return Err(Failure::new(
                    FailureCode::AmbiguousReference,
                    format!("{entity}: {} kernel edges match this profile segment", many.len()),
                )
                .with(json!({ "entity": entity, "producer": name, "candidates": many })))
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct Clearance {
    /// Smallest rim-to-edge distance. Negative when a hole breaks the boundary.
    pub min: f64,
    pub hole: usize,
    pub edge: usize,
    /// For each boundary edge, the smallest rim-to-edge distance over all holes.
    pub per_edge: Vec<f64>,
}

/// `outline` is the boundary as a closed polyline, used only to tell inside from out.
pub fn clearance(holes: &[MeasuredHole], segs: &[BoundaryEdge], outline: &[[f64; 2]]) -> Clearance {
    let mut best = Clearance {
        min: f64::INFINITY,
        hole: 0,
        edge: 0,
        per_edge: vec![f64::INFINITY; segs.len()],
    };
    for h in holes {
        let within = inside(h.center, outline);
        for (j, s) in segs.iter().enumerate() {
            let d = s.distance(h.center);
            let c = if within { d - h.diameter / 2.0 } else { -d - h.diameter / 2.0 };
            best.per_edge[j] = best.per_edge[j].min(c);
            if c < best.min {
                best.min = c;
                best.hole = h.index;
                best.edge = j;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn circle(c: V3, r: f64, from: f64, to: f64) -> EdgeSample {
        EdgeSample {
            points: (0..=24)
                .map(|i| {
                    let t = from + (to - from) * i as f64 / 24.0;
                    [c[0] + r * t.cos(), c[1] + r * t.sin(), c[2]]
                })
                .collect(),
        }
    }

    #[test]
    fn classifies_lines_arcs_and_merges_rims() {
        let edges = vec![
            EdgeSample { points: vec![[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [10.0, 0.0, 0.0]] },
            circle([1.0, 2.0, 0.0], 3.0, 0.0, 2.0),
            circle([1.0, 2.0, 0.0], 3.0, 2.0, TAU),
            circle([1.0, 2.0, 8.0], 3.0, 0.0, TAU),
        ];
        let resp = GeomResponse {
            backend: crate::geom_api::BackendInfo {
                name: "t".into(),
                version: "0".into(),
                supported_ops: vec![],
                supported_features: vec![],
                capabilities: vec![],
            },
            solids: 1,
            kernel_valid: true,
            faces: 0,
            face_provenance: None,
            face_triangles: None,
            kernel_volume: None,
            kernel: None,
            edges,
            mesh: Mesh::default(),
            step: None,
            diagnostics: vec![],
            resources: None,
            views: Vec::new(),
        };
        let f = body_facts(&resp, 1e-6);
        assert_eq!((f.lines.len(), f.rims.len(), f.unclassified_edges), (1, 2, 0));
        assert!(f
            .rims
            .iter()
            .all(|r| (r.coverage - TAU).abs() < 1e-9 && (r.radius - 3.0).abs() < 1e-9));
        let set = HoleSet { centers: vec![[1.0, 2.0]], diameter: 6.0 };
        let holes = match_holes(&f, "p", &set, 1e-6).unwrap();
        assert!((holes[0].diameter - 6.0).abs() < 1e-9 && (holes[0].depth - 8.0).abs() < 1e-12);
        let missing = HoleSet { centers: vec![[9.0, 9.0]], diameter: 6.0 };
        assert_eq!(
            match_holes(&f, "p", &missing, 1e-6).unwrap_err().code,
            FailureCode::MissingReference
        );
    }

    #[test]
    fn clearance_is_measured_from_the_rim() {
        let segs = [
            [[-60.0, -30.0], [60.0, -30.0]],
            [[60.0, -30.0], [60.0, 30.0]],
            [[60.0, 30.0], [-60.0, 30.0]],
            [[-60.0, 30.0], [-60.0, -30.0]],
        ];
        let outline = segs.map(|s| s[0]);
        let segs = segs.map(BoundaryEdge::Line);
        let holes = [MeasuredHole { index: 0, center: [40.0, 20.0], diameter: 6.0, depth: 8.0 }];
        let c = clearance(&holes, &segs, &outline);
        assert!((c.min - 7.0).abs() < 1e-12 && c.edge == 2);
        assert!((c.per_edge[1] - 17.0).abs() < 1e-12);
        let out = [MeasuredHole { index: 0, center: [70.0, 0.0], diameter: 6.0, depth: 8.0 }];
        assert!(clearance(&out, &segs, &outline).min < 0.0);
    }

    #[test]
    fn distance_to_an_arc_is_to_the_arc_not_its_circle() {
        // A quarter circle of radius 10 about the origin, from +X round to +Y.
        let arc = |clockwise| BoundaryEdge::Arc {
            center: [0.0, 0.0],
            radius: 10.0,
            from: [10.0, 0.0],
            to: [0.0, 10.0],
            clockwise,
        };
        let near = |a: f64, b: f64| (a - b).abs() < 1e-12;
        // Within the quarter: radial distance. Outside it: to the nearer end.
        assert!(near(arc(false).distance([3.0, 3.0]), 10.0 - 18f64.sqrt()));
        assert!(near(arc(false).distance([-4.0, 10.0]), 4.0));
        // The same ends taken clockwise are the other three quarters.
        assert!(near(arc(true).distance([-3.0, -3.0]), 10.0 - 18f64.sqrt()));
        assert!(near(arc(true).distance([3.0, 3.0]), (49f64 + 9.0).sqrt()));
    }

    #[test]
    fn welding_is_by_distance_not_by_grid_cell() {
        // Two points 2e-7 apart on either side of a grid line at 0.5e-6.
        let weld = 1e-6;
        let (a, b) = ([0.4999e-6, 0.0, 0.0], [0.5001e-6, 0.0, 0.0]);
        assert_ne!(
            cell(a[0], weld * 0.5),
            cell(b[0], weld * 0.5),
            "the pair straddles a cell boundary"
        );
        let far = [3.0e-6, 0.0, 0.0];
        let (remap, groups) = weld_vertices(&[a, b, far, a], weld * 0.5);
        assert_eq!((remap, groups), (vec![0, 0, 1, 0], 2));
        // Negative coordinates and a neighbour across every axis.
        let (remap, groups) = weld_vertices(&[[-1e-9, -1e-9, -1e-9], [1e-9, 1e-9, 1e-9]], weld);
        assert_eq!((remap, groups), (vec![0, 0], 1));
    }

    #[test]
    fn mesh_report_detects_open_meshes() {
        let p = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let closed = Mesh {
            positions: p.clone(),
            triangles: vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]],
        };
        let r = mesh_report(&closed, 1e-6);
        assert!(r.watertight && (r.volume - 1.0 / 6.0).abs() < 1e-12);
        let open = Mesh { positions: p, triangles: vec![[0, 2, 1], [0, 1, 3], [1, 2, 3]] };
        assert!(!mesh_report(&open, 1e-6).watertight);
    }
}
