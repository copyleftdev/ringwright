//! The four commands of a transaction: inspect, dry-run, commit, export.

use crate::author;
use crate::checks;
use crate::digest::{digest_of, sha256_hex};
use crate::doc::{Document, FeatureDef, Reference, Select};
use crate::eval::{evaluate, Evaluation, SketchReport};
use crate::geom_api::{GeomOp, GeomRequest, GeomResponse, GeometryWorker, GEOM_OPS};
use crate::limits;
use crate::measure::{self, BodyFacts, MeasuredHole};
use crate::oracle::{
    expected_from, validate_mesh, validate_mesh_against, validate_step, validate_step_against,
    Expected, Measured, StepValidation,
};
use crate::provenance;
use crate::refs::{self, ResolvedAnnotation};
use crate::review;
use crate::schema::*;
use crate::store::{CandidateRecord, ReleaseRecord, ReleasedOutput, RevisionRecord, Store};
use crate::units;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::Path;

/// Pieces a full circle of an outline arc is drawn with in the review view.
const REVIEW_ARC_PIECES: usize = 180;

/// Chord deviation of review and measurement tessellations, in document units.
pub const CHORD_TOLERANCE: f64 = 0.01;

/// Compares the solid the plan describes with the body's mesh. A sample
/// nearer a surface than the mesh can resolve is left out.
fn intent_of(
    ev: &Evaluation,
    resp: &crate::geom_api::GeomResponse,
    facts: &BodyFacts,
    tol: f64,
) -> crate::solid::Intent {
    let band = 4.0 * CHORD_TOLERANCE + tol;
    crate::solid::compare(&ev.plan, &resp.mesh, (facts.bbox_min, facts.bbox_max), band)
}

pub struct Engine<'a> {
    pub store: &'a Store,
    pub worker: &'a dyn GeometryWorker,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParameterChange {
    pub id: String,
    pub from: f64,
    pub to: f64,
    pub unit: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DryRunReport {
    pub schema_version: u32,
    pub document: String,
    pub base_revision: String,
    pub candidate_digest: String,
    pub changed_parameters: Vec<ParameterChange>,
    /// References an explicit `repair_reference` operation replaced.
    pub repaired_references: Vec<ReferenceRepair>,
    /// What the authoring operations added, replaced and removed.
    pub structure_changes: Vec<String>,
    pub changed_features: Vec<String>,
    pub unchanged_features: Vec<String>,
    pub invalidated_outputs: Vec<String>,
    pub sketches: Vec<SketchReport>,
    /// Every annotation with the faces its reference resolved to.
    pub references: Vec<ResolvedAnnotation>,
    pub measurements: Value,
    pub checks: Vec<CheckResult>,
    pub checks_passed: bool,
    pub diagnostics: Vec<String>,
    pub review_geometry: Value,
    pub generator: Generator,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportResult {
    pub document: String,
    pub revision: String,
    pub source_document_digest: String,
    pub format: String,
    pub format_version: Vec<String>,
    pub units: String,
    pub path: String,
    pub bytes: usize,
    pub output_digest: String,
    pub generator: Generator,
    pub validation: StepValidation,
}

/// The scene file a viewer was given, and what is in it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewResult {
    pub document: String,
    /// The revision id, or `candidate` and the start of its digest.
    pub shown: String,
    pub scene: String,
    pub triangles: usize,
    pub edges: usize,
    /// Faces that can be picked in the viewer, and how many of them have a
    /// name a feature can refer to them by. Zero when the backend does not
    /// say which triangle belongs to which face.
    pub faces: usize,
    pub named_faces: usize,
    /// The document has no body yet, so there is nothing to draw.
    pub empty: bool,
}

/// Which features an edit touched, and which deliverables that invalidates.
struct Delta {
    changed: Vec<String>,
    unchanged: Vec<String>,
    invalidated_outputs: Vec<String>,
}

