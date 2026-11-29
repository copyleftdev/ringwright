//! Face references, resolved against the kernel's own operation history.
//!
//! An annotation names faces by the feature that created them, the output role
//! under that feature, a selection rule and an expected cardinality. After a
//! rebuild the geometry worker reports where every face of the result came
//! from, and the reference is resolved against that report. Nothing here
//! guesses: a count the consumer did not ask for is a failure that lists the
//! candidates, never a silent reassignment.

use crate::doc::Reference;
use crate::doc::{Annotation, Document, Select};
use crate::eval::NEAREST_TIE;
use crate::geom_api::{FaceInfo, GeomResponse, CAP_FACE_HISTORY};
use crate::schema::{Failure, FailureCode, Res};
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize)]
pub struct ResolvedAnnotation {
    pub annotation: String,
    pub kind: String,
    pub producer: String,
    pub role: String,
    pub faces: Vec<FaceInfo>,
}

/// Who is asking for faces: a short id for messages, a fuller label for the
/// final diagnosis, and what to put in the failure's details.
pub struct Consumer<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub details: Value,
}

fn resolve(doc: &Document, a: &Annotation, faces: &[FaceInfo]) -> Res<ResolvedAnnotation> {
    let label = format!("{} ({})", a.id, a.kind);
    let who = Consumer {
        id: &a.id,
        label: &label,
        details: json!({ "annotation": { "id": a.id, "kind": a.kind } }),
    };
    Ok(ResolvedAnnotation {
        annotation: a.id.clone(),
        kind: a.kind.clone(),
        producer: a.face.feature.clone(),
        role: a.face.role.clone(),
        faces: faces_of(doc, &who, &a.face, faces)?,
    })
}

/// The faces a reference means on a rebuilt body, or why it means none or
/// too many. Used by annotations and by checks that measure between faces.
pub fn faces_of(
    doc: &Document,
    who: &Consumer,
    r: &Reference,
    faces: &[FaceInfo],
) -> Res<Vec<FaceInfo>> {
    let mut ctx = who.details.clone();
    ctx["producer"] = json!(r.feature);
    ctx["role"] = json!(r.role);
    ctx["select"] = json!(r.select);
    ctx["expected"] = json!(r.expect);
    let producer = doc.feature(&r.feature).ok_or_else(|| {
        Failure::new(
            FailureCode::MissingReference,
            format!("{}: producing feature {:?} does not exist", who.id, r.feature),
        )
        .with(ctx.clone())
    })?;
    let roles = producer.def.face_roles();
    if !roles.contains(&r.role.as_str()) {
        let mut d = ctx.clone();
        d["face_roles"] = json!(roles);
        return Err(Failure::new(
            FailureCode::MissingReference,
            format!(
                "{}: a {} feature has no face role {:?}",
                who.id,
                producer.def.type_name(),
                r.role
            ),
        )
        .with(d));
    }
    let of_role = || faces.iter().filter(|f| f.feature == r.feature && f.role == r.role);
    let distance = |f: &FaceInfo, at: &[f64; 3]| {
        f.centroid.iter().zip(at).map(|(c, a)| (c - a) * (c - a)).sum::<f64>().sqrt()
    };
    let found: Vec<FaceInfo> = match &r.select {
        Select::All => of_role().cloned().collect(),
        Select::Index(i) => of_role().filter(|f| f.index as usize == *i).cloned().collect(),
        Select::Nearest(at) => {
            let least = of_role().map(|f| distance(f, at)).fold(f64::INFINITY, f64::min);
            of_role().filter(|f| distance(f, at) <= least + NEAREST_TIE).cloned().collect()
        }
    };
    if r.expect.admits(found.len()) {
        return Ok(found);
    }
    let mut d = ctx;
    d["found"] = json!(found.len());
    d["candidates"] = json!(found);
    let (code, what) = if found.len() > r.expect.least() {
        (FailureCode::AmbiguousReference, "is now ambiguous")
    } else {
        (FailureCode::MissingReference, "no longer resolves")
    };
    Err(Failure::new(
        code,
        format!(
            "{} {what}: {}/{} matches {} face(s), expected {}",
            who.label,
            r.feature,
            r.role,
            found.len(),
            r.expect.least()
        ),
    )
    .with(d))
}

