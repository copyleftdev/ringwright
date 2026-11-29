//! Model Context Protocol adapter: `ringwright mcp` serves the same commands
//! as the CLI as MCP tools, over newline-delimited JSON-RPC on stdio.
//!
//! A tool call is translated into the argument list the CLI would have been
//! given and run through the same `execute`, so the two adapters cannot
//! drift apart: one command schema, one set of failure codes.

use crate::{execute, Args, Session};
use ringwright_core::limits::TRANSACTION_BYTES_MAX;
use serde_json::{json, Value};
use std::io::{BufRead, Read, Write};

/// Protocol revisions this server speaks, newest first.
const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
/// Longest request line accepted: a transaction plus its JSON-RPC envelope.
const LINE_BYTES_MAX: usize = TRANSACTION_BYTES_MAX + 4096;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// How one tool argument reaches the command.
enum Slot {
    /// A bare argument, in the order listed.
    Positional,
    /// `--flag value`.
    Flag(&'static str),
    /// The whole transaction object, passed as the command's input.
    Transaction,
}

struct Param {
    name: &'static str,
    slot: Slot,
    required: bool,
    kind: &'static str,
    about: &'static str,
}

struct Tool {
    name: &'static str,
    command: &'static str,
    about: &'static str,
    params: &'static [Param],
}

const fn param(
    name: &'static str,
    slot: Slot,
    required: bool,
    kind: &'static str,
    about: &'static str,
) -> Param {
    Param { name, slot, required, kind, about }
}

const DOCUMENT: Param =
    param("document", Slot::Flag("--document"), true, "string", "Document name");
const DOCUMENT_BARE: Param = param("document", Slot::Positional, true, "string", "Document name");
const REVISION: Param =
    param("revision", Slot::Flag("--revision"), true, "string", "Revision id, such as r18");
const FIXTURE: Param = param("fixture", Slot::Positional, true, "string", "Fixture name");
const NAME: Param = param("name", Slot::Positional, true, "string", "Name of the new document");
const UNIT: Param = param("unit", Slot::Flag("--unit"), false, "string", "Length unit, default mm");
const FIRST_REVISION: Param =
    param("revision", Slot::Flag("--revision"), false, "integer", "Number of the first revision");
const TRANSACTION: Param =
    param("transaction", Slot::Transaction, true, "object", "A transaction; see the schema tool");
const ASSEMBLY: Param =
    param("assembly", Slot::Transaction, true, "object", "An assembly; see the schema tool");
const CANDIDATE: Param =
    param("candidate", Slot::Flag("--candidate"), true, "string", "Candidate digest from dry_run");
const BASE: Param =
    param("base", Slot::Flag("--base"), true, "string", "Revision the candidate was evaluated on");
const KEY: Param = param("key", Slot::Flag("--key"), true, "string", "Idempotency key");
const FORMAT: Param = param("format", Slot::Flag("--format"), false, "string", "step or mesh");
const APPROVER: Param =
    param("approver", Slot::Flag("--approver"), true, "string", "Who approved the release");

const VIEW_REVISION: Param =
    param("revision", Slot::Flag("--revision"), false, "string", "Revision to show; default head");
const VIEW_CANDIDATE: Param = param(
    "candidate",
    Slot::Flag("--candidate"),
    false,
    "string",
    "Candidate digest from dry_run, to see an edit before committing it",
);
const IMAGE: Param = param(
    "image",
    Slot::Flag("--image"),
    false,
    "string",
    "Path of a PNG file to draw to; no window is opened",
);
const OUT: Param = param(
    "out",
    Slot::Flag("--out"),
    true,
    "string",
    "Path of the drawing to write: .svg, .pdf or .dxf",
);
const VIEWS: Param = param(
    "views",
    Slot::Flag("--views"),
    false,
    "string",
    "Comma-separated: front, top, right, left, back, bottom, iso; default front,top,right,iso",
);
const SHEET: Param =
    param("sheet", Slot::Flag("--sheet"), false, "string", "A4, A3 (default), A2 or A1");
const SCALE: Param = param(
    "scale",
    Slot::Flag("--scale"),
    false,
    "string",
    "Sheet to model, such as 2:1 or 1:5; default the largest standard scale that fits",
);
const LOOK: Param =
    param("look", Slot::Flag("--look"), false, "string", "iso (default), front, top or right");

const fn tool(
    name: &'static str,
    command: &'static str,
    about: &'static str,
    params: &'static [Param],
) -> Tool {
    Tool { name, command, about, params }
}

const TOOLS: &[Tool] = &[
    tool("schema", "schema", "Operations, checks, units, formats, limits and failure codes.", &[]),
    tool("backends", "backends", "Geometry backends built into this server.", &[]),
    tool("create", "create", "Create an empty document to design in.", &[NAME, UNIT]),
    tool(
        "init",
        "init",
        "Create a built-in fixture: plate, relief, bracket or link.",
        &[FIXTURE, FIRST_REVISION],
    ),
    tool(
        "inspect",
        "inspect",
        "Current revision, editable parameters, dependencies, annotations and supported checks.",
        &[DOCUMENT_BARE],
    ),
    tool(
        "dry_run",
        "dry-run",
        "Evaluate a transaction as an isolated candidate. The document head does not advance.",
        &[TRANSACTION],
    ),
    tool(
        "commit",
        "commit",
        "Advance the head to a dry-run candidate, if its base still matches and its checks passed.",
        &[DOCUMENT, CANDIDATE, BASE, KEY],
    ),
    tool(
        "export",
        "export",
        "Export a committed revision and validate the file before publishing it.",
        &[DOCUMENT, REVISION, FORMAT],
    ),
    tool(
        "release",
        "release",
        "Generate every declared output of a revision and record the manifest atomically.",
        &[DOCUMENT, REVISION, APPROVER],
    ),
    tool(
        "view",
        "view",
        "Show the body: in a window that stays open and follows the document, or as a PNG file.",
        &[DOCUMENT, VIEW_REVISION, VIEW_CANDIDATE, IMAGE, LOOK],
    ),
    tool(
        "drawing",
        "drawing",
        "Project the body into standard views with hidden lines removed, dimension its overall \
         extents and write one drawing sheet as SVG, PDF or DXF.",
        &[DOCUMENT, OUT, VIEW_REVISION, VIEW_CANDIDATE, VIEWS, SHEET, SCALE],
    ),
    tool(
        "picked",
        "picked",
        "The face a person last clicked in the document's viewer, by the name a feature uses.",
        &[DOCUMENT_BARE],
    ),
    tool(
        "assemble",
        "assemble",
        "Put committed parts together and check them against each other: overlap and clearance.",
        &[ASSEMBLY, IMAGE, LOOK],
    ),
    tool(
        "history",
        "history",
        "Revisions back from the head, with the operations that produced each.",
        &[DOCUMENT_BARE],
    ),
];

fn describe(tool: &Tool) -> Value {
    let properties: serde_json::Map<String, Value> = tool
        .params
        .iter()
        .map(|p| (p.name.to_string(), json!({ "type": p.kind, "description": p.about })))
        .collect();
    let required: Vec<&str> = tool.params.iter().filter(|p| p.required).map(|p| p.name).collect();
    json!({
        "name": tool.name,
        "description": tool.about,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
    })
}

/// The CLI arguments and input a tool call stands for.
fn translate(tool: &Tool, arguments: &Value) -> Result<(Vec<String>, Option<String>), String> {
    let empty = serde_json::Map::new();
    let given = arguments.as_object().unwrap_or(&empty);
    if let Some(unknown) = given.keys().find(|k| !tool.params.iter().any(|p| p.name == k.as_str()))
    {
        return Err(format!("tool {} has no argument {unknown:?}", tool.name));
    }
    let (mut positional, mut flags, mut input) = (Vec::new(), Vec::new(), None);
    for p in tool.params {
        let Some(value) = given.get(p.name).filter(|v| !v.is_null()) else {
            if p.required {
                return Err(format!("tool {} needs argument {:?}", tool.name, p.name));
            }
            continue;
        };
        let text = match (&p.slot, value) {
            (Slot::Transaction, Value::Object(_)) => {
                input = Some(value.to_string());
                positional.push("-".to_string());
                continue;
            }
            (Slot::Transaction, _) => {
                return Err(format!("argument {:?} must be an object", p.name))
            }
            (_, Value::String(s)) => s.clone(),
            (_, Value::Number(n)) => n.to_string(),
            _ => return Err(format!("argument {:?} must be a string or a number", p.name)),
        };
        match p.slot {
            Slot::Flag(flag) => flags.extend([flag.to_string(), text]),
            _ => positional.push(text),
        }
    }
    positional.extend(flags);
    Ok((positional, input))
}

/// Runs one tool. Command failures are tool results with `isError`, so the
/// agent sees the failure code; only a malformed call is a protocol error.
fn call(session: &Session, params: &Value) -> Result<Value, (i64, String)> {
    let name = params["name"]
        .as_str()
        .ok_or((INVALID_PARAMS, "tools/call needs a tool name".to_string()))?;
    let tool = TOOLS
        .iter()
        .find(|t| t.name == name)
        .ok_or((INVALID_PARAMS, format!("unknown tool {name:?}")))?;
    let (rest, input) = translate(tool, &params["arguments"]).map_err(|m| (INVALID_PARAMS, m))?;
    let outcome = match execute(session, tool.command, &mut Args { rest }, input.as_deref()) {
        Ok((result, _)) => json!({ "ok": true, "result": result }),
        Err(failure) => json!({ "ok": false, "failure": failure }),
    };
    Ok(json!({
        "content": [{ "type": "text", "text": outcome.to_string() }],
        "structuredContent": outcome,
        "isError": outcome["ok"] == false,
    }))
}

/// The reply to one request, or `None` for a notification.
fn respond(session: &Session, request: &Value) -> Option<Value> {
    let id = request.get("id").filter(|id| !id.is_null())?.clone();
    let reply = match request["method"].as_str() {
        Some("initialize") => {
            let asked = request["params"]["protocolVersion"].as_str().unwrap_or("");
            let version =
                PROTOCOL_VERSIONS.iter().find(|v| **v == asked).unwrap_or(&PROTOCOL_VERSIONS[0]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "ringwright", "version": env!("CARGO_PKG_VERSION") },
            }))
        }
        Some("ping") => Ok(json!({})),
        Some("tools/list") => {
            Ok(json!({ "tools": TOOLS.iter().map(describe).collect::<Vec<_>>() }))
        }
        Some("tools/call") => call(session, &request["params"]),
        Some(other) => Err((METHOD_NOT_FOUND, format!("method {other:?} is not supported"))),
        None => Err((INVALID_REQUEST, "request has no method".to_string())),
    };
    Some(match reply {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => error(id, code, &message),
    })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Serves requests until stdin closes. Returns the process exit status.