impl Delta {
    fn between(doc: &Document, base: &Evaluation, candidate: &Evaluation) -> Delta {
        let same = |id: &String| base.feature_hashes.get(id) == candidate.feature_hashes.get(id);
        let (unchanged, changed): (Vec<String>, Vec<String>) =
            doc.features.iter().map(|f| f.id.clone()).partition(same);
        // An output whose source cannot be found is treated as invalidated.
        let invalidated_outputs = doc
            .outputs
            .iter()
            .filter(|o| doc.names.get(&o.source).is_none_or(|r| changed.contains(&r.feature)))
            .map(|o| o.id.clone())
            .collect();
        assert_eq!(changed.len() + unchanged.len(), doc.features.len());
        Delta { changed, unchanged, invalidated_outputs }
    }
}

/// The extruded outline of a plan, as points.
fn profile_of(ev: &Evaluation) -> Vec<[f64; 2]> {
    ev.plan
        .ops
        .iter()
        .find_map(|o| match o {
            GeomOp::Extrude { profile, arcs, .. } => {
                Some(crate::profile::polyline(profile, arcs, REVIEW_ARC_PIECES))
            }
            _ => None,
        })
        .unwrap_or_default()
}

/// A reference an operation replaced, for the report and for history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReferenceRepair {
    pub annotation: String,
    pub from: Reference,
    pub to: Reference,
}

fn set_parameter(doc: &mut Document, id: &str, value: f64, unit: &str) -> Res<ParameterChange> {
    let known: Vec<String> = doc.parameters.keys().cloned().collect();
    let p = doc.parameters.get_mut(id).ok_or_else(|| {
        Failure::new(FailureCode::UnknownParameter, format!("unknown parameter {id:?}"))
            .with(json!({ "parameter": id, "known": known }))
    })?;
    let Some(old) = p.value else {
        return Err(Failure::new(
            FailureCode::UnsupportedOperation,
            format!("parameter {id:?} is derived from an expression"),
        )
        .with(json!({ "parameter": id, "expr": p.expr })));
    };
    let new = units::convert(value, unit, &p.unit).ok_or_else(|| {
        Failure::new(
            FailureCode::UnitMismatch,
            format!("cannot convert {unit:?} to {:?} for {id:?}", p.unit),
        )
        .with(json!({ "parameter": id, "unit": unit, "supported": units::LENGTH_UNITS }))
    })?;
    if !new.is_finite() || p.greater_than.is_some_and(|m| new <= m) {
        return Err(Failure::new(
            FailureCode::InvalidValue,
            format!("{id:?} = {new} {} is out of range", p.unit),
        )
        .with(json!({ "parameter": id, "value": new, "greater_than": p.greater_than })));
    }
    p.value = Some(new);
    Ok(ParameterChange { id: id.to_string(), from: old, to: new, unit: p.unit.clone() })
}

fn repair_reference(
    doc: &mut Document,
    annotation: &str,
    face: &Reference,
) -> Res<ReferenceRepair> {
    let known: Vec<String> = doc.annotations.iter().map(|a| a.id.clone()).collect();
    let a = doc.annotations.iter_mut().find(|a| a.id == annotation).ok_or_else(|| {
        Failure::new(FailureCode::UnknownReference, format!("unknown annotation {annotation:?}"))
            .with(json!({ "annotation": annotation, "known": known }))
    })?;
    let finite = match &face.select {
        Select::Nearest(at) => at.iter().all(|v| v.is_finite()),
        Select::All | Select::Index(_) => true,
    };
    if !finite {
        return Err(Failure::new(FailureCode::InvalidValue, "a selection point must be finite"));
    }
    let from = std::mem::replace(&mut a.face, face.clone());
    Ok(ReferenceRepair { annotation: annotation.to_string(), from, to: face.clone() })
}

/// What a transaction's operations changed, net of edits that cancel out.
#[derive(Default)]
struct Changes {
    parameters: Vec<ParameterChange>,
    references: Vec<ReferenceRepair>,
    /// One line for each operation that changed the document's structure.
    structure: Vec<String>,
}