/// Resolves every annotation of the document against a rebuilt body.
pub fn resolve_annotations(doc: &Document, resp: &GeomResponse) -> Res<Vec<ResolvedAnnotation>> {
    if doc.annotations.is_empty() {
        return Ok(vec![]);
    }
    let Some(faces) = &resp.face_provenance else {
        return Err(Failure::new(
            FailureCode::UnsupportedOperation,
            format!(
                "backend {} does not report face history, so face references cannot be validated",
                resp.backend.name
            ),
        )
        .with(json!({
            "backend": resp.backend.name, "missing_capability": CAP_FACE_HISTORY,
            "annotations": doc.annotations.iter().map(|a| &a.id).collect::<Vec<_>>(),
        })));
    };
    doc.annotations.iter().map(|a| resolve(doc, a, faces)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::relief;
    use crate::geom_api::BackendInfo;

    fn face(feature: &str, role: &str, x: f64) -> FaceInfo {
        FaceInfo {
            feature: feature.into(),
            role: role.into(),
            index: 0,
            surface: "plane".into(),
            area: 1.0,
            centroid: [x, 0.0, 8.0],
            normal: Some([0.0, 0.0, 1.0]),
            axis_point: None,
            axis_dir: None,
            radius: None,
        }
    }

    fn resp(faces: Option<Vec<FaceInfo>>) -> GeomResponse {
        GeomResponse {
            backend: BackendInfo {
                name: "t".into(),
                version: "0".into(),
                supported_ops: vec![],
                supported_features: vec![],
                capabilities: vec![],
            },
            solids: 1,
            kernel_valid: true,
            faces: 0,
            face_provenance: faces,
            face_triangles: None,
            kernel_volume: None,
            kernel: None,
            edges: vec![],
            mesh: Default::default(),
            step: None,
            diagnostics: vec![],
            resources: None,
            views: Vec::new(),
        }
    }

    #[test]
    fn one_face_resolves_two_are_ambiguous_none_is_missing() {
        let doc = relief();
        let one = resolve_annotations(
            &doc,
            &resp(Some(vec![
                face("plate.extrude", "end_cap", 0.0),
                face("plate.relief", "floor", 0.0),
            ])),
        )
        .unwrap();
        assert_eq!(one.len(), 2);
        assert!(one.iter().all(|a| a.faces.len() == 1));

        let split =
            vec![face("plate.extrude", "end_cap", -30.0), face("plate.extrude", "end_cap", 30.0)];
        let err = resolve_annotations(&doc, &resp(Some(split))).unwrap_err();
        assert_eq!(err.code, FailureCode::AmbiguousReference);
        assert_eq!(err.details["annotation"]["id"], "mount.datum");
        assert_eq!(err.details["producer"], "plate.extrude");
        assert_eq!(err.details["candidates"].as_array().unwrap().len(), 2);

        let err = resolve_annotations(&doc, &resp(Some(vec![face("plate.relief", "floor", 0.0)])))
            .unwrap_err();
        assert_eq!(err.code, FailureCode::MissingReference);
        assert_eq!(err.details["annotation"]["id"], "coating.top");
    }

    #[test]
    fn a_backend_without_face_history_is_refused_not_trusted() {
        let err = resolve_annotations(&relief(), &resp(None)).unwrap_err();
        assert_eq!(err.code, FailureCode::UnsupportedOperation);
        assert_eq!(err.details["missing_capability"], "face_history");
    }

    #[test]
    fn a_role_the_producer_cannot_have_is_missing() {
        let mut doc = relief();
        doc.annotations[0].face.role = "lid".into();
        let err = resolve_annotations(&doc, &resp(Some(vec![]))).unwrap_err();
        assert_eq!(err.code, FailureCode::MissingReference);
        assert_eq!(err.details["face_roles"], json!(["start_cap", "end_cap", "side"]));
    }
}
