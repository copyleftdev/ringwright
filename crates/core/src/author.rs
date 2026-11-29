//! Authoring operations: the edits that give a document its structure.
//!
//! A design is built the same way it is edited: operations in a transaction,
//! evaluated as an isolated candidate, committed only if the base still
//! matches. Each operation here changes the document's data and nothing
//! else; whether the result rebuilds is the evaluator's question.

use crate::doc::{Annotation, Document, Feature, Output, Parameter, Reference};
use crate::schema::{Failure, FailureCode, Operation, Res};
use crate::units;
use serde_json::json;

fn exists(kind: &str, id: &str) -> Failure {
    Failure::new(FailureCode::AlreadyExists, format!("{kind} {id:?} already exists"))
        .with(json!({ "kind": kind, "id": id }))
}

fn unknown(kind: &str, id: &str, known: Vec<&String>) -> Failure {
    Failure::new(FailureCode::UnknownReference, format!("unknown {kind} {id:?}"))
        .with(json!({ "kind": kind, "id": id, "known": known }))
}

fn add_parameter(doc: &mut Document, id: &str, parameter: &Parameter) -> Res<String> {
    if doc.parameters.contains_key(id) {
        return Err(exists("parameter", id));
    }
    if !units::parameter_unit_ok(&parameter.unit, &doc.unit) {
        return Err(Failure::new(
            FailureCode::UnitMismatch,
            format!(
                "parameter {id:?}: {:?} is not a length unit, \"deg\" or \"count\"",
                parameter.unit
            ),
        )
        .with(
            json!({ "parameter": id, "unit": parameter.unit, "supported": units::LENGTH_UNITS }),
        ));
    }
    if parameter.value.is_some() == parameter.expr.is_some() {
        return Err(Failure::new(
            FailureCode::MalformedRequest,
            format!("parameter {id:?} must have exactly one of value and expr"),
        ));
    }
    doc.parameters.insert(id.to_string(), parameter.clone());
    Ok(format!("added parameter {id}"))
}

fn remove_parameter(doc: &mut Document, id: &str) -> Res<String> {
    match doc.parameters.remove(id) {
        Some(_) => Ok(format!("removed parameter {id}")),
        None => {
            Err(Failure::new(FailureCode::UnknownParameter, format!("unknown parameter {id:?}"))
                .with(
                    json!({ "parameter": id, "known": doc.parameters.keys().collect::<Vec<_>>() }),
                ))
        }
    }
}

fn add_feature(doc: &mut Document, feature: &Feature) -> Res<String> {
    if doc.feature(&feature.id).is_some() {
        return Err(exists("feature", &feature.id));
    }
    doc.features.push(feature.clone());
    Ok(format!("added {} feature {}", feature.def.type_name(), feature.id))
}

fn replace_feature(doc: &mut Document, feature: &Feature) -> Res<String> {
    let known: Vec<String> = doc.features.iter().map(|f| f.id.clone()).collect();
    let Some(slot) = doc.features.iter_mut().find(|f| f.id == feature.id) else {
        return Err(unknown("feature", &feature.id, known.iter().collect()));
    };
    *slot = feature.clone();
    Ok(format!("replaced {} feature {}", feature.def.type_name(), feature.id))
}

fn remove_feature(doc: &mut Document, id: &str) -> Res<String> {
    let Some(at) = doc.features.iter().position(|f| f.id == id) else {
        return Err(unknown("feature", id, doc.features.iter().map(|f| &f.id).collect()));
    };
    doc.features.remove(at);
    Ok(format!("removed feature {id}"))
}

fn set_name(doc: &mut Document, name: &str, reference: &Reference) -> String {
    let verb = if doc.names.insert(name.to_string(), reference.clone()).is_some() {
        "repointed"
    } else {
        "added"
    };
    format!("{verb} name {name}")
}

fn remove_name(doc: &mut Document, name: &str) -> Res<String> {
    match doc.names.remove(name) {
        Some(_) => Ok(format!("removed name {name}")),
        None => Err(unknown("name", name, doc.names.keys().collect())),
    }
}

fn add_output(doc: &mut Document, output: &Output) -> Res<String> {
    if doc.outputs.iter().any(|o| o.id == output.id) {
        return Err(exists("output", &output.id));
    }
    doc.outputs.push(output.clone());
    Ok(format!("added output {}", output.id))
}

fn remove_output(doc: &mut Document, id: &str) -> Res<String> {
    let Some(at) = doc.outputs.iter().position(|o| o.id == id) else {
        return Err(unknown("output", id, doc.outputs.iter().map(|o| &o.id).collect()));
    };
    doc.outputs.remove(at);
    Ok(format!("removed output {id}"))
}

