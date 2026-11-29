//! The MCP adapter, driven over stdio the way an agent host drives it.
// Test code: a failed unwrap is a failed test, and a scenario reads best in one piece.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::too_many_lines)]

use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ringwright");

/// Sends the lines to a fresh server and returns its replies keyed by id.
fn converse(store: &std::path::Path, lines: &[String]) -> Vec<Value> {
    let mut child = Command::new(BIN)
        .args(["--store", store.to_str().unwrap(), "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for line in lines {
        writeln!(stdin, "{line}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "server exit: {:?}", out.status);
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn request(id: u64, method: &str, params: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
}

fn call(id: u64, tool: &str, arguments: Value) -> String {
    request(id, "tools/call", json!({ "name": tool, "arguments": arguments }))
}

/// The structured result of the reply with this id.
fn outcome(replies: &[Value], id: u64) -> &Value {
    let reply = replies.iter().find(|r| r["id"] == id).unwrap_or_else(|| panic!("no reply {id}"));
    let result = &reply["result"];
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(&text, &result["structuredContent"], "text and structured content agree");
    assert_eq!(result["isError"], json!(text["ok"] == false));
    &result["structuredContent"]
}

#[test]
fn an_agent_can_run_the_rfc_transaction_over_mcp() {
    let store = std::env::temp_dir().join(format!("ringwright-mcp-{}", std::process::id()));
    if store.exists() {
        std::fs::remove_dir_all(&store).unwrap();
    }
    let transaction = json!({
        "schema_version": 1, "document": "plate", "base_revision": "r17",
        "operations": [{ "op": "set_parameter", "id": "plate.width", "value": 120, "unit": "mm" }],
        "checks": [
            { "kind": "valid_solid", "body": "plate.body" },
            { "kind": "min_hole_edge_clearance", "pattern": "plate.holes",
              "boundary": "plate.outer_profile", "at_least": 5, "unit": "mm" },
        ],
    });
    let first = converse(
        &store,
        &[
            request(
                1,
                "initialize",
                json!({
                    "protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": { "name": "t", "version": "0" },
                }),
            ),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
            request(2, "tools/list", json!({})),
            call(3, "init", json!({ "fixture": "plate", "revision": 17 })),
            call(4, "inspect", json!({ "document": "plate" })),
            call(5, "dry_run", json!({ "transaction": transaction })),
        ],
    );
    assert_eq!(first.len(), 5, "a notification gets no reply: {first:#?}");
    assert_eq!(first[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(first[0]["result"]["serverInfo"]["name"], "ringwright");
    let tools: Vec<&str> = first[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        tools,
        [
            "schema", "backends", "create", "init", "inspect", "dry_run", "commit", "export",
            "release", "view", "drawing", "picked", "assemble", "history"
        ]
    );
    assert_eq!(outcome(&first, 4)["result"]["revision"], "r17");
    let report = &outcome(&first, 5)["result"];
    assert_eq!(report["checks_passed"], true);
    let clearance = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["kind"] == "min_hole_edge_clearance")
        .unwrap();
    assert!((clearance["evidence"]["measured"].as_f64().unwrap() - 7.0).abs() < 1e-6);
    let digest = report["candidate_digest"].as_str().unwrap();

    // A second session: the server keeps no state of its own between runs.
    let second = converse(
        &store,
        &[
            call(
                1,
                "commit",
                json!({ "document": "plate", "candidate": digest, "base": "r17", "key": "k" }),
            ),
            call(
                2,
                "commit",
                json!({ "document": "plate", "candidate": digest, "base": "r17", "key": "k" }),
            ),
            call(
                3,
                "release",
                json!({ "document": "plate", "revision": "r18", "approver": "pat" }),
            ),
            call(4, "history", json!({ "document": "plate" })),
            // A command failure is a tool result the agent can read...
            call(
                5,
                "commit",
                json!({ "document": "plate", "candidate": digest, "base": "r17", "key": "other" }),
            ),
            // ...while a malformed call is a protocol error.
            call(6, "commit", json!({ "document": "plate" })),
            call(7, "teleport", json!({})),
            request(8, "resources/list", json!({})),
            "{ not json".to_string(),
            request(9, "ping", json!({})),
        ],
    );
    assert_eq!(outcome(&second, 1)["result"]["revision"], "r18");
    assert_eq!(
        outcome(&second, 2),
        outcome(&second, 1),
        "an identical retry returns the original receipt"
    );
    assert_eq!(outcome(&second, 3)["result"]["outputs"].as_array().unwrap().len(), 2);
    assert_eq!(outcome(&second, 4)["result"]["revisions"][0]["released"], true);
    assert_eq!(outcome(&second, 5)["failure"]["code"], "STALE_REVISION");
    let error = |id: u64| second.iter().find(|r| r["id"] == id).unwrap()["error"]["code"].as_i64();
    assert_eq!((error(6), error(7), error(8)), (Some(-32602), Some(-32602), Some(-32601)));
    assert!(second.iter().any(|r| r["id"].is_null() && r["error"]["code"] == -32700));
    assert_eq!(second.iter().find(|r| r["id"] == 9).unwrap()["result"], json!({}));
    std::fs::remove_dir_all(&store).unwrap();
}