/// Applies the operations in order.
fn apply(doc: &mut Document, ops: &[Operation]) -> Res<Changes> {
    let mut changes = Changes::default();
    for op in ops {
        match op {
            Operation::SetParameter { id, value, unit } => {
                let change = set_parameter(doc, id, *value, unit)?;
                match changes.parameters.iter_mut().find(|c| c.id == change.id) {
                    Some(c) => c.to = change.to,
                    None => changes.parameters.push(change),
                }
            }
            Operation::RepairReference { annotation, face } => {
                let repair = repair_reference(doc, annotation, face)?;
                match changes.references.iter_mut().find(|c| c.annotation == repair.annotation) {
                    Some(c) => c.to = repair.to,
                    None => changes.references.push(repair),
                }
            }
            structural => changes.structure.extend(author::apply(doc, structural)?),
        }
    }
    changes.parameters.retain(|c| c.from != c.to);
    changes.parameters.sort_by(|a, b| a.id.cmp(&b.id));
    changes.references.retain(|c| c.from != c.to);
    Ok(changes)
}

fn check_transaction(tx: &Transaction) -> Res<()> {
    if tx.schema_version != SCHEMA_VERSION {
        return Err(Failure::new(
            FailureCode::UnsupportedSchemaVersion,
            format!("schema version {} is not supported", tx.schema_version),
        )
        .with(json!({ "supported": [SCHEMA_VERSION] })));
    }
    limits::check("operations", tx.operations.len(), limits::OPERATIONS_MAX)?;
    limits::check("checks", tx.checks.len(), limits::CHECKS_MAX)
}

/// What the reviewer should know that no check asked about.
fn diagnostics_of(resp: &GeomResponse, facts: &BodyFacts, ev: &Evaluation) -> Vec<String> {
    let mut out = resp.diagnostics.clone();
    if facts.unclassified_edges > 0 {
        out.push(format!(
            "{} kernel edge(s) are neither straight nor circular",
            facts.unclassified_edges
        ));
    }
    for s in ev.sketches.iter().filter(|s| !s.handedness.forced.is_empty()) {
        out.push(format!(
            "sketch {}: the constraints reverse {} side(s) or direction(s) from the drawing",
            s.feature,
            s.handedness.forced.len()
        ));
    }
    for s in ev.sketches.iter().filter(|s| s.degrees_of_freedom > 0) {
        out.push(format!(
            "sketch {} has {} remaining degree(s) of freedom",
            s.feature, s.degrees_of_freedom
        ));
    }
    out
}

/// A dry-run after the rebuild, before it is measured and recorded.
struct Candidate<'a> {
    tx: &'a Transaction,
    base: &'a RevisionRecord,
    base_ev: &'a Evaluation,
    doc: Document,
    ev: Evaluation,
    changes: Changes,
}

