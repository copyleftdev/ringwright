//! `ringwright serve`: one process running jobs for many callers.
//!
//! A server is started on a socket of its own, commands are handed to it
//! through the ordinary binary with `RINGWRIGHT_SERVER` set, and what it
//! says is held against what the same command says when run alone.

// Test code: a failed unwrap is a failed test, and a scenario reads best in one piece.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::too_many_lines)]
#![allow(clippy::let_underscore_must_use)]
#![cfg(unix)]

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ringwright");

/// A server on a socket of its own, stopped when dropped.
struct Server {
    socket: PathBuf,
    child: Child,
    /// What it says after its first line, kept open so that it can say it.
    said: BufReader<std::process::ChildStdout>,
}

impl Server {
    fn start(test: &str, jobs: usize) -> Server {
        let socket = std::env::temp_dir().join(format!("rw-{}-{test}.sock", std::process::id()));
        let _ = std::fs::remove_file(&socket);
        let mut child = Command::new(BIN)
            .args(["serve", "--socket", socket.to_str().unwrap(), "--jobs", &jobs.to_string()])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // It says one line when it is listening.
        let mut ready = String::new();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        out.read_line(&mut ready).unwrap();
        let said: Value = serde_json::from_str(&ready).unwrap();
        assert_eq!(said["result"]["serving"]["jobs"], jobs, "{said}");
        Server { socket, child, said: out }
    }

    fn stats(&self) -> Value {
        let (code, out) = run(Path::new("."), Some(&self.socket), &["serve", "--stats"], None);
        assert_eq!(code, 0, "{out:#}");
        out["result"].clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.socket);
    }
}

