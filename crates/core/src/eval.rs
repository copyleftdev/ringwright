//! Rebuild: parameters, sketches and features evaluated in dependency order.

use crate::digest::digest_of;
use crate::doc::Layout;
use crate::doc::{
    Constraint, Document, Feature, FeatureDef, PlaneDef, Reference, Scalar, Select, Sketch,
};
use crate::expr;
use crate::geom_api::{BlendKind, FaceName, Section};
use crate::geom_api::{BuildPlan, Frame3, GeomOp, ProfileArc, SweepAxis, SweepKind, SweepMode};
use crate::limits;
use crate::schema::{Failure, FailureCode, Res};
use crate::sketch;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Entities this close to the nearest one count as equally near.
pub const NEAREST_TIE: f64 = 1e-9;

/// What a feature produces under one output role.
#[derive(Debug, Clone, PartialEq)]
pub enum OutputVal {
    Profile(Vec<[f64; 2]>),
    Points(Vec<[f64; 2]>),
    Bodies(usize),
}

impl OutputVal {
    pub fn count(&self) -> usize {
        match self {
            OutputVal::Profile(_) => 1,
            OutputVal::Points(p) => p.len(),
            OutputVal::Bodies(n) => *n,
        }
    }
    fn describe(&self) -> Value {
        match self {
            OutputVal::Profile(p) => json!([{ "profile_points": p.len() }]),
            OutputVal::Points(p) => json!(p),
            OutputVal::Bodies(n) => {
                json!((0..*n).map(|i| format!("body[{i}]")).collect::<Vec<_>>())
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SketchReport {
    pub feature: String,
    pub degrees_of_freedom: usize,
    pub max_residual: f64,
    pub iterations: usize,
    /// How the solver split the sketch: parts solved in turn, and the size
    /// of the largest.
    pub decomposition: sketch::Decomposition,
    /// How the solution was held to the handedness of the drawing.
    pub handedness: crate::chirality::Handedness,
}

#[derive(Debug, Clone)]
pub struct HoleSet {
    pub centers: Vec<[f64; 2]>,
    pub diameter: f64,
}

/// The solid a prism feature made, kept so that sketches can be placed on its faces.
#[derive(Debug, Clone, PartialEq)]
pub struct Swept {
    pub frame: Frame3,
    pub points: Vec<[f64; 2]>,
    pub arcs: Vec<ProfileArc>,
    /// The heights above the frame that the solid spans.
    pub from: f64,
    pub to: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Evaluation {
    pub params: BTreeMap<String, f64>,
    pub sketches: Vec<SketchReport>,
    pub solved_points: BTreeMap<String, BTreeMap<String, [f64; 2]>>,
    pub outputs: BTreeMap<String, BTreeMap<String, OutputVal>>,
    pub holes: BTreeMap<String, HoleSet>,
    /// Sketch id -> profile role -> the edges of that profile that are arcs.
    pub arcs: BTreeMap<String, BTreeMap<String, Vec<ProfileArc>>>,
    /// Sketch id -> the plane it is drawn on, for sketches placed on a face.
    pub frames: BTreeMap<String, Frame3>,
    /// The feature that last changed the body.
    pub latest_body: Option<String>,
    /// Pocket id -> the plane of its floor.
    pub floors: BTreeMap<String, Frame3>,
    /// Extrude or boss id -> the solid it made.
    pub solids: BTreeMap<String, Swept>,
    /// Feature id -> parameters and features it reads.
    pub dependencies: BTreeMap<String, Vec<String>>,
    /// Feature id -> hash of everything the feature's result depends on.
    pub feature_hashes: BTreeMap<String, String>,
    pub plan: BuildPlan,
}

/// Orders nodes so that each comes after everything it depends on (Kahn's
/// algorithm, smallest index first). `Err` is a dependency cycle, closed: its
/// first and last entries are the same node.
fn topological_order(deps: &[Vec<usize>]) -> Result<Vec<usize>, Vec<usize>> {
    let n = deps.len();
    let mut waiting_on: Vec<usize> = deps.iter().map(Vec::len).collect();
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, ds) in deps.iter().enumerate() {
        for d in ds {
            assert!(*d < n, "dependency index out of range");
            dependents[*d].push(i);
        }
    }
    let mut ready: BTreeSet<usize> = (0..n).filter(|i| waiting_on[*i] == 0).collect();
    let mut order = Vec::with_capacity(n);
    while let Some(i) = ready.pop_first() {
        order.push(i);
        for d in &dependents[i] {
            waiting_on[*d] -= 1;
            if waiting_on[*d] == 0 {
                ready.insert(*d);
            }
        }
    }
    if order.len() == n {
        return Ok(order);
    }

    // Every node left over depends on another node left over. Following those
    // edges must revisit a node within n steps.
    let stuck = |i: usize| waiting_on[i] > 0;
    let mut path: Vec<usize> = (0..n).find(|i| stuck(*i)).into_iter().collect();
    for _ in 0..n {
        let Some(next) = path.last().and_then(|cur| deps[*cur].iter().copied().find(|d| stuck(*d)))
        else {
            break;
        };
        if let Some(at) = path.iter().position(|p| *p == next) {
            path.drain(..at);
            path.push(next);
            return Err(path);
        }
        path.push(next);
    }
    unreachable!("a node the ordering left over always depends on another left-over node")
}

fn cycle_failure(what: &str, cycle: &[usize], name: &dyn Fn(usize) -> String) -> Failure {
    let names: Vec<String> = cycle.iter().map(|i| name(*i)).collect();
    Failure::new(FailureCode::DependencyCycle, format!("{what} cycle: {}", names.join(" -> ")))
        .with(json!({ "cycle": names }))
}

pub fn resolve_parameters(doc: &Document) -> Res<BTreeMap<String, f64>> {
    limits::check("parameters", doc.parameters.len(), limits::PARAMETERS_MAX)?;
    let bad_expr = |name: &str, e: &str, m: &str| {
        Failure::new(FailureCode::InvalidValue, format!("parameter {name:?}: {m}"))
            .with(json!({ "parameter": name, "expr": e }))
    };
    // BTreeMap keys are sorted, so a parameter's index is its rank.
    let names: Vec<&String> = doc.parameters.keys().collect();
    let mut deps: Vec<Vec<usize>> = Vec::with_capacity(names.len());
    for (name, p) in &doc.parameters {
        let mut d = Vec::new();
        match (&p.value, &p.expr) {
            (Some(_), None) => {}
            (None, Some(e)) => {
                for dep in expr::dependencies(e).map_err(|m| bad_expr(name, e, &m))? {
                    d.push(names.binary_search(&&dep).map_err(|_| {
                        Failure::new(
                            FailureCode::UnknownParameter,
                            format!("unknown parameter {dep:?}"),
                        )
                        .with(json!({ "parameter": dep, "used_by": name }))
                    })?);
                }
            }
            _ => {
                return Err(Failure::new(
                    FailureCode::MalformedRequest,
                    format!("parameter {name:?} must have exactly one of value and expr"),
                ))
            }
        }
        d.sort_unstable();
        d.dedup();
        deps.push(d);
    }
    let order = topological_order(&deps)
        .map_err(|cycle| cycle_failure("parameter", &cycle, &|i| names[i].clone()))?;

    let mut done: BTreeMap<String, f64> = BTreeMap::new();
    for i in order {
        let name = names[i];
        let p = &doc.parameters[name];
        let v = match (&p.value, &p.expr) {
            (Some(v), _) => *v,
            (None, Some(e)) => {
                expr::evaluate(e, &|n| done.get(n).copied()).map_err(|m| bad_expr(name, e, &m))?
            }
            (None, None) => {
                return Err(Failure::internal(format!("parameter {name:?} lost its definition")))
            }
        };
        done.insert(name.clone(), v);
    }
    assert_eq!(done.len(), doc.parameters.len());
    Ok(done)
}

fn refs_of(def: &FeatureDef) -> Vec<&Reference> {
    match def {
        FeatureDef::Sketch(s) => s.on.iter().collect(),
        FeatureDef::Extrude { profile, .. } => vec![profile],
        FeatureDef::HolePattern { target, centers, .. } => vec![target, centers],
        FeatureDef::BoxCut { target, .. } => vec![target],
        FeatureDef::Cut { target, profile, .. } => vec![target, profile],
        FeatureDef::Fillet { target, corners, .. } => vec![target, corners],
        FeatureDef::Boss { target, profile, .. } | FeatureDef::Pocket { target, profile, .. } => {
            vec![target, profile]
        }
        FeatureDef::Revolve { profile, target, .. } => {
            std::iter::once(profile).chain(target.iter()).collect()
        }
        FeatureDef::Loft { profiles, target, .. } => profiles.iter().chain(target.iter()).collect(),
        FeatureDef::SweepPath { profile, path, target, .. } => {
            [profile, path].into_iter().chain(target.iter()).collect()
        }
        FeatureDef::EdgeFillet { target, .. }
        | FeatureDef::Chamfer { target, .. }
        | FeatureDef::Shell { target, .. } => vec![target],
        FeatureDef::Pattern { target, of, .. } => vec![target, of],
    }
}

fn scalars_of(def: &FeatureDef) -> Vec<&Scalar> {
    match def {
        FeatureDef::Sketch(s) => {
            let placed = s
                .plane
                .iter()
                .flat_map(|p| p.origin.iter().chain(&p.x).chain(&p.y))
                .chain(s.offset.iter());
            s.constraints.iter().filter_map(dimension_of).chain(placed).collect()
        }
        FeatureDef::Extrude { depth, .. } => vec![depth],
        FeatureDef::HolePattern { diameter, depth, .. } => {
            std::iter::once(diameter).chain(depth.iter()).collect()
        }
        FeatureDef::BoxCut { min, max, .. } => min.iter().chain(max.iter()).collect(),
        FeatureDef::Cut { z_min, z_max, .. } => vec![z_min, z_max],
        FeatureDef::Fillet { radius, .. } => vec![radius],
        FeatureDef::Boss { height, .. } => vec![height],
        FeatureDef::Pocket { depth, .. } => vec![depth],
        FeatureDef::Revolve { angle, .. } => angle.iter().collect(),
        FeatureDef::Loft { .. } | FeatureDef::SweepPath { .. } => vec![],
        FeatureDef::EdgeFillet { radius, .. } => vec![radius],
        FeatureDef::Chamfer { distance, .. } => vec![distance],
        FeatureDef::Shell { thickness, .. } => vec![thickness],
        FeatureDef::Pattern { layout: Layout::Linear { dx, dy, count }, .. } => {
            vec![dx, dy, count]
        }
        FeatureDef::Pattern { layout: Layout::Circular { center, angle, count }, .. } => {
            center.iter().chain(angle.iter()).chain(std::iter::once(count)).collect()
        }
    }
}

/// The driving dimension of a constraint, if it has one.
pub(crate) fn dimension_of(c: &Constraint) -> Option<&Scalar> {
    match c {
        Constraint::DistanceX { value, .. }
        | Constraint::DistanceY { value, .. }
        | Constraint::Distance { value, .. }
        | Constraint::Radius { value, .. }
        | Constraint::PointLineDistance { value, .. }
        | Constraint::ArcLength { value, .. }
        | Constraint::Angle { value, .. } => Some(value),
        _ => None,
    }
}

/// Feature indices in dependency order.
fn feature_order(doc: &Document) -> Res<Vec<usize>> {
    let mut deps: Vec<Vec<usize>> = Vec::with_capacity(doc.features.len());
    for f in &doc.features {
        let mut d = Vec::new();
        for r in refs_of(&f.def) {
            d.push(doc.features.iter().position(|g| g.id == r.feature).ok_or_else(|| {
                Failure::new(
                    FailureCode::MissingReference,
                    format!("{} refers to missing feature {:?}", f.id, r.feature),
                )
                .with(json!({ "consumer": f.id, "producer": r.feature, "role": r.role }))
            })?);
        }
        d.sort_unstable();
        d.dedup();
        deps.push(d);
    }
    topological_order(&deps)
        .map_err(|cycle| cycle_failure("feature", &cycle, &|i| doc.features[i].id.clone()))
}

fn round(v: f64) -> f64 {
    let r = (v * 1e9).round() / 1e9;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn round_pts(p: &[[f64; 2]]) -> Vec<[f64; 2]> {
    p.iter().map(|q| [round(q[0]), round(q[1])]).collect()
}

impl Evaluation {
    /// Resolves a reference, enforcing its expected cardinality.
    pub fn resolve(&self, r: &Reference, consumer: &str) -> Res<OutputVal> {
        let ctx = json!({
            "consumer": consumer, "producer": r.feature, "role": r.role, "expected": r.expect,
        });
        let missing =
            |why: String| Failure::new(FailureCode::MissingReference, why).with(ctx.clone());
        let produced = self
            .outputs
            .get(&r.feature)
            .ok_or_else(|| {
                missing(format!("{consumer}: feature {:?} produced nothing", r.feature))
            })?
            .get(&r.role)
            .ok_or_else(|| {
                missing(format!(
                    "{consumer}: feature {:?} has no output role {:?}",
                    r.feature, r.role
                ))
            })?;
        let selected = match (&r.select, produced) {
            (Select::All, v) => v.clone(),
            (Select::Index(i), OutputVal::Points(p)) => {
                OutputVal::Points(p.get(*i).map(|q| vec![*q]).unwrap_or_default())
            }
            (Select::Index(i), OutputVal::Bodies(n)) => OutputVal::Bodies(usize::from(i < n)),
            (Select::Index(i), v) => {
                if *i == 0 {
                    v.clone()
                } else {
                    OutputVal::Points(vec![])
                }
            }
            (Select::Nearest(at), OutputVal::Points(p)) => {
                let distance = |q: &[f64; 2]| (q[0] - at[0]).hypot(q[1] - at[1]);
                let least = p.iter().map(distance).fold(f64::INFINITY, f64::min);
                OutputVal::Points(
                    p.iter().filter(|q| distance(q) <= least + NEAREST_TIE).copied().collect(),
                )
            }
            (Select::Nearest(_), v) => v.clone(),
        };
        let found = selected.count();
        if r.expect.admits(found) {
            return Ok(selected);
        }
        let mut details = ctx.clone();
        details["found"] = json!(found);
        details["candidates"] = selected.describe();
        let code = if found > r.expect.least() {
            FailureCode::AmbiguousReference
        } else {
            FailureCode::MissingReference
        };
        Err(Failure::new(
            code,
            format!(
                "{consumer}: {}/{} matches {found} entities, expected {}",
                r.feature,
                r.role,
                r.expect.least()
            ),
        )
        .with(details))
    }

    /// The arcs of the profile a reference names; none for a polygon.
    pub fn arcs_of(&self, profile: &Reference) -> Vec<ProfileArc> {
        self.arcs
            .get(&profile.feature)
            .and_then(|roles| roles.get(&profile.role))
            .cloned()
            .unwrap_or_default()
    }

    /// Resolves a name used by a command: a named reference or a feature id.
    pub fn named(&self, doc: &Document, name: &str, consumer: &str) -> Res<(Reference, OutputVal)> {
        let r = doc.names.get(name).ok_or_else(|| {
            let known: Vec<&String> = doc.names.keys().collect();
            let message = format!("{consumer}: {name:?} is not a named reference");
            Failure::new(FailureCode::UnknownReference, message)
                .with(json!({ "consumer": consumer, "name": name, "known": known }))
        })?;
        Ok((r.clone(), self.resolve(r, consumer)?))
    }
}

fn scalar(params: &BTreeMap<String, f64>, owner: &str, s: &Scalar) -> Res<f64> {
    match s {
        Scalar::Num(n) => Ok(*n),
        Scalar::Expr(e) => expr::evaluate(e, &|n| params.get(n).copied()).map_err(|m| {
            Failure::new(FailureCode::InvalidValue, format!("{owner}: {m}"))
                .with(json!({ "feature": owner, "expr": e }))
        }),
    }
}

fn positive(owner: &str, what: &str, v: f64) -> Res<f64> {
    if v.is_finite() && v > 0.0 {
        return Ok(v);
    }
    Err(Failure::new(
        FailureCode::InvalidValue,
        format!("{owner}: {what} must be positive, got {v}"),
    )
    .with(json!({ "feature": owner, "input": what, "value": v })))
}

type Roles = BTreeMap<String, OutputVal>;

/// A plane from its definition: x as given, y squared to it, both made unit.
fn explicit_plane(id: &str, def: &PlaneDef, ev: &Evaluation) -> Res<Frame3> {
    let refuse = || {
        Failure::new(
            FailureCode::InvalidValue,
            format!("{id}: a plane needs two directions x and y that are not parallel"),
        )
        .with(json!({ "feature": id, "x": def.x, "y": def.y }))
    };
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let unit = |v: [f64; 3]| {
        let length = dot(v, v).sqrt();
        (length.is_finite() && length > 1e-9).then(|| v.map(|c| c / length))
    };
    let (mut origin, mut given_x, mut given_y) = ([0.0; 3], [0.0; 3], [0.0; 3]);
    for k in 0..3 {
        origin[k] = scalar(&ev.params, id, &def.origin[k])?;
        given_x[k] = scalar(&ev.params, id, &def.x[k])?;
        given_y[k] = scalar(&ev.params, id, &def.y[k])?;
    }
    let x = unit(given_x).ok_or_else(refuse)?;
    let along = dot(given_y, x);
    let y = unit([0, 1, 2].map(|k| given_y[k] - along * x[k])).ok_or_else(refuse)?;
    Ok(Frame3 { origin, x, y })
}

/// Where a sketch is drawn: on a face, on a plane given outright, or on the
/// XY plane; then moved along its normal by the sketch's offset.
fn sketch_plane(id: &str, sk: &Sketch, ev: &Evaluation) -> Res<Frame3> {
    let mut frame = match (&sk.on, &sk.plane) {
        (Some(_), Some(_)) => {
            return Err(Failure::new(
                FailureCode::InvalidValue,
                format!("{id}: a sketch is placed by `on` or by `plane`, not both"),
            )
            .with(json!({ "feature": id })))
        }
        (Some(face), None) => crate::planes::on_face(ev, face, id)?,
        (None, Some(def)) => explicit_plane(id, def, ev)?,
        (None, None) => Frame3::default(),
    };
    if let Some(offset) = &sk.offset {
        frame.origin = frame.at(0.0, 0.0, scalar(&ev.params, id, offset)?);
    }
    Ok(frame)
}

fn eval_sketch(doc: &Document, id: &str, sk: &Sketch, ev: &mut Evaluation) -> Res<(Roles, Value)> {
    let mut values = Vec::with_capacity(sk.constraints.len());
    for c in &sk.constraints {
        values.push(match dimension_of(c) {
            Some(value) => scalar(&ev.params, id, value)?,
            None => 0.0,
        });
    }
    let sol = sketch::solve(id, sk, &values, doc.tolerance.linear)?;
    let frame = sketch_plane(id, sk, ev)?;
    let plane = match frame.is_xy() {
        true => Value::Null,
        false => {
            ev.frames.insert(id.to_string(), frame);
            let rounded = |v: [f64; 3]| v.map(round);
            json!([rounded(frame.origin), rounded(frame.x), rounded(frame.y)])
        }
    };
    // `solve` has checked that every name below is a point of the sketch.
    let points = |names: &[String]| -> Vec<[f64; 2]> {
        names.iter().filter_map(|n| sol.points.get(n).copied()).collect()
    };
    let mut roles = Roles::new();
    let mut geo = BTreeMap::new();
    let mut arc_geometry: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (role, names) in &sk.profiles {
        let pts = points(names);
        limits::check("profile points", pts.len(), limits::PROFILE_POINTS_MAX)?;
        geo.insert(role.clone(), round_pts(&pts));
        roles.insert(role.clone(), OutputVal::Profile(pts));
        // Where the profile goes from an arc's start straight to its end,
        // that edge is the arc.
        let next = |i: usize| names.get((i + 1) % names.len());
        let arcs: Vec<ProfileArc> = names
            .iter()
            .enumerate()
            .filter_map(|(edge, from)| {
                let arc = sk.arcs.iter().find(|a| &a.from == from && Some(&a.to) == next(edge))?;
                let center = *sol.points.get(&arc.center)?;
                Some(ProfileArc { edge, center, clockwise: arc.clockwise })
            })
            .collect();
        if !arcs.is_empty() {
            let rounded: Vec<Value> = arcs
                .iter()
                .map(|a| json!([a.edge, round(a.center[0]), round(a.center[1]), a.clockwise]))
                .collect();
            arc_geometry.insert(role.clone(), rounded);
            ev.arcs.entry(id.to_string()).or_default().insert(role.clone(), arcs);
        }
    }
    for (role, names) in &sk.point_sets {
        let pts = points(names);
        geo.insert(role.clone(), round_pts(&pts));
        roles.insert(role.clone(), OutputVal::Points(pts));
    }
    ev.sketches.push(SketchReport {
        feature: id.to_string(),
        degrees_of_freedom: sol.degrees_of_freedom,
        max_residual: sol.max_residual,
        iterations: sol.iterations,
        decomposition: sol.decomposition,
        handedness: sol.handedness.clone(),
    });
    ev.solved_points.insert(id.to_string(), sol.points);
    let geometry = json!({
        "outputs": geo, "arcs": arc_geometry, "constraints": sk.constraints.len(), "plane": plane,
    });
    Ok((roles, geometry))
}

fn eval_extrude(
    id: &str,
    profile: &Reference,
    depth: &Scalar,
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    let (pts, arcs, frame) = sketched(ev, id, profile)?;
    let depth = positive(id, "depth", scalar(&ev.params, id, depth)?)?;
    let solid = Swept { frame, points: pts.clone(), arcs: arcs.clone(), from: 0.0, to: depth };
    ev.solids.insert(id.to_string(), solid);
    let feature = id.to_string();
    ev.plan.ops.push(match frame.is_xy() {
        true => GeomOp::Extrude { feature, profile: pts.clone(), depth, arcs },
        // On any other plane the extrusion rises along the sketch's normal.
        false => GeomOp::Sweep {
            feature,
            target: None,
            mode: SweepMode::New,
            sweep: SweepKind::Prism { from: 0.0, to: depth },
            profile: pts.clone(),
            arcs,
            frame,
        },
    });
    // Corner i is the vertical edge standing on profile point i.
    let roles = [
        ("body".to_string(), OutputVal::Bodies(1)),
        ("corner".to_string(), OutputVal::Points(pts)),
    ];
    Ok((roles.into(), json!({ "depth": round(depth) })))
}

/// Features that work along the document's Z need a body that an extrude on
/// the XY plane started.
fn along_z(id: &str, what: &str, instead: &str, ev: &Evaluation) -> Res<()> {
    if matches!(ev.plan.ops.first(), Some(GeomOp::Extrude { .. })) {
        return Ok(());
    }
    Err(Failure::new(
        FailureCode::UnsupportedOperation,
        format!(
            "{id}: {what} works along Z on a body started by an extrude on the XY plane; \
             on this body use {instead}"
        ),
    )
    .with(json!({ "feature": id })))
}

/// How far a cut must reach to pass through everything built from sketched
/// prisms so far: the diagonal of the box that holds them. Zero when none.
fn reach_through(ev: &Evaluation) -> f64 {
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for solid in ev.solids.values() {
        for p in &solid.points {
            for w in [solid.from, solid.to] {
                for (k, v) in solid.frame.at(p[0], p[1], w).into_iter().enumerate() {
                    lo[k] = lo[k].min(v);
                    hi[k] = hi[k].max(v);
                }
            }
        }
    }
    let diagonal = (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>().sqrt();
    if diagonal.is_finite() {
        diagonal
    } else {
        0.0
    }
}

/// Round holes cut square to a sketch plane, one circular pocket per centre:
/// `depth` deep, or right through when it is absent.
fn eval_face_holes(
    id: &str,
    target: &Reference,
    holes: (Vec<[f64; 2]>, f64, Option<&Scalar>),
    frame: Frame3,
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    let (centers, diameter, depth) = holes;
    let depth = match depth {
        Some(depth) => positive(id, "depth", scalar(&ev.params, id, depth)?)?,
        None => reach_through(ev),
    };
    if depth <= 0.0 {
        return Err(Failure::new(
            FailureCode::InvalidValue,
            format!("{id}: give these holes a depth; how far through this body is cannot be told"),
        )
        .with(json!({ "feature": id })));
    }
    let radius = diameter / 2.0;
    for c in &centers {
        let around = |edge| ProfileArc { edge, center: *c, clockwise: false };
        ev.plan.ops.push(GeomOp::Sweep {
            feature: id.to_string(),
            target: Some(target.feature.clone()),
            mode: SweepMode::Cut,
            sweep: SweepKind::Prism { from: -depth, to: 0.0 },
            // A circle: two points joined by two arcs about the centre.
            profile: vec![[c[0] - radius, c[1]], [c[0] + radius, c[1]]],
            arcs: vec![around(0), around(1)],
            frame,
        });
    }
    let geometry = json!({
        "diameter": round(diameter), "depth": round(depth), "centers": round_pts(&centers),
    });
    let roles = [
        ("body".to_string(), OutputVal::Bodies(1)),
        ("holes".to_string(), OutputVal::Points(centers)),
    ];
    Ok((roles.into(), geometry))
}

fn eval_holes(
    id: &str,
    target: &Reference,
    centers: &Reference,
    size: (&Scalar, Option<&Scalar>),
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    ev.resolve(target, id)?;
    let OutputVal::Points(pts) = ev.resolve(centers, id)? else {
        return Err(Failure::new(
            FailureCode::UnsupportedOperation,
            format!("{id}: hole pattern needs points"),
        ));
    };
    limits::check("holes in one pattern", pts.len(), limits::HOLES_MAX)?;
    let (diameter, depth) = size;
    let diameter = positive(id, "diameter", scalar(&ev.params, id, diameter)?)?;
    // On a face, or to a depth, each hole is a round pocket square to the sketch.
    let frame = ev.frames.get(&centers.feature).copied().unwrap_or_default();
    let upright = matches!(ev.plan.ops.first(), Some(GeomOp::Extrude { .. }));
    if depth.is_some() || !frame.is_xy() || !upright {
        return eval_face_holes(id, target, (pts, diameter, depth), frame, ev);
    }
    ev.plan.ops.push(GeomOp::ThroughHoles {
        feature: id.to_string(),
        target: target.feature.clone(),
        centers: pts.clone(),
        diameter,
    });
    ev.holes.insert(id.to_string(), HoleSet { centers: pts.clone(), diameter });
    let geometry = json!({ "diameter": round(diameter), "centers": round_pts(&pts) });
    let roles =
        [("body".to_string(), OutputVal::Bodies(1)), ("holes".to_string(), OutputVal::Points(pts))];
    Ok((roles.into(), geometry))
}

fn eval_box_cut(
    doc: &Document,
    id: &str,
    target: &Reference,
    corners: (&[Scalar; 3], &[Scalar; 3]),
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    ev.resolve(target, id)?;
    along_z(id, "a box cut", "a pocket", ev)?;
    let mut b = [0.0; 6];
    for (k, (lo, hi)) in corners.0.iter().zip(corners.1).enumerate() {
        let (lo, hi) = (scalar(&ev.params, id, lo)?, scalar(&ev.params, id, hi)?);
        if !lo.is_finite() || !hi.is_finite() || hi - lo <= doc.tolerance.linear {
            return Err(Failure::new(
                FailureCode::InvalidValue,
                format!("{id}: the box has no extent along axis {k}"),
            )
            .with(json!({ "feature": id, "axis": k, "min": lo, "max": hi })));
        }
        b[k] = lo;
        b[k + 3] = hi;
    }
    ev.plan.ops.push(GeomOp::BoxCut {
        feature: id.to_string(),
        target: target.feature.clone(),
        boxes: vec![b],
    });
    Ok(([("body".to_string(), OutputVal::Bodies(1))].into(), json!({ "box": b.map(round) })))
}

fn eval_cut(
    id: &str,
    refs: (&Reference, &Reference),
    z: (&Scalar, &Scalar),
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    let (target, profile) = refs;
    ev.resolve(target, id)?;
    along_z(id, "a cut between two heights", "a pocket", ev)?;
    let (pts, arcs, frame) = sketched(ev, id, profile)?;
    on_the_xy_plane(id, &frame, "a cut between two heights")?;
    let (z0, z1) = (scalar(&ev.params, id, z.0)?, scalar(&ev.params, id, z.1)?);
    if !z0.is_finite() || !z1.is_finite() || z1 <= z0 {
        return Err(Failure::new(
            FailureCode::InvalidValue,
            format!("{id}: z_max must be above z_min"),
        )
        .with(json!({ "feature": id, "z_min": z0, "z_max": z1 })));
    }
    let geometry = json!({ "z": [round(z0), round(z1)] });
    ev.plan.ops.push(GeomOp::ProfileCut {
        feature: id.to_string(),
        target: target.feature.clone(),
        profile: pts,
        z0,
        z1,
        arcs,
    });
    Ok(([("body".to_string(), OutputVal::Bodies(1))].into(), geometry))
}

/// The profile a reference names, its arcs, and the plane it was sketched on.
fn sketched(
    ev: &Evaluation,
    id: &str,
    profile: &Reference,
) -> Res<(Vec<[f64; 2]>, Vec<ProfileArc>, Frame3)> {
    let OutputVal::Profile(points) = ev.resolve(profile, id)? else {
        return Err(Failure::new(
            FailureCode::UnsupportedOperation,
            format!("{id}: this feature needs a profile"),
        ));
    };
    let frame = ev.frames.get(&profile.feature).copied().unwrap_or_default();
    Ok((points, ev.arcs_of(profile), frame))
}

/// Features that work in the document's own Z refuse a sketch placed on a face.
fn on_the_xy_plane(id: &str, frame: &Frame3, what: &str) -> Res<()> {
    if frame.is_xy() {
        return Ok(());
    }
    Err(Failure::new(
        FailureCode::UnsupportedOperation,
        format!(
            "{id}: {what} needs a sketch on the XY plane. On a face use a boss or a pocket; \
             to start a body on another plane use a loft, a revolve or a sweep along a path"
        ),
    )
    .with(json!({ "feature": id })))
}

fn body_role() -> Roles {
    [("body".to_string(), OutputVal::Bodies(1))].into()
}

fn eval_boss(
    id: &str,
    refs: (&Reference, &Reference),
    height: &Scalar,
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    let (target, profile) = refs;
    ev.resolve(target, id)?;
    let (points, arcs, frame) = sketched(ev, id, profile)?;
    let height = positive(id, "height", scalar(&ev.params, id, height)?)?;
    let solid = Swept { frame, points: points.clone(), arcs: arcs.clone(), from: 0.0, to: height };
    ev.solids.insert(id.to_string(), solid);
    ev.plan.ops.push(GeomOp::Sweep {
        feature: id.to_string(),
        target: Some(target.feature.clone()),
        mode: SweepMode::Join,
        sweep: SweepKind::Prism { from: 0.0, to: height },
        profile: points,
        arcs,
        frame,
    });
    Ok((body_role(), json!({ "height": round(height) })))
}

fn eval_pocket(
    id: &str,
    refs: (&Reference, &Reference),
    depth: &Scalar,
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    let (target, profile) = refs;
    ev.resolve(target, id)?;
    let (points, arcs, frame) = sketched(ev, id, profile)?;
    let depth = positive(id, "depth", scalar(&ev.params, id, depth)?)?;
    let floor = Frame3 { origin: frame.at(0.0, 0.0, -depth), ..frame };
    ev.floors.insert(id.to_string(), floor);
    ev.plan.ops.push(GeomOp::Sweep {
        feature: id.to_string(),
        target: Some(target.feature.clone()),
        mode: SweepMode::Cut,
        // The tool stops at the sketch plane, so nothing above the face is cut.
        sweep: SweepKind::Prism { from: -depth, to: 0.0 },
        profile: points,
        arcs,
        frame,
    });
    Ok((body_role(), json!({ "depth": round(depth) })))
}

/// What a sweep does: a new body without a target, a join or a cut with one.
fn sweep_mode(
    id: &str,
    what: &str,
    target: Option<&Reference>,
    operation: Option<SweepMode>,
) -> Res<SweepMode> {
    match (target, operation) {
        (None, None | Some(SweepMode::New)) => Ok(SweepMode::New),
        (Some(_), None | Some(SweepMode::Join)) => Ok(SweepMode::Join),
        (Some(_), Some(SweepMode::Cut)) => Ok(SweepMode::Cut),
        _ => Err(Failure::new(
            FailureCode::InvalidValue,
            format!("{id}: {what} makes a new body without a target, or joins to or cuts from one"),
        )
        .with(json!({ "feature": id, "operation": operation, "has_target": target.is_some() }))),
    }
}

fn eval_revolve(
    id: &str,
    profile: &Reference,
    turn: (SweepAxis, Option<&Scalar>),
    onto: (Option<&Reference>, Option<SweepMode>),
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    let mode = sweep_mode(id, "a revolve", onto.0, onto.1)?;
    if let Some(target) = onto.0 {
        ev.resolve(target, id)?;
    }
    let (points, arcs, frame) = sketched(ev, id, profile)?;
    let (axis, angle) = turn;
    let degrees = match angle {
        Some(angle) => scalar(&ev.params, id, angle)?,
        None => 360.0,
    };
    let refuse = |why: &str, details: Value| {
        Err(Failure::new(FailureCode::InvalidValue, format!("{id}: {why}")).with(details))
    };
    if !(degrees > 0.0 && degrees <= 360.0) {
        return refuse(
            "angle must be above 0 and at most 360 degrees",
            json!({ "angle": degrees }),
        );
    }
    // The distance from the axis is the sketch coordinate across it.
    let across = usize::from(axis == SweepAxis::X);
    let (lo, hi) = crate::profile::extents(&points, &arcs);
    if lo[across] < -NEAREST_TIE && hi[across] > NEAREST_TIE {
        let reach = json!({ "axis": axis, "from": lo[across], "to": hi[across] });
        return refuse("the profile crosses the axis it is turned about", reach);
    }
    ev.plan.ops.push(GeomOp::Sweep {
        feature: id.to_string(),
        target: onto.0.map(|t| t.feature.clone()),
        mode,
        sweep: SweepKind::Revolve { axis, degrees },
        profile: points,
        arcs,
        frame,
    });
    Ok((body_role(), json!({ "axis": axis, "degrees": round(degrees), "mode": mode })))
}

/// Checks that every face a feature names belongs to a feature built before it.
fn known_faces<'a>(
    id: &str,
    faces: impl Iterator<Item = &'a FaceName>,
    ev: &Evaluation,
) -> Res<()> {
    for face in faces {
        if !ev.outputs.contains_key(&face.feature) {
            return Err(Failure::new(
                FailureCode::MissingReference,
                format!(
                    "{id}: names a face of {:?}, which is not a feature built before it",
                    face.feature
                ),
            )
            .with(json!({ "consumer": id, "producer": face.feature, "role": face.role })));
        }
    }
    Ok(())
}

fn eval_blend(
    id: &str,
    target: &Reference,
    edges: &[[FaceName; 2]],
    blend: (BlendKind, &Scalar),
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    ev.resolve(target, id)?;
    limits::check("edge pairs in one blend", edges.len(), limits::BOX_CUTS_MAX)?;
    if edges.is_empty() {
        return Err(Failure::new(
            FailureCode::InvalidValue,
            format!("{id}: name at least one pair of faces whose shared edge is to be blended"),
        ));
    }
    known_faces(id, edges.iter().flatten(), ev)?;
    let (kind, size) = blend;
    let what = if kind == BlendKind::Fillet { "radius" } else { "distance" };
    let size = positive(id, what, scalar(&ev.params, id, size)?)?;
    ev.plan.ops.push(GeomOp::BlendEdges {
        feature: id.to_string(),
        target: target.feature.clone(),
        kind,
        pairs: edges.to_vec(),
        size,
    });
    Ok((body_role(), json!({ "size": round(size), "edges": edges })))
}

fn eval_shell(
    id: &str,
    target: &Reference,
    open: &[FaceName],
    thickness: &Scalar,
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    ev.resolve(target, id)?;
    limits::check("openings in one shell", open.len(), limits::BOX_CUTS_MAX)?;
    if open.is_empty() {
        return Err(Failure::new(
            FailureCode::InvalidValue,
            format!("{id}: a shell needs at least one face to open"),
        ));
    }
    known_faces(id, open.iter(), ev)?;
    let thickness = positive(id, "thickness", scalar(&ev.params, id, thickness)?)?;
    ev.plan.ops.push(GeomOp::Shell {
        feature: id.to_string(),
        target: target.feature.clone(),
        open: open.to_vec(),
        thickness,
    });
    Ok((body_role(), json!({ "thickness": round(thickness), "open": open })))
}

/// Where copy `k` of a pattern puts a sketch plane.
fn placed(frame: &Frame3, layout: &Placement, k: f64) -> Frame3 {
    match layout {
        Placement::Linear { dx, dy } => Frame3 { origin: frame.at(k * dx, k * dy, 0.0), ..*frame },
        Placement::Circular { center, step } => {
            // Turn the plane about its own normal through `center`.
            let (sin, cos) = (k * step).to_radians().sin_cos();
            let x = [0, 1, 2].map(|i| frame.x[i] * cos + frame.y[i] * sin);
            let y = [0, 1, 2].map(|i| frame.y[i] * cos - frame.x[i] * sin);
            let pivot = frame.at(center[0], center[1], 0.0);
            let origin = [0, 1, 2].map(|i| pivot[i] - center[0] * x[i] - center[1] * y[i]);
            Frame3 { origin, x, y }
        }
    }
}

/// A pattern's layout with its numbers worked out.
enum Placement {
    Linear { dx: f64, dy: f64 },
    Circular { center: [f64; 2], step: f64 },
}

/// A scalar that must come out a whole number, such as a count.
fn whole(id: &str, what: &str, s: &Scalar, ev: &Evaluation) -> Res<usize> {
    let v = scalar(&ev.params, id, s)?;
    let in_range = (0.0..=1e9).contains(&v) && (v - v.round()).abs() < 1e-9;
    if !in_range {
        return Err(Failure::new(
            FailureCode::InvalidValue,
            format!("{id}: {what} must be a whole number, not {v}"),
        )
        .with(json!({ "feature": id, "value": v })));
    }
    // A whole number in range by the check above.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(v.round() as usize)
}

fn placement(id: &str, layout: &Layout, ev: &Evaluation) -> Res<(Placement, usize)> {
    let value = |s: &Scalar| scalar(&ev.params, id, s);
    let (placement, count) = match layout {
        Layout::Linear { dx, dy, count } => {
            let count = whole(id, "count", count, ev)?;
            (Placement::Linear { dx: value(dx)?, dy: value(dy)? }, count)
        }
        Layout::Circular { center, count, angle } => {
            let count = whole(id, "count", count, ev)?;
            let total = match angle {
                Some(angle) => value(angle)?,
                None => 360.0,
            };
            let center = [value(&center[0])?, value(&center[1])?];
            // A full circle is divided evenly; a part circle has a copy at each end.
            let gaps = if total.abs() >= 360.0 { count } else { count.saturating_sub(1) };
            let step = total / f64::from(u32::try_from(gaps.max(1)).unwrap_or(u32::MAX));
            (Placement::Circular { center, step }, count)
        }
    };
    limits::check("copies in one pattern", count, limits::PATTERN_COUNT_MAX)?;
    if count < 2 {
        return Err(Failure::new(
            FailureCode::InvalidValue,
            format!("{id}: a pattern needs a count of at least 2, the original included"),
        )
        .with(json!({ "feature": id, "count": count })));
    }
    Ok((placement, count))
}

fn eval_pattern(
    id: &str,
    refs: (&Reference, &Reference),
    layout: &Layout,
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    let (target, of) = refs;
    ev.resolve(target, id)?;
    ev.resolve(of, id)?;
    let (placement, count) = placement(id, layout, ev)?;
    if ev.plan.ops.iter().filter(|op| op.feature() == of.feature).count() > 1 {
        return Err(Failure::new(
            FailureCode::UnsupportedOperation,
            format!(
                "{id}: a pattern cannot itself be repeated; repeat a boss, a pocket or a revolve"
            ),
        )
        .with(json!({ "feature": id, "of": of.feature })));
    }
    let source = ev.plan.ops.iter().find(|op| op.feature() == of.feature).cloned();
    let Some(GeomOp::Sweep { mode, sweep, profile, arcs, frame, .. }) = source else {
        return Err(Failure::new(
            FailureCode::UnsupportedOperation,
            format!("{id}: only a boss, a pocket or a revolve can be repeated"),
        )
        .with(json!({ "feature": id, "of": of.feature })));
    };
    if mode == SweepMode::New {
        return Err(Failure::new(
            FailureCode::UnsupportedOperation,
            format!("{id}: a revolve that starts the body cannot be repeated; one body per part"),
        ));
    }
    for k in 1..count {
        let k = f64::from(u32::try_from(k).unwrap_or(u32::MAX));
        ev.plan.ops.push(GeomOp::Sweep {
            feature: id.to_string(),
            target: Some(target.feature.clone()),
            mode,
            sweep,
            profile: profile.clone(),
            arcs: arcs.clone(),
            frame: placed(&frame, &placement, k),
        });
    }
    Ok((body_role(), json!({ "count": count, "layout": layout })))
}

/// Refuses a loft between parallel planes that would fold: two profiles on
/// one plane, or profiles that run opposite ways round or start at corners
/// that do not match, so that the solid between them pinches to nothing.
fn loft_is_sound(id: &str, sections: &[Section]) -> Res<()> {
    let refuse = |why: &str, at: usize| {
        Failure::new(FailureCode::InvalidValue, format!("{id}: {why}"))
            .with(json!({ "feature": id, "between_profiles": [at, at + 1] }))
    };
    for (i, pair) in sections.windows(2).enumerate() {
        let (a, b) = (&pair[0], &pair[1]);
        let same = |u: [f64; 3], v: [f64; 3]| (0..3).all(|k| (u[k] - v[k]).abs() < 1e-12);
        if !same(a.frame.x, b.frame.x) || !same(a.frame.y, b.frame.y) {
            continue;
        }
        let onto_a = |u: &[f64; 2]| {
            let w = a.frame.local_point(b.frame.at(u[0], u[1], 0.0));
            [w[0], w[1]]
        };
        if a.frame.local_point(b.frame.origin)[2].abs() < 1e-9 {
            return Err(refuse("two of its profiles lie on the same plane; give one an offset", i));
        }
        let other: Vec<[f64; 2]> = b.profile.iter().map(onto_a).collect();
        let middle: Vec<[f64; 2]> = a
            .profile
            .iter()
            .zip(&other)
            .map(|(u, v)| [(u[0] + v[0]) / 2.0, (u[1] + v[1]) / 2.0])
            .collect();
        let (start, mid, end) = (
            sketch::signed_area(&a.profile),
            sketch::signed_area(&middle),
            sketch::signed_area(&other),
        );
        // The area of the level part way between the two is a quadratic in how
        // far along it is. Its least value, taken the way round the first
        // profile runs, must stay above nothing: at zero the solid pinches.
        let way = start.signum();
        let (c0, c2) = (way * start, 2.0 * way * (end - 2.0 * mid + start));
        let c1 = way * (end - start) - c2;
        let at = |t: f64| c0 + c1 * t + c2 * t * t;
        let turn = if c2 > 0.0 { (-c1 / (2.0 * c2)).clamp(0.0, 1.0) } else { 1.0 };
        let least = at(turn).min(at(0.0)).min(at(1.0));
        if least <= 1e-6 * start.abs().max(end.abs()) {
            return Err(refuse(
                "its profiles do not line up: point i of each is joined to point i of the \
                 next, so they must run the same way round and start at matching corners",
                i,
            ));
        }
    }
    Ok(())
}

fn eval_loft(
    id: &str,
    shape: (&[Reference], bool),
    onto: (Option<&Reference>, Option<SweepMode>),
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    let (profiles, smooth) = shape;
    let mode = sweep_mode(id, "a loft", onto.0, onto.1)?;
    if let Some(target) = onto.0 {
        ev.resolve(target, id)?;
    }
    limits::check("sections in one loft", profiles.len(), limits::LOFT_SECTIONS_MAX)?;
    let mut sections = Vec::with_capacity(profiles.len());
    for profile in profiles {
        let (points, arcs, frame) = sketched(ev, id, profile)?;
        sections.push(Section { profile: points, arcs, frame });
    }
    let counts: Vec<usize> = sections.iter().map(|s| s.profile.len()).collect();
    if sections.len() < 2 || counts.iter().any(|n| *n != counts[0]) {
        return Err(Failure::new(
            FailureCode::InvalidValue,
            format!(
                "{id}: a loft needs two or more profiles with the same number of points; \
                 point i of each is joined to point i of the next"
            ),
        )
        .with(json!({ "feature": id, "points_per_profile": counts })));
    }
    loft_is_sound(id, &sections)?;
    ev.plan.ops.push(GeomOp::Loft {
        feature: id.to_string(),
        target: onto.0.map(|t| t.feature.clone()),
        mode,
        sections,
        smooth,
    });
    Ok((body_role(), json!({ "sections": counts.len(), "mode": mode, "smooth": smooth })))
}

/// The path of a sweep in space, checked against the profile's plane: it
/// must start on the plane and leave it squarely.
fn path_in_space(
    id: &str,
    path: &Reference,
    plane: &Frame3,
    ev: &Evaluation,
) -> Res<Vec<[f64; 3]>> {
    let refuse = |why: &str, details: Value| {
        Failure::new(FailureCode::InvalidValue, format!("{id}: {why}")).with(details)
    };
    let OutputVal::Points(points) = ev.resolve(path, id)? else {
        return Err(refuse("a path is a point set of a sketch, in order", json!({ "path": path })));
    };
    let on = ev.frames.get(&path.feature).copied().unwrap_or_default();
    let path: Vec<[f64; 3]> = points.iter().map(|p| on.at(p[0], p[1], 0.0)).collect();
    limits::check("path points", path.len(), limits::PROFILE_POINTS_MAX)?;
    let (Some(first), Some(second)) = (path.first(), path.get(1)) else {
        return Err(refuse("a path needs at least two points", json!({ "points": path.len() })));
    };
    let start = plane.local_point(*first);
    let leave = plane.local_point(*second);
    let run = [leave[0] - start[0], leave[1] - start[1], leave[2] - start[2]];
    let length = (run[0] * run[0] + run[1] * run[1] + run[2] * run[2]).sqrt();
    let square = run[0].hypot(run[1]) <= 1e-6 * length.max(1e-12);
    if start[2].abs() > 1e-6 || !square {
        return Err(refuse(
            "the profile's sketch plane must hold the first point of the path and be square \
             to the path's first segment",
            json!({ "path_start_in_profile_plane": start, "first_segment_in_profile_plane": run }),
        ));
    }
    Ok(path)
}

fn eval_sweep_path(
    id: &str,
    refs: (&Reference, &Reference),
    onto: (Option<&Reference>, Option<SweepMode>),
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    let mode = sweep_mode(id, "a sweep along a path", onto.0, onto.1)?;
    if let Some(target) = onto.0 {
        ev.resolve(target, id)?;
    }
    let (profile, arcs, frame) = sketched(ev, id, refs.0)?;
    let path = path_in_space(id, refs.1, &frame, ev)?;
    let geometry = json!({ "points": path.len(), "mode": mode });
    ev.plan.ops.push(GeomOp::Pipe {
        feature: id.to_string(),
        target: onto.0.map(|t| t.feature.clone()),
        mode,
        profile,
        arcs,
        frame,
        path,
    });
    Ok((body_role(), geometry))
}

fn eval_fillet(
    id: &str,
    refs: (&Reference, &Reference),
    radius: &Scalar,
    ev: &mut Evaluation,
) -> Res<(Roles, Value)> {
    let (target, corners) = refs;
    ev.resolve(target, id)?;
    along_z(id, "a corner fillet", "an edge_fillet", ev)?;
    let OutputVal::Points(pts) = ev.resolve(corners, id)? else {
        return Err(Failure::new(
            FailureCode::UnsupportedOperation,
            format!("{id}: a fillet needs corner points"),
        ));
    };
    let radius = positive(id, "radius", scalar(&ev.params, id, radius)?)?;
    let geometry = json!({ "radius": round(radius), "corners": round_pts(&pts) });
    ev.plan.ops.push(GeomOp::FilletCorners {
        feature: id.to_string(),
        target: target.feature.clone(),
        corners: pts,
        radius,
    });
    Ok(([("body".to_string(), OutputVal::Bodies(1))].into(), geometry))
}

/// Evaluates one feature whose dependencies have all been evaluated.
/// The faces a feature names, for features that name faces.
fn faces_named(def: &FeatureDef) -> Vec<&FaceName> {
    match def {
        FeatureDef::EdgeFillet { edges, .. } | FeatureDef::Chamfer { edges, .. } => {
            edges.iter().flatten().collect()
        }
        FeatureDef::Shell { open, .. } => open.iter().collect(),
        _ => vec![],
    }
}

/// What must hold before a feature is evaluated: the faces it names exist
/// under roles their features produce, and it works on the body as built so
/// far, not on an earlier state of it.
fn check_feature(doc: &Document, f: &Feature, ev: &Evaluation) -> Res<()> {
    for face in faces_named(&f.def) {
        let Some(maker) = doc.features.iter().find(|g| g.id == face.feature) else { continue };
        let roles = maker.def.face_roles();
        if !roles.contains(&face.role.as_str()) {
            return Err(Failure::new(
                FailureCode::InvalidValue,
                format!(
                    "{}: {:?} makes no faces with the role {:?}",
                    f.id, face.feature, face.role
                ),
            )
            .with(json!({ "feature": f.id, "producer": face.feature, "face_roles": roles })));
        }
    }
    let target = match &f.def {
        FeatureDef::HolePattern { target, .. }
        | FeatureDef::BoxCut { target, .. }
        | FeatureDef::Cut { target, .. }
        | FeatureDef::Fillet { target, .. }
        | FeatureDef::Boss { target, .. }
        | FeatureDef::Pocket { target, .. }
        | FeatureDef::EdgeFillet { target, .. }
        | FeatureDef::Chamfer { target, .. }
        | FeatureDef::Shell { target, .. }
        | FeatureDef::Pattern { target, .. } => Some(target),
        FeatureDef::Revolve { target, .. }
        | FeatureDef::Loft { target, .. }
        | FeatureDef::SweepPath { target, .. } => target.as_ref(),
        FeatureDef::Sketch(_) | FeatureDef::Extrude { .. } => None,
    };
    match (target, &ev.latest_body) {
        (Some(target), Some(latest)) if target.feature != *latest && target.role == "body" => {
            Err(Failure::new(
                FailureCode::InvalidValue,
                format!(
                    "{}: its target is the body as {:?} left it, but {latest:?} has changed the \
                     body since. A part is one body: target the feature that last changed it",
                    f.id, target.feature
                ),
            )
            .with(json!({ "feature": f.id, "target": target.feature, "latest": latest })))
        }
        _ => Ok(()),
    }
}

fn evaluate_feature(doc: &Document, f: &Feature, ev: &mut Evaluation) -> Res<()> {
    check_feature(doc, f, ev)?;
    let mut deps: Vec<String> = refs_of(&f.def).iter().map(|r| r.feature.clone()).collect();
    for s in scalars_of(&f.def) {
        if let Scalar::Expr(e) = s {
            deps.extend(expr::dependencies(e).unwrap_or_default());
        }
    }
    deps.sort();
    deps.dedup();
    let upstream: BTreeMap<&String, &String> =
        deps.iter().filter_map(|d| ev.feature_hashes.get(d).map(|h| (d, h))).collect();
    let upstream = json!(upstream);

    let (roles, geometry) = match &f.def {
        FeatureDef::Sketch(sk) => eval_sketch(doc, &f.id, sk, ev)?,
        FeatureDef::Extrude { profile, depth } => eval_extrude(&f.id, profile, depth, ev)?,
        FeatureDef::HolePattern { target, centers, diameter, depth } => {
            eval_holes(&f.id, target, centers, (diameter, depth.as_ref()), ev)?
        }
        FeatureDef::BoxCut { target, min, max } => {
            eval_box_cut(doc, &f.id, target, (min, max), ev)?
        }
        FeatureDef::Cut { target, profile, z_min, z_max } => {
            eval_cut(&f.id, (target, profile), (z_min, z_max), ev)?
        }
        FeatureDef::Fillet { target, corners, radius } => {
            eval_fillet(&f.id, (target, corners), radius, ev)?
        }
        FeatureDef::Boss { target, profile, height } => {
            eval_boss(&f.id, (target, profile), height, ev)?
        }
        FeatureDef::Pocket { target, profile, depth } => {
            eval_pocket(&f.id, (target, profile), depth, ev)?
        }
        FeatureDef::Revolve { profile, axis, angle, target, operation } => {
            let onto = (target.as_ref(), *operation);
            eval_revolve(&f.id, profile, (*axis, angle.as_ref()), onto, ev)?
        }
        FeatureDef::Loft { profiles, smooth, target, operation } => {
            eval_loft(&f.id, (profiles, *smooth), (target.as_ref(), *operation), ev)?
        }
        FeatureDef::SweepPath { profile, path, target, operation } => {
            eval_sweep_path(&f.id, (profile, path), (target.as_ref(), *operation), ev)?
        }
        FeatureDef::EdgeFillet { target, edges, radius } => {
            eval_blend(&f.id, target, edges, (BlendKind::Fillet, radius), ev)?
        }
        FeatureDef::Chamfer { target, edges, distance } => {
            eval_blend(&f.id, target, edges, (BlendKind::Chamfer, distance), ev)?
        }
        FeatureDef::Shell { target, open, thickness } => {
            eval_shell(&f.id, target, open, thickness, ev)?
        }
        FeatureDef::Pattern { target, of, layout } => {
            eval_pattern(&f.id, (target, of), layout, ev)?
        }
    };
    let hash = digest_of(&json!({
        "type": f.def.type_name(), "version": f.version, "upstream": upstream, "geometry": geometry,
    }))?;
    ev.feature_hashes.insert(f.id.clone(), hash);
    ev.dependencies.insert(f.id.clone(), deps);
    if roles.contains_key("body") {
        ev.latest_body = Some(f.id.clone());
    }
    ev.outputs.insert(f.id.clone(), roles);
    Ok(())
}

/// Rebuilds the document: parameters first, then features in dependency order.
pub fn evaluate(doc: &Document) -> Res<Evaluation> {
    doc.validate()?;
    let mut ev = Evaluation { params: resolve_parameters(doc)?, ..Default::default() };
    for i in feature_order(doc)? {
        evaluate_feature(doc, &doc.features[i], &mut ev)?;
    }
    assert_eq!(ev.outputs.len(), doc.features.len(), "every feature was evaluated once");
    // A name must point at something, even before anything uses it.
    for (name, reference) in &doc.names {
        if doc.feature(&reference.feature).is_none() {
            return Err(Failure::new(
                FailureCode::MissingReference,
                format!("name {name:?} refers to missing feature {:?}", reference.feature),
            )
            .with(json!({ "name": name, "producer": reference.feature, "role": reference.role })));
        }
    }
    assert_eq!(ev.feature_hashes.len(), doc.features.len());
    Ok(ev)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{Expect, Parameter};
    use crate::fixtures::plate;

    #[test]
    fn plate_evaluates() {
        let ev = evaluate(&plate()).unwrap();
        assert_eq!(ev.plan.ops.len(), 2);
        assert!(ev.sketches.iter().all(|s| s.degrees_of_freedom == 0));
        assert_eq!(
            ev.dependencies["plate.holes"],
            vec!["holes.diameter", "plate.extrude", "plate.sketch"]
        );
    }

    #[test]
    fn width_edit_changes_downstream_features_but_not_hole_centres() {
        let base = plate();
        let mut cand = base.clone();
        cand.parameters.get_mut("plate.width").unwrap().value = Some(120.0);
        let (a, b) = (evaluate(&base).unwrap(), evaluate(&cand).unwrap());
        for f in ["plate.sketch", "plate.extrude", "plate.holes"] {
            assert_ne!(a.feature_hashes[f], b.feature_hashes[f], "{f}");
        }
        assert_eq!(a.holes["plate.holes"].centers.len(), 4);
        for (p, q) in a.holes["plate.holes"].centers.iter().zip(&b.holes["plate.holes"].centers) {
            assert!((p[0] - q[0]).abs() < 1e-9 && (p[1] - q[1]).abs() < 1e-9);
        }
    }

    #[test]
    fn topological_order_is_stable_and_finds_cycles() {
        // 2 depends on 0 and 1; 3 on 2. Independent nodes keep document order.
        assert_eq!(topological_order(&[vec![], vec![], vec![0, 1], vec![2]]), Ok(vec![0, 1, 2, 3]));
        assert_eq!(topological_order(&[vec![1], vec![]]), Ok(vec![1, 0]));
        assert_eq!(topological_order(&[vec![0]]), Err(vec![0, 0]));
        // 0 waits on a cycle between 1 and 2 without being part of it.
        assert_eq!(topological_order(&[vec![1], vec![2], vec![1]]), Err(vec![1, 2, 1]));
        assert_eq!(topological_order(&[]), Ok(vec![]));
    }

    #[test]
    fn a_dependency_chain_at_the_parameter_limit_does_not_recurse() {
        let mut d = plate();
        let derived = |e: String| Parameter {
            value: None,
            expr: Some(e),
            unit: "mm".into(),
            greater_than: None,
            description: String::new(),
        };
        let free = limits::PARAMETERS_MAX - d.parameters.len();
        d.parameters.insert("chain.0000".into(), derived("plate.width".into()));
        for i in 1..free {
            d.parameters
                .insert(format!("chain.{i:04}"), derived(format!("chain.{:04} + 1", i - 1)));
        }
        let ev = evaluate(&d).unwrap();
        assert_eq!(ev.params[&format!("chain.{:04}", free - 1)], 100.0 + (free - 1) as f64);
        d.parameters.insert("one.too.many".into(), derived("1".into()));
        assert_eq!(evaluate(&d).unwrap_err().code, FailureCode::LimitExceeded);
    }

    #[test]
    fn parameter_cycles_are_diagnosed() {
        let mut d = plate();
        let derived = |e: &str| Parameter {
            value: None,
            expr: Some(e.into()),
            unit: "mm".into(),
            greater_than: None,
            description: String::new(),
        };
        d.parameters.insert("a".into(), derived("b * 2"));
        d.parameters.insert("b".into(), derived("a + 1"));
        let err = evaluate(&d).unwrap_err();
        assert_eq!(err.code, FailureCode::DependencyCycle);
    }

    #[test]
    fn cardinality_mismatch_is_ambiguous_or_missing() {
        let mut d = plate();
        for f in &mut d.features {
            if let FeatureDef::HolePattern { centers, .. } = &mut f.def {
                centers.expect = Expect::Exactly(1);
            }
        }
        let err = evaluate(&d).unwrap_err();
        assert_eq!(err.code, FailureCode::AmbiguousReference);
        assert_eq!(err.details["candidates"].as_array().unwrap().len(), 4);
        assert_eq!(err.details["consumer"], "plate.holes");

        let mut d = plate();
        for f in &mut d.features {
            if let FeatureDef::HolePattern { centers, .. } = &mut f.def {
                centers.role = "gone".into();
            }
        }
        assert_eq!(evaluate(&d).unwrap_err().code, FailureCode::MissingReference);
    }
}