impl Engine<'_> {
    fn generator(&self) -> Res<Generator> {
        let b = self.worker.info()?;
        Ok(Generator {
            engine: crate::ENGINE_VERSION.into(),
            schema_version: SCHEMA_VERSION,
            backend: b.name,
            backend_version: b.version,
        })
    }

    /// Runs the geometry worker on a rebuilt document and measures the result.
    pub(crate) fn build(
        &self,
        doc: &Document,
        ev: &Evaluation,
        step_timestamp: Option<&str>,
        views: &[crate::geom_api::ViewRequest],
    ) -> Res<(GeomResponse, BodyFacts)> {
        // A design in progress may have nothing to build yet.
        if ev.plan.ops.is_empty() {
            let resp = GeomResponse {
                backend: self.worker.info()?,
                solids: 0,
                kernel_valid: false,
                faces: 0,
                face_provenance: Some(Vec::new()),
                face_triangles: None,
                kernel_volume: None,
                kernel: None,
                edges: Vec::new(),
                mesh: Default::default(),
                step: None,
                diagnostics: vec!["the document has no body yet".into()],
                resources: None,
                views: Vec::new(),
            };
            let facts = measure::body_facts(&resp, doc.tolerance.linear);
            return Ok((resp, facts));
        }
        let resp = self.worker.run(&GeomRequest {
            plan: ev.plan.clone(),
            tolerance: doc.tolerance.clone(),
            chord_tolerance: CHORD_TOLERANCE,
            want_step: step_timestamp.is_some(),
            timestamp: step_timestamp.unwrap_or_default().to_string(),
            views: views.to_vec(),
        })?;
        resp.validate()?;
        let facts = measure::body_facts(&resp, doc.tolerance.linear);
        Ok((resp, facts))
    }

    /// A committed revision (the head when none is named) or a dry-run
    /// candidate, and how to say which it is.
    pub(crate) fn resolve(
        &self,
        document: &str,
        revision: Option<&str>,
        candidate: Option<&str>,
    ) -> Res<(Document, String)> {
        let found = match (revision, candidate) {
            (Some(_), Some(_)) => {
                return Err(Failure::new(
                    FailureCode::MalformedRequest,
                    "give a revision or a candidate, not both",
                ))
            }
            (_, Some(digest)) => {
                let short: String = digest.chars().take(12).collect();
                (self.store.candidate(document, digest)?.document, format!("candidate {short}"))
            }
            (Some(id), None) => (self.store.revision(document, id)?.document, id.to_string()),
            (None, None) => {
                let head = self.store.head(document)?;
                (self.store.revision(document, &head)?.document, head)
            }
        };
        Ok(found)
    }

    /// What a viewer draws: a committed revision (the head when none is
    /// named), or a dry-run candidate that has not been committed. The file
    /// is one per document, so a viewer already open on it follows along.
    pub fn view(
        &self,
        document: &str,
        revision: Option<&str>,
        candidate: Option<&str>,
    ) -> Res<ViewResult> {
        let (doc, shown) = self.resolve(document, revision, candidate)?;
        let ev = evaluate(&doc)?;
        let (resp, _) = self.build(&doc, &ev, None, &[])?;
        let title = format!("{document} {shown}");
        let faces = resp.face_provenance.as_deref().zip(resp.face_triangles.as_deref());
        let scene = crate::view::Scene::of(&title, &resp.mesh, &resp.edges, faces);
        let bytes = crate::view::encode(&scene).map_err(Failure::internal)?;
        let path = self.store.view_path(document)?;
        crate::store::write_atomic(&path, &bytes)?;
        Ok(ViewResult {
            document: document.to_string(),
            shown,
            scene: path.display().to_string(),
            triangles: scene.triangles.len(),
            edges: scene.edges.len(),
            faces: scene.faces.len(),
            named_faces: scene.faces.iter().filter(|f| !f.name.is_empty()).count(),
            empty: scene.triangles.is_empty(),
        })
    }

    /// Everything an agent needs before proposing an edit.
    pub fn inspect(&self, document: &str) -> Res<Value> {
        let head = self.store.head(document)?;
        let rec = self.store.revision(document, &head)?;
        let doc = &rec.document;
        let ev = evaluate(doc)?;
        let parameters: Vec<Value> = doc
            .parameters
            .iter()
            .map(|(id, p)| {
                json!({
                    "id": id, "value": ev.params.get(id), "unit": p.unit,
                    "editable": p.value.is_some(),
                    "expr": p.expr, "greater_than": p.greater_than, "description": p.description,
                })
            })
            .collect();
        let features: Vec<Value> = doc
            .features
            .iter()
            .map(|f| {
                let roles: Vec<Value> = ev
                    .outputs
                    .get(&f.id)
                    .into_iter()
                    .flatten()
                    .map(|(role, v)| json!({ "role": role, "count": v.count() }))
                    .collect();
                json!({
                    "id": f.id, "type": f.def.type_name(), "version": f.version,
                    "depends_on": ev.dependencies.get(&f.id), "outputs": roles,
                    "face_roles": f.def.face_roles(),
                })
            })
            .collect();
        Ok(json!({
            "schema_version": SCHEMA_VERSION,
            "document": document,
            "revision": head,
            "document_digest": rec.document_digest,
            "unit": doc.unit,
            "tolerance": doc.tolerance,
            "parameters": parameters,
            "features": features,
            "named_references": doc.names,
            "outputs": doc.outputs,
            "annotations": doc.annotations,
            "sketches": ev.sketches,
            "supported": supported(),
            "geometry_backend": self.worker.info()?,
            "engine": crate::ENGINE_VERSION,
        }))
    }

    /// Evaluates an isolated candidate. The document head does not advance.
    pub fn dry_run(&self, tx: &Transaction) -> Res<DryRunReport> {
        check_transaction(tx)?;
        let head = self.store.head(&tx.document)?;
        if head != tx.base_revision {
            return Err(Failure::new(
                FailureCode::StaleRevision,
                format!("document {:?} is at {head}, not {}", tx.document, tx.base_revision),
            )
            .with(json!({ "head": head, "base_revision": tx.base_revision })));
        }
        let base = self.store.revision(&tx.document, &head)?;
        let base_ev = evaluate(&base.document)?;

        let mut doc = base.document.clone();
        let changes = apply(&mut doc, &tx.operations)?;
        let ev = evaluate(&doc)?;
        // Persist the solved sketch so a cold rebuild starts from the same branch.
        for f in &mut doc.features {
            if let (FeatureDef::Sketch(sk), Some(solved)) =
                (&mut f.def, ev.solved_points.get(&f.id))
            {
                sk.points = solved.clone();
            }
        }
        self.measure_and_record(Candidate { tx, base: &base, base_ev: &base_ev, doc, ev, changes })
    }

    /// Builds the candidate's geometry, validates references, runs the checks
    /// and stores the candidate with its review geometry.
    fn measure_and_record(&self, c: Candidate) -> Res<DryRunReport> {
        let generator = self.generator()?;
        let (resp, facts) = self.build(&c.doc, &c.ev, None, &[])?;
        // A worker's face history is cross-checked before any reference uses it.
        if let Some(faces) = &resp.face_provenance {
            provenance::verify(&c.ev.plan, faces, c.doc.tolerance.linear)?;
        }
        // References are validated before anything can be committed.
        let references = refs::resolve_annotations(&c.doc, &resp)?;
        let mut diagnostics = diagnostics_of(&resp, &facts, &c.ev);
        let checks: Vec<CheckResult> =
            c.tx.checks
                .iter()
                .map(|k| checks::run(&c.doc, &c.ev, &facts, k))
                .collect::<Res<_>>()?;
        let checks_passed = checks.iter().all(|k| k.passed);

        // Best-effort measurements for the reviewer, independent of the checks.
        let mut holes: Vec<MeasuredHole> = Vec::new();
        for (id, set) in &c.ev.holes {
            match measure::match_holes(&facts, id, set, c.doc.tolerance.linear) {
                Ok(h) => holes.extend(h),
                Err(e) => diagnostics.push(e.message),
            }
        }

        let digest = digest_of(&json!({
            "base_revision": c.base.id, "base_document_digest": c.base.document_digest,
            "document": c.doc, "generator": generator, "checks": c.tx.checks,
            "feature_hashes": c.ev.feature_hashes,
            "results": checks.iter().map(|k| (&k.kind, k.passed)).collect::<Vec<_>>(),
        }))?;
        let (svg, obj) = review_files(&c, &digest, &holes, &checks, &resp);
        let dir = self.store.candidate_dir(&c.tx.document, &digest)?;
        let delta = Delta::between(&c.doc, c.base_ev, &c.ev);

        let report = DryRunReport {
            schema_version: SCHEMA_VERSION,
            document: c.tx.document.clone(),
            base_revision: c.base.id.clone(),
            candidate_digest: digest.clone(),
            changed_parameters: c.changes.parameters,
            repaired_references: c.changes.references,
            structure_changes: c.changes.structure,
            changed_features: delta.changed,
            unchanged_features: delta.unchanged,
            invalidated_outputs: delta.invalidated_outputs,
            sketches: c.ev.sketches.clone(),
            references,
            measurements: json!({
                "unit": c.doc.unit, "linear_tolerance": c.doc.tolerance.linear,
                "body": facts, "holes": holes, "faces": resp.face_provenance,
                "worker": resp.resources,
            }),
            checks,
            checks_passed,
            diagnostics,
            review_geometry: json!({
                "top_view": dir.join("review.svg"), "mesh": dir.join("review.obj"),
                "mesh_digest": sha256_hex(obj.as_bytes()), "chord_tolerance": CHORD_TOLERANCE,
            }),
            generator: generator.clone(),
        };
        let record = CandidateRecord {
            digest,
            base_revision: c.base.id.clone(),
            base_document_digest: c.base.document_digest.clone(),
            document: c.doc,
            transaction: c.tx.clone(),
            checks_passed,
            generator,
            report: serde_json::to_value(&report).map_err(Failure::internal)?,
        };
        let files = [("review.svg", svg.into_bytes()), ("review.obj", obj.into_bytes())];
        self.store.save_candidate(&c.tx.document, &record, &files)?;
        Ok(report)
    }

    pub fn commit(
        &self,
        document: &str,
        candidate_digest: &str,
        expected_base: &str,
        key: &str,
    ) -> Res<CommitReceipt> {
        self.store.commit(document, candidate_digest, expected_base, key)
    }

    /// Exports a committed revision and validates the file before publishing it.
    pub fn export(
        &self,
        document: &str,
        revision: &str,
        format: &str,
        options: &Map<String, Value>,
    ) -> Res<ExportResult> {
        let unsupported = |m: String, supported: Value| {
            Failure::new(FailureCode::UnsupportedOperation, m)
                .with(json!({ "supported": supported }))
        };
        if !EXPORT_FORMATS.contains(&format) {
            return Err(unsupported(
                format!("export format {format:?} is not supported"),
                json!(EXPORT_FORMATS),
            ));
        }
        if let Some(k) = options.keys().next() {
            return Err(unsupported(format!("export option {k:?} is not supported"), json!([])));
        }
        let rec = self.store.revision(document, revision)?;
        let generator = self.generator()?;
        let label = format!("{format}-{}", generator.backend);
        if let Some(m) = self.store.artifact_manifest(document, revision, &label)? {
            // A manifest that does not parse or does not match is regenerated.
            if let Ok(prev) = serde_json::from_value::<ExportResult>(m) {
                if prev.generator == generator && prev.source_document_digest == rec.document_digest
                {
                    return Ok(prev);
                }
            }
        }
        // Rebuild from the stored revision alone.
        let ev = evaluate(&rec.document)?;
        // Most designs have no closed-form volume. Those are checked against
        // what the kernel measured instead of against the document.
        let expected = match expected_from(&rec.document, &ev) {
            Ok(expected) => Some(expected),
            Err(f) if f.code == FailureCode::UnsupportedOperation => None,
            Err(f) => return Err(f),
        };
        let artifact = match format {
            "step" => self.make_step(&rec, &ev, expected.as_ref(), &generator)?,
            _ => self.make_mesh(&rec, &ev, expected.as_ref())?,
        };
        self.publish(&rec, generator, &label, format, artifact)
    }

    fn make_step(
        &self,
        rec: &RevisionRecord,
        ev: &Evaluation,
        expected: Option<&Expected>,
        generator: &Generator,
    ) -> Res<Artifact> {
        let doc = &rec.document;
        let (resp, facts) = self.build(doc, ev, Some(&rec.committed_at), &[])?;
        let Some(step) = &resp.step else {
            return Err(Failure::new(
                FailureCode::UnsupportedOperation,
                format!("backend {} did not produce STEP", generator.backend),
            ));
        };
        // The kernel wrote the document's numbers and called them millimetres.
        let step = &crate::stepunit::declare(step, &doc.unit)?;
        let tol = doc.tolerance.linear;
        let validation = match expected {
            Some(expected) => validate_step(step, expected, tol),
            None => validate_step_against(
                step,
                &Measured::of(&doc.unit, &resp, &facts, CHORD_TOLERANCE),
                tol,
            ),
        };
        let validation = validation.with_intent(intent_of(ev, &resp, &facts, tol));
        Ok(Artifact {
            extension: "step",
            format_version: ringwright_stepcheck::parse_schema(step),
            validation,
            bytes: step.clone().into_bytes(),
        })
    }

    /// The tessellation as Wavefront OBJ. The file is parsed back and measured,
    /// so what is validated is the bytes that are published.
    fn make_mesh(
        &self,
        rec: &RevisionRecord,
        ev: &Evaluation,
        expected: Option<&Expected>,
    ) -> Res<Artifact> {
        let doc = &rec.document;
        let (resp, facts) = self.build(doc, ev, None, &[])?;
        let obj = review::obj(&resp.mesh);
        let tol = doc.tolerance.linear;
        let validation = match expected {
            Some(expected) => validate_mesh(&obj, expected, tol, CHORD_TOLERANCE),
            None => {
                let measured = Measured::of(&doc.unit, &resp, &facts, CHORD_TOLERANCE);
                validate_mesh_against(&obj, &measured, tol, CHORD_TOLERANCE)
            }
        };
        let validation = validation.with_intent(intent_of(ev, &resp, &facts, tol));
        Ok(Artifact {
            extension: "obj",
            format_version: vec!["wavefront-obj".into()],
            validation,
            bytes: obj.into_bytes(),
        })
    }

    /// Publishes a validated artifact; an artifact that fails is not published.
    fn publish(
        &self,
        rec: &RevisionRecord,
        generator: Generator,
        label: &str,
        format: &str,
        artifact: Artifact,
    ) -> Res<ExportResult> {
        let (document, revision) = (rec.document.name.as_str(), rec.id.as_str());
        let file = format!("{document}-{revision}.{}", artifact.extension);
        if !artifact.validation.passed {
            // The file is kept, apart from anything published, so that what was wrong with it can be seen.
            let kept = self.store.keep_refused(document, (revision, label), &file, &artifact.bytes);
            let kept = kept.map_or_else(|e| e.message, |p| p.display().to_string());
            return Err(Failure::new(
                FailureCode::ExportValidationFailed,
                format!(
                    "the exported {format} file does not match the revision; nothing was published"
                ),
            )
            .with(json!({
                "validation": artifact.validation, "generator": generator, "refused_file": kept,
            })));
        }
        let mut result = ExportResult {
            document: document.to_string(),
            revision: revision.to_string(),
            source_document_digest: rec.document_digest.clone(),
            format: format.to_string(),
            format_version: artifact.format_version,
            units: rec.document.unit.clone(),
            path: self.store.artifact_path(document, revision, label, &file)?.display().to_string(),
            bytes: artifact.bytes.len(),
            output_digest: sha256_hex(&artifact.bytes),
            generator,
            validation: artifact.validation,
        };
        let manifest = serde_json::to_value(&result).map_err(Failure::internal)?;
        let path = self.store.publish_artifact(
            document,
            revision,
            label,
            &file,
            &artifact.bytes,
            &manifest,
        )?;
        result.path = path.display().to_string();
        Ok(result)
    }

    /// Records a release: every output the document declares, generated,
    /// validated and bound to this revision in one manifest. The record is
    /// written in one atomic step after all outputs succeed, so a release
    /// either lists every output or does not exist.
    pub fn release(&self, document: &str, revision: &str, approver: &str) -> Res<ReleaseRecord> {
        if approver.trim().is_empty() {
            return Err(Failure::new(
                FailureCode::MalformedRequest,
                "a release needs a named approver",
            ));
        }
        let rec = self.store.revision(document, revision)?;
        let mut outputs = Vec::with_capacity(rec.document.outputs.len());
        for output in &rec.document.outputs {
            let exported =
                self.export(document, revision, &output.kind, &Map::new()).map_err(|mut f| {
                    f.message =
                        format!("output {:?} could not be released: {}", output.id, f.message);
                    f
                })?;
            // The file on disk must still be the file that was validated.
            let on_disk = self.store.read_artifact(Path::new(&exported.path))?;
            if sha256_hex(&on_disk) != exported.output_digest {
                return Err(Failure::new(
                    FailureCode::StoreCorrupt,
                    format!("artifact {} no longer matches its manifest", exported.path),
                )
                .with(json!({ "output": output.id, "expected_digest": exported.output_digest })));
            }
            outputs.push(ReleasedOutput {
                output: output.id.clone(),
                kind: output.kind.clone(),
                file: exported.path,
                bytes: exported.bytes,
                output_digest: exported.output_digest,
                validated_by: exported.validation.reader,
            });
        }
        let generator = self.generator()?;
        let manifest_digest = digest_of(&json!({
            "document_digest": rec.document_digest, "generator": generator, "outputs": outputs,
        }))?;
        self.store.record_release(ReleaseRecord {
            document: document.to_string(),
            revision: revision.to_string(),
            document_digest: rec.document_digest,
            approver: approver.to_string(),
            released_at: crate::store::now_utc(),
            generator,
            outputs,
            manifest_digest,
        })
    }

    /// The revisions that led to the head, newest first, with the operations
    /// that produced each one.
    pub fn history(&self, document: &str) -> Res<Value> {
        let mut entries = Vec::new();
        let mut next = Some(self.store.head(document)?);
        let mut truncated = false;
        while let Some(id) = next {
            if entries.len() == limits::HISTORY_ENTRIES_MAX {
                truncated = true;
                break;
            }
            let rec = self.store.revision(document, &id)?;
            entries.push(json!({
                "revision": rec.id, "parent": rec.parent, "committed_at": rec.committed_at,
                "document_digest": rec.document_digest, "candidate_digest": rec.candidate_digest,
                "operations": rec.operations,
                "released": self.store.release(document, &rec.id)?.is_some(),
            }));
            next = rec.parent;
        }
        Ok(json!({ "document": document, "revisions": entries, "truncated": truncated }))
    }
}