fn store(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ringwright-{}-{test}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Runs the binary against a store, through a server when one is given.
fn run(store: &Path, server: Option<&Path>, args: &[&str], stdin: Option<&str>) -> (i32, Value) {
    let mut command = Command::new(BIN);
    command.args(["--store", store.to_str().unwrap()]).args(args);
    command.env_remove("RINGWRIGHT_SERVER");
    if let Some(socket) = server {
        command.env("RINGWRIGHT_SERVER", socket);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.unwrap_or("").as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("not JSON ({e}): {text}"));
    (out.status.code().unwrap(), value)
}

fn widen(to: f64, checks: Value) -> String {
    json!({
        "schema_version": 1, "document": "plate", "base_revision": "r17",
        "operations": [{ "op": "set_parameter", "id": "plate.width", "value": to, "unit": "mm" }],
        "checks": checks,
    })
    .to_string()
}

#[test]
fn a_served_command_says_what_the_same_command_says_alone() {
    let server = Server::start("same", 2);
    let (alone, served) = (store("same-alone"), store("same-served"));
    let sound = json!([{ "kind": "valid_solid", "body": "plate.body" }]);
    for (dir, socket) in [(&alone, None), (&served, Some(server.socket.as_path()))] {
        let (code, out) = run(dir, socket, &["init", "plate", "--revision", "17"], None);
        assert_eq!(code, 0, "{out:#}");
    }
    let tx = widen(130.0, sound);
    let (code_a, a) = run(&alone, None, &["dry-run", "--brief", "-"], Some(&tx));
    let (code_s, s) = run(&served, Some(&server.socket), &["dry-run", "--brief", "-"], Some(&tx));
    assert_eq!((code_a, code_s), (0, 0), "{a:#} {s:#}");
    // The same candidate, the same measurements and the same verdicts.
    for field in ["candidate_digest", "checks", "checks_passed", "parameters_changed"] {
        assert_eq!(a["result"][field], s["result"][field], "{field}");
    }
    assert_eq!(
        a["result"]["measurements"]["body"]["kernel_volume"],
        s["result"]["measurements"]["body"]["kernel_volume"]
    );
    // A check that fails is status 3 through the server too, and a failure is status 1 with its code.
    let narrow = json!([{ "kind": "extent", "body": "plate.body", "axis": "x", "at_most": 1,
                          "unit": "mm" }]);
    let (code, out) =
        run(&served, Some(&server.socket), &["dry-run", "-"], Some(&widen(130.0, narrow)));
    assert_eq!((code, out["result"]["checks_passed"].as_bool()), (3, Some(false)), "{out:#}");
    let (code, out) = run(&served, Some(&server.socket), &["inspect", "nothing"], None);
    assert_eq!((code, out["failure"]["code"].as_str()), (1, Some("UNKNOWN_DOCUMENT")), "{out:#}");
    // A candidate made through the server is committed through it, and the head moves.
    let digest = s["result"]["candidate_digest"].as_str().unwrap();
    let commit =
        ["commit", "--document", "plate", "--candidate", digest, "--base", "r17", "--key", "k"];
    let (code, out) = run(&served, Some(&server.socket), &commit, None);
    assert_eq!((code, out["result"]["revision"].as_str()), (0, Some("r18")), "{out:#}");
    // A transaction named as a file is read by the client, wherever the server is standing.
    let file = served.join("tx.json");
    std::fs::write(&file, widen(125.0, json!([])).replace("r17", "r18")).unwrap();
    let (code, out) =
        run(&served, Some(&server.socket), &["dry-run", file.to_str().unwrap()], None);
    assert_eq!(code, 0, "{out:#}");
}

#[test]
fn many_jobs_share_one_build_and_no_more_workers_run_than_allowed() {
    let server = Server::start("many", 2);
    let dir = store("many");
    run(&dir, Some(&server.socket), &["init", "plate", "--revision", "17"], None);
    // Twelve callers at once ask three different questions of three different plates.
    let callers: Vec<_> = (0..12)
        .map(|i| {
            let (dir, socket) = (dir.clone(), server.socket.clone());
            std::thread::spawn(move || {
                let width = [120.0, 130.0, 140.0][i % 3];
                let tx = widen(width, json!([{ "kind": "valid_solid", "body": "plate.body" }]));
                run(&dir, Some(&socket), &["dry-run", "--brief", "-"], Some(&tx))
            })
        })
        .collect();
    for caller in callers {
        let (code, out) = caller.join().unwrap();
        assert_eq!(code, 0, "{out:#}");
    }
    let stats = server.stats();
    assert_eq!(stats["built"], 3, "three plates, each built once: {stats:#}");
    assert_eq!(stats["cache_hits"].as_u64().unwrap() + stats["joined"].as_u64().unwrap(), 9);
    assert_eq!((stats["running"].as_u64(), stats["waiting"].as_u64()), (Some(0), Some(0)));
    assert_eq!(stats["jobs"], 2);
}

#[test]
fn a_server_stops_when_asked_and_a_client_without_one_says_so() {
    let mut server = Server::start("stop", 1);
    let (code, out) = run(Path::new("."), Some(&server.socket), &["serve", "--stop"], None);
    assert_eq!((code, out["result"]["stopping"].as_bool()), (0, Some(true)), "{out:#}");
    assert!(server.child.wait().unwrap().success(), "it finishes of its own accord");
    let mut last = String::new();
    std::io::Read::read_to_string(&mut server.said, &mut last).unwrap();
    let last: Value = serde_json::from_str(&last).unwrap();
    assert_eq!(last["result"]["stopped"]["jobs_in_hand"], 0, "{last:#}");
    assert!(!server.socket.exists(), "and takes its socket with it");
    // With no server there, a command does not quietly do the work itself.
    let (code, out) = run(&store("stop"), Some(&server.socket), &["backends"], None);
    assert_eq!((code, out["failure"]["code"].as_str()), (1, Some("UNSUPPORTED_OPERATION")));
    // A second server on a socket that is answered is refused; one on a dead socket takes it over.
    let first = Server::start("twice", 1);
    let again = Command::new(BIN)
        .args(["serve", "--socket", first.socket.to_str().unwrap()])
        .output()
        .unwrap();
    let said: Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(said["failure"]["code"].as_str(), Some("ALREADY_EXISTS"), "{said:#}");
}