pub fn serve(session: &Session) -> i32 {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut out = std::io::stdout();
    let cap = u64::try_from(LINE_BYTES_MAX).unwrap_or(u64::MAX).saturating_add(1);
    loop {
        let mut line = String::new();
        match input.by_ref().take(cap).read_line(&mut line) {
            Ok(0) => return 0,
            Ok(_) => {}
            Err(e) => {
                eprintln!("ringwright mcp: cannot read a request: {e}");
                return 1;
            }
        }
        if line.trim().is_empty() {
            continue;
        }
        let reply = if line.len() > LINE_BYTES_MAX {
            // The rest of an oversized line cannot be told from the next request.
            let limit = format!("request line is longer than {LINE_BYTES_MAX} bytes");
            let sent = writeln!(out, "{}", error(Value::Null, INVALID_REQUEST, &limit));
            return i32::from(sent.is_err()) + 1;
        } else {
            match serde_json::from_str::<Value>(&line) {
                Ok(request) => respond(session, &request),
                Err(e) => Some(error(Value::Null, PARSE_ERROR, &e.to_string())),
            }
        };
        if let Some(reply) = reply {
            if writeln!(out, "{reply}").and_then(|()| out.flush()).is_err() {
                return 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str) -> &'static Tool {
        TOOLS.iter().find(|t| t.name == name).unwrap()
    }

    #[test]
    fn a_tool_call_becomes_the_cli_arguments() {
        let (rest, input) = translate(
            named("commit"),
            &json!({ "key": "k", "document": "plate", "candidate": "c", "base": "r1" }),
        )
        .unwrap();
        assert_eq!(rest, ["--document", "plate", "--candidate", "c", "--base", "r1", "--key", "k"]);
        assert!(input.is_none());
        let (rest, _) =
            translate(named("init"), &json!({ "fixture": "plate", "revision": 17 })).unwrap();
        assert_eq!(rest, ["plate", "--revision", "17"]);
        let (rest, input) =
            translate(named("dry_run"), &json!({ "transaction": { "a": 1 } })).unwrap();
        assert_eq!((rest, input.as_deref()), (vec!["-".to_string()], Some("{\"a\":1}")));
    }

    #[test]
    fn missing_unknown_and_mistyped_arguments_are_refused() {
        assert!(translate(named("commit"), &json!({ "document": "plate" }))
            .unwrap_err()
            .contains("needs argument"));
        assert!(translate(named("inspect"), &json!({ "document": "p", "extra": 1 }))
            .unwrap_err()
            .contains("no argument"));
        assert!(translate(named("inspect"), &json!({ "document": ["p"] })).is_err());
        assert!(translate(named("dry_run"), &json!({ "transaction": "text" })).is_err());
        assert!(translate(named("schema"), &Value::Null).is_ok());
    }

    #[test]
    fn every_tool_has_a_well_formed_schema() {
        for t in TOOLS {
            let d = describe(t);
            assert_eq!(d["inputSchema"]["type"], "object");
            for r in d["inputSchema"]["required"].as_array().unwrap() {
                assert!(d["inputSchema"]["properties"].get(r.as_str().unwrap()).is_some());
            }
        }
    }
}