/// A generated file, validated but not yet published.
struct Artifact {
    extension: &'static str,
    format_version: Vec<String>,
    validation: StepValidation,
    bytes: Vec<u8>,
}

/// The top-view SVG and the mesh OBJ a reviewer opens for a candidate.
fn review_files(
    c: &Candidate,
    digest: &str,
    holes: &[MeasuredHole],
    checks: &[CheckResult],
    resp: &GeomResponse,
) -> (String, String) {
    let profile = profile_of(&c.ev);
    let segs: Vec<[[f64; 2]; 2]> =
        profile.iter().zip(profile.iter().cycle().skip(1)).map(|(p, q)| [*p, *q]).collect();
    let base_holes: Vec<([f64; 2], f64)> =
        c.base_ev.holes.values().flat_map(|s| s.centers.iter().map(|p| (*p, s.diameter))).collect();
    let mut notes: Vec<String> = c
        .changes
        .parameters
        .iter()
        .map(|p| format!("{}: {} -> {} {}", p.id, p.from, p.to, p.unit))
        .collect();
    notes.extend(
        checks.iter().map(|k| {
            format!("{} {}: {}", if k.passed { "PASS" } else { "FAIL" }, k.kind, k.message)
        }),
    );
    let short: String = digest.chars().take(12).collect();
    let title = format!("{} {} -> candidate {short} (dashed: base)", c.tx.document, c.base.id);
    let svg = review::svg(&review::TopView {
        title: &title,
        base_profile: &profile_of(c.base_ev),
        base_holes: &base_holes,
        profile: &segs,
        holes,
        notes: &notes,
    });
    (svg, review::obj(&resp.mesh))
}

/// What the engine supports, for `inspect` and `schema`.
pub fn supported() -> Value {
    json!({
        "operations": OPERATIONS, "checks": CHECKS, "units": units::LENGTH_UNITS,
        "export_formats": EXPORT_FORMATS, "failure_codes": FailureCode::ALL,
        "limits": limits::advertised(),
    })
}

/// Operations the engine can ask a geometry worker for.
pub fn required_geometry_ops() -> &'static [&'static str] {
    GEOM_OPS
}