fn add_annotation(doc: &mut Document, annotation: &Annotation) -> Res<String> {
    if doc.annotations.iter().any(|a| a.id == annotation.id) {
        return Err(exists("annotation", &annotation.id));
    }
    doc.annotations.push(annotation.clone());
    Ok(format!("added annotation {}", annotation.id))
}

fn remove_annotation(doc: &mut Document, id: &str) -> Res<String> {
    let Some(at) = doc.annotations.iter().position(|a| a.id == id) else {
        return Err(unknown("annotation", id, doc.annotations.iter().map(|a| &a.id).collect()));
    };
    doc.annotations.remove(at);
    Ok(format!("removed annotation {id}"))
}

/// Applies an operation that changes the document's structure. Returns one
/// line saying what it did, or `None` for an operation that is not structural.
pub fn apply(doc: &mut Document, op: &Operation) -> Res<Option<String>> {
    Ok(Some(match op {
        Operation::SetParameter { .. } | Operation::RepairReference { .. } => return Ok(None),
        Operation::AddParameter { id, parameter } => add_parameter(doc, id, parameter)?,
        Operation::RemoveParameter { id } => remove_parameter(doc, id)?,
        Operation::AddFeature { feature } => add_feature(doc, feature)?,
        Operation::ReplaceFeature { feature } => replace_feature(doc, feature)?,
        Operation::RemoveFeature { id } => remove_feature(doc, id)?,
        Operation::SetName { name, reference } => set_name(doc, name, reference),
        Operation::RemoveName { name } => remove_name(doc, name)?,
        Operation::AddOutput { output } => add_output(doc, output)?,
        Operation::RemoveOutput { id } => remove_output(doc, id)?,
        Operation::AddAnnotation { annotation } => add_annotation(doc, annotation)?,
        Operation::RemoveAnnotation { id } => remove_annotation(doc, id)?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Document;
    use crate::eval::evaluate;
    use crate::fixtures::plate;

    /// The operations that build a document from an empty one.
    fn script(target: &Document) -> Vec<Operation> {
        let mut ops = Vec::new();
        for (id, parameter) in &target.parameters {
            ops.push(Operation::AddParameter { id: id.clone(), parameter: parameter.clone() });
        }
        ops.extend(target.features.iter().map(|f| Operation::AddFeature { feature: f.clone() }));
        for (name, reference) in &target.names {
            ops.push(Operation::SetName { name: name.clone(), reference: reference.clone() });
        }
        ops.extend(target.outputs.iter().map(|o| Operation::AddOutput { output: o.clone() }));
        ops
    }

    #[test]
    fn a_document_built_by_operations_is_the_document() {
        let target = plate();
        let mut doc = Document::empty("plate", "mm");
        for op in script(&target) {
            assert!(apply(&mut doc, &op).unwrap().is_some());
        }
        assert_eq!(doc, target);
        // And the operations survive the wire.
        let wire = serde_json::to_string(&script(&target)).unwrap();
        let back: Vec<Operation> = serde_json::from_str(&wire).unwrap();
        let mut again = Document::empty("plate", "mm");
        for op in back {
            apply(&mut again, &op).unwrap();
        }
        assert_eq!(again, target);
    }

    #[test]
    fn duplicates_and_unknown_things_are_refused() {
        let mut doc = plate();
        let code = |doc: &mut Document, op: Operation| apply(doc, &op).unwrap_err().code;
        let feature = doc.features[0].clone();
        assert_eq!(code(&mut doc, Operation::AddFeature { feature }), FailureCode::AlreadyExists);
        assert_eq!(
            code(&mut doc, Operation::RemoveFeature { id: "nope".into() }),
            FailureCode::UnknownReference
        );
        assert_eq!(
            code(&mut doc, Operation::RemoveParameter { id: "nope".into() }),
            FailureCode::UnknownParameter
        );
        let mut furlongs = doc.parameters["plate.width"].clone();
        furlongs.unit = "furlong".into();
        let op = Operation::AddParameter { id: "x".into(), parameter: furlongs };
        assert_eq!(code(&mut doc, op), FailureCode::UnitMismatch);
        assert_eq!(doc, plate(), "a refused operation changes nothing");
    }

    #[test]
    fn removing_what_something_depends_on_fails_at_rebuild() {
        let mut doc = plate();
        apply(&mut doc, &Operation::RemoveFeature { id: "plate.extrude".into() }).unwrap();
        assert_eq!(evaluate(&doc).unwrap_err().code, FailureCode::MissingReference);
        let mut doc = plate();
        apply(&mut doc, &Operation::RemoveParameter { id: "plate.thickness".into() }).unwrap();
        assert_eq!(evaluate(&doc).unwrap_err().code, FailureCode::InvalidValue);
    }
}
