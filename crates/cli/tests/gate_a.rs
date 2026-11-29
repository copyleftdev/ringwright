//! Gate A acceptance suite (RFC 0001 sections 3 and 7).
//!
//! Every test drives the `ringwright` binary through its normal headless entry
//! point and runs once per geometry backend built into that binary.

// Test code: a failed unwrap is a failed test, and a scenario reads best in one piece.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::too_many_lines)]
#![allow(clippy::let_underscore_must_use)]

use ringwright_core::eval::evaluate;
use ringwright_core::fixtures;
use ringwright_core::oracle::{expected_from, validate_step};
use serde_json::{json, Value};
use std::f64::consts::PI;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ringwright");

/// The dry-run input exactly as printed in RFC 0001 section 3.
const RFC_TRANSACTION: &str = r#"{
  "schema_version": 1,
  "document": "plate",
  "base_revision": "r17",
  "operations": [
    {"op": "set_parameter", "id": "plate.width", "value": 120, "unit": "mm"}
  ],
  "checks": [
    {"kind": "valid_solid", "body": "plate.body"},
    {"kind": "min_hole_edge_clearance", "pattern": "plate.holes",
     "boundary": "plate.outer_profile", "at_least": 5, "unit": "mm"}
  ]
}"#;

struct Rig {
    store: PathBuf,
    backend: String,
}

impl Rig {
    /// A fresh store holding the plate fixture at r17.
    fn new(test: &str, backend: &str) -> Rig {
        Rig::with_fixture(test, backend, "plate", "17")
    }

    fn with_fixture(test: &str, backend: &str, fixture: &str, revision: &str) -> Rig {
        let store = std::env::temp_dir()
            .join(format!("ringwright-{}-{test}-{backend}", std::process::id()));
        let _ = std::fs::remove_dir_all(&store);
        let rig = Rig { store, backend: backend.to_string() };
        rig.ok(&["init", fixture, "--revision", revision], None);
        rig
    }

    fn run_with(
        &self,
        backend: &str,
        extra: &[&str],
        args: &[&str],
        stdin: Option<&str>,
    ) -> (i32, Value) {
        let mut child = Command::new(BIN)
            .args(["--store", self.store.to_str().unwrap(), "--backend", backend])
            .args(extra)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ringwright");
        child.stdin.take().unwrap().write_all(stdin.unwrap_or("").as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "non-JSON output ({e}): {}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out.status.code().unwrap_or(-1), v)
    }

    fn run(&self, args: &[&str], stdin: Option<&str>) -> (i32, Value) {
        self.run_with(&self.backend, &[], args, stdin)
    }

    fn ok(&self, args: &[&str], stdin: Option<&str>) -> Value {
        let (code, v) = self.run(args, stdin);
        assert!(v["ok"] == true, "[{}] {args:?} failed: {v:#}", self.backend);
        assert!(code == 0 || code == 3, "[{}] {args:?} exit {code}", self.backend);
        v["result"].clone()
    }

    fn fail(&self, args: &[&str], stdin: Option<&str>) -> Value {
        let (code, v) = self.run(args, stdin);
        assert!(v["ok"] == false && code == 1, "[{}] {args:?} should fail: {v:#}", self.backend);
        v["failure"].clone()
    }

    fn dry_run(&self, tx: &str) -> Value {
        self.ok(&["dry-run", "-"], Some(tx))
    }

    fn commit(&self, candidate: &str, base: &str, key: &str) -> (i32, Value) {
        self.run(
            &[
                "commit",
                "--document",
                "plate",
                "--candidate",
                candidate,
                "--base",
                base,
                "--key",
                key,
            ],
            None,
        )
    }

    fn head(&self) -> String {
        self.ok(&["inspect", "plate"], None)["revision"].as_str().unwrap().to_string()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.store);
        }
    }
}

fn backends() -> Vec<String> {
    let out = Command::new(BIN).arg("backends").output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let list: Vec<String> = v["result"]["backends"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap().to_string())
        .collect();
    assert!(!list.is_empty(), "binary has no geometry backend");
    list
}

fn tx(base: &str, ops: &[(&str, f64, &str)], checks: bool) -> String {
    let ops: Vec<Value> = ops
        .iter()
        .map(|(id, v, u)| json!({ "op": "set_parameter", "id": id, "value": v, "unit": u }))
        .collect();
    let checks = if checks {
        json!([
            { "kind": "valid_solid", "body": "plate.body" },
            {
                "kind": "min_hole_edge_clearance", "pattern": "plate.holes",
                "boundary": "plate.outer_profile", "at_least": 5, "unit": "mm",
            },
        ])
    } else {
        json!([])
    };
    json!({
        "schema_version": 1, "document": "plate", "base_revision": base,
        "operations": ops, "checks": checks,
    })
    .to_string()
}

fn digest(report: &Value) -> String {
    report["candidate_digest"].as_str().unwrap().to_string()
}

fn check<'a>(report: &'a Value, kind: &str) -> &'a Value {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["kind"] == kind)
        .unwrap_or_else(|| panic!("no {kind} check in {report:#}"))
}

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

fn plate_volume(w: f64, h: f64, t: f64, d: f64) -> f64 {
    w * h * t - 4.0 * PI * d * d / 4.0 * t
}

#[test]
fn rfc_section_3_transaction_end_to_end() {
    for b in backends() {
        let rig = Rig::new("rfc", &b);

        // 1. Inspect.
        let info = rig.ok(&["inspect", "plate"], None);
        assert_eq!(info["revision"], "r17");
        let width = info["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "plate.width")
            .unwrap();
        assert_eq!(
            (width["value"].as_f64(), width["editable"].as_bool(), width["unit"].as_str()),
            (Some(100.0), Some(true), Some("mm"))
        );
        assert!(info["supported"]["checks"]
            .as_array()
            .unwrap()
            .contains(&json!("min_hole_edge_clearance")));
        assert_eq!(info["geometry_backend"]["name"], b.as_str());

        // 2. Dry-run, with the RFC's input verbatim.
        let rep = rig.dry_run(RFC_TRANSACTION);
        assert_eq!(rep["checks_passed"], true, "[{b}] {rep:#}");
        assert_eq!(rep["base_revision"], "r17");
        assert_eq!(
            rep["changed_features"],
            json!(["plate.sketch", "plate.extrude", "plate.holes"])
        );
        assert_eq!(rep["invalidated_outputs"], json!(["plate.step", "plate.review_mesh"]));
        assert_eq!(check(&rep, "valid_solid")["passed"], true);
        let ev = &check(&rep, "min_hole_edge_clearance")["evidence"];
        assert!(
            close(ev["measured"].as_f64().unwrap(), 7.0, 1e-6),
            "[{b}] minimum clearance is 7 mm: {ev:#}"
        );
        // Edges 0 and 2 run along the width (clearance in height: 7 mm);
        // edges 1 and 3 run along the height (clearance in width: 17 mm).
        let per_edge: Vec<f64> = ev["per_edge"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["clearance"].as_f64().unwrap())
            .collect();
        for (got, want) in per_edge.iter().zip([7.0, 17.0, 7.0, 17.0]) {
            assert!(close(*got, want, 1e-6), "[{b}] per-edge clearances {per_edge:?}");
        }
        for key in ["top_view", "mesh"] {
            assert!(std::path::Path::new(rep["review_geometry"][key].as_str().unwrap()).exists());
        }
        // The tessellated volume is within the chord error of the analytic one.
        let mesh_volume = rep["measurements"]["body"]["mesh"]["volume"].as_f64().unwrap();
        let chord_bound = 4.0 * (2.0 * PI * 3.0 * 8.0) * 0.01;
        assert!(
            close(mesh_volume, plate_volume(120.0, 60.0, 8.0, 6.0), chord_bound),
            "[{b}] mesh volume {mesh_volume}"
        );
        assert_eq!(rig.head(), "r17", "dry-run must not advance the head");

        // 3. Commit, idempotent retry, key reuse.
        let (code, first) = rig.commit(&digest(&rep), "r17", "key-1");
        assert_eq!(code, 0, "[{b}] {first:#}");
        assert_eq!(
            (first["result"]["revision"].as_str(), first["result"]["parent"].as_str()),
            (Some("r18"), Some("r17"))
        );
        let (_, retry) = rig.commit(&digest(&rep), "r17", "key-1");
        assert_eq!(retry, first, "an identical retry returns the original receipt");
        assert_eq!(rig.head(), "r18");
        let other = rig.dry_run(&tx("r18", &[("plate.width", 130.0, "mm")], true));
        let (code, conflict) = rig.commit(&digest(&other), "r18", "key-1");
        assert_eq!((code, conflict["failure"]["code"].as_str()), (1, Some("IDEMPOTENCY_CONFLICT")));
        assert_eq!(rig.head(), "r18");

        // 4. Export, validated by the second reader, then checked here against literals.
        let exp = rig.ok(&["export", "--document", "plate", "--revision", "r18"], None);
        assert_eq!(exp["validation"]["passed"], true, "[{b}] {exp:#}");
        assert_eq!(exp["units"], "mm");
        let text = std::fs::read_to_string(exp["path"].as_str().unwrap()).unwrap();
        assert_eq!(text.len() as u64, exp["bytes"].as_u64().unwrap());
        let step = ringwright_stepcheck::read(&text).unwrap();
        assert_eq!((step.length_unit.as_str(), step.solids), ("mm", 1));
        for (got, want) in
            step.bbox_min.iter().chain(&step.bbox_max).zip([-60.0, -30.0, 0.0, 60.0, 30.0, 8.0])
        {
            assert!(close(*got, want, 1e-6), "[{b}] bbox {:?} {:?}", step.bbox_min, step.bbox_max);
        }
        let want_volume = plate_volume(120.0, 60.0, 8.0, 6.0);
        assert!(
            close(step.volume, want_volume, 1e-6 * want_volume),
            "[{b}] STEP volume {} vs {want_volume}",
            step.volume
        );
        assert_eq!(step.holes.len(), 4);
        for (cx, cy) in [(-40.0, -20.0), (40.0, -20.0), (40.0, 20.0), (-40.0, 20.0)] {
            let h = step
                .holes
                .iter()
                .find(|h| close(h.axis_point[0], cx, 1e-6) && close(h.axis_point[1], cy, 1e-6));
            let h = h.unwrap_or_else(|| panic!("[{b}] no hole at ({cx}, {cy}): {:?}", step.holes));
            assert!(
                close(h.diameter, 6.0, 1e-6)
                    && close(h.length.unwrap(), 8.0, 1e-6)
                    && h.axis_dir[2].abs() > 1.0 - 1e-9
            );
        }

        // Exporting the same revision again from cold storage gives the same bytes.
        std::fs::remove_dir_all(rig.store.join("plate/artifacts")).unwrap();
        std::fs::create_dir_all(rig.store.join("plate/artifacts")).unwrap();
        let again = rig.ok(&["export", "--document", "plate", "--revision", "r18"], None);
        assert_eq!(again["output_digest"], exp["output_digest"], "[{b}] export is reproducible");
    }
}

#[test]
fn narrow_plate_fails_the_clearance_check_measured_from_the_rim() {
    for b in backends() {
        let rig = Rig::new("narrow", &b);
        let (code, v) =
            rig.run(&["dry-run", "-"], Some(&tx("r17", &[("plate.width", 94.0, "mm")], true)));
        assert_eq!(code, 3, "[{b}] a dry-run with failing checks exits 3: {v:#}");
        let rep = &v["result"];
        assert_eq!(rep["checks_passed"], false);
        let c = check(rep, "min_hole_edge_clearance");
        assert_eq!(c["passed"], false);
        // A checker measuring from the hole centre would report 7 mm and pass.
        assert!(close(c["evidence"]["measured"].as_f64().unwrap(), 4.0, 1e-6), "[{b}] {c:#}");
        let entities: Vec<&str> = c["evidence"]["entities"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e.as_str().unwrap())
            .collect();
        assert_eq!(entities.len(), 2);
        assert!(
            entities[0].starts_with("plate.holes[")
                && entities[1].starts_with("plate.outer_profile.edge["),
            "{entities:?}"
        );
        assert_eq!(check(rep, "valid_solid")["passed"], true);

        let (code, refused) = rig.commit(&digest(rep), "r17", "key-narrow");
        assert_eq!((code, refused["failure"]["code"].as_str()), (1, Some("CHECK_FAILED")));
        assert_eq!(rig.head(), "r17");
    }
}

#[test]
fn stale_and_racing_commits_cannot_lose_an_update() {
    for b in backends() {
        let rig = Rig::new("race", &b);
        let candidates: Vec<String> = (0..8)
            .map(|i| {
                digest(&rig.dry_run(&tx("r17", &[("plate.width", 110.0 + i as f64, "mm")], true)))
            })
            .collect();
        let results: Vec<(i32, Value)> = std::thread::scope(|s| {
            let handles: Vec<_> = candidates
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let rig = &rig;
                    s.spawn(move || rig.commit(c, "r17", &format!("race-{i}")))
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let winners: Vec<&(i32, Value)> = results.iter().filter(|(code, _)| *code == 0).collect();
        assert_eq!(winners.len(), 1, "[{b}] exactly one racing commit wins: {results:#?}");
        for (code, v) in &results {
            if *code != 0 {
                assert_eq!(v["failure"]["code"], "STALE_REVISION", "[{b}] {v:#}");
                assert_eq!(v["failure"]["details"]["head"], "r18");
            }
        }
        assert_eq!(rig.head(), "r18");
        // The head holds exactly the winner's document.
        let info = rig.ok(&["inspect", "plate"], None);
        assert_eq!(info["document_digest"], winners[0].1["result"]["document_digest"]);
        // A dry-run against the old base is diagnosed too.
        let stale =
            rig.fail(&["dry-run", "-"], Some(&tx("r17", &[("plate.width", 125.0, "mm")], false)));
        assert_eq!(stale["code"], "STALE_REVISION");
    }
}

#[test]
fn metamorphic_units_edit_order_and_cold_rebuild() {
    for b in backends() {
        let rig = Rig::new("meta", &b);
        // Equivalent units give the same geometry within tolerance and the same references.
        let reports: Vec<Value> = [(120.0, "mm"), (12.0, "cm"), (0.12, "m"), (120.0 / 25.4, "in")]
            .iter()
            .map(|(v, u)| rig.dry_run(&tx("r17", &[("plate.width", *v, u)], true)))
            .collect();
        for r in &reports[1..] {
            for k in ["bbox_min", "bbox_max"] {
                for i in 0..3 {
                    let (a, c) = (
                        &reports[0]["measurements"]["body"][k][i],
                        &r["measurements"]["body"][k][i],
                    );
                    assert!(close(a.as_f64().unwrap(), c.as_f64().unwrap(), 1e-6), "[{b}] {k}");
                }
            }
            let (e0, e1) = (
                &check(&reports[0], "min_hole_edge_clearance")["evidence"],
                &check(r, "min_hole_edge_clearance")["evidence"],
            );
            assert!(close(
                e0["measured"].as_f64().unwrap(),
                e1["measured"].as_f64().unwrap(),
                1e-6
            ));
            assert_eq!(e0["entities"], e1["entities"], "[{b}] semantic references match exactly");
            assert_eq!(reports[0]["changed_features"], r["changed_features"]);
        }

        // Independent edits commute.
        let ab = rig.dry_run(&tx(
            "r17",
            &[("plate.width", 120.0, "mm"), ("plate.thickness", 10.0, "mm")],
            true,
        ));
        let ba = rig.dry_run(&tx(
            "r17",
            &[("plate.thickness", 10.0, "mm"), ("plate.width", 120.0, "mm")],
            true,
        ));
        assert_eq!(
            digest(&ab),
            digest(&ba),
            "[{b}] reordering independent edits gives the same candidate"
        );

        // Commit, then rebuild from the stored revision alone in a new process.
        let (code, _) = rig.commit(&digest(&ab), "r17", "meta");
        assert_eq!(code, 0);
        let exp = rig.ok(&["export", "--document", "plate", "--revision", "r18"], None);
        let step = ringwright_stepcheck::read(
            &std::fs::read_to_string(exp["path"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        let want = plate_volume(120.0, 60.0, 10.0, 6.0);
        assert!(
            close(step.volume, want, 1e-6 * want),
            "[{b}] cold rebuild volume {} vs {want}",
            step.volume
        );
        assert!(close(step.bbox_max[2], 10.0, 1e-6));
        // The base revision is still exportable and still the original part.
        let old = rig.ok(&["export", "--document", "plate", "--revision", "r17"], None);
        let step = ringwright_stepcheck::read(
            &std::fs::read_to_string(old["path"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        let want = plate_volume(100.0, 60.0, 8.0, 6.0);
        assert!(close(step.volume, want, 1e-6 * want));
    }
}

#[test]
fn equal_volume_part_with_misplaced_holes_fails_the_export_oracle() {
    // Moving the holes keeps the volume; the oracle must still reject the file.
    let original = fixtures::plate();
    let expected = expected_from(&original, &evaluate(&original).unwrap()).unwrap();
    for b in backends() {
        let rig = Rig::new("oracle", &b);
        let moved = rig.dry_run(&tx("r17", &[("holes.spacing_x", 70.0, "mm")], false));
        assert_eq!(rig.commit(&digest(&moved), "r17", "moved").0, 0);
        let exp = rig.ok(&["export", "--document", "plate", "--revision", "r18"], None);
        let text = std::fs::read_to_string(exp["path"].as_str().unwrap()).unwrap();

        let verdict = validate_step(&text, &expected, 1e-6);
        assert!(!verdict.passed, "[{b}] misplaced holes must fail");
        let by_name = |n: &str| verdict.comparisons.iter().find(|c| c.name == n).unwrap().passed;
        assert!(
            by_name("volume") && by_name("hole_count") && by_name("bbox_max.x"),
            "[{b}] volume, count and extents still agree"
        );
        assert!(!by_name("hole[0].location"), "[{b}] {:#?}", verdict.comparisons);

        // And the unmodified part passes the same oracle.
        let base = rig.ok(&["export", "--document", "plate", "--revision", "r17"], None);
        let text = std::fs::read_to_string(base["path"].as_str().unwrap()).unwrap();
        assert!(validate_step(&text, &expected, 1e-6).passed);
    }
}

#[test]
fn worker_faults_are_diagnosed_and_leave_the_revision_usable() {
    for b in backends() {
        let rig = Rig::new("faults", &b);
        let request = tx("r17", &[("plate.width", 120.0, "mm")], true);

        let (code, v) = rig.run_with("fault-abort", &[], &["dry-run", "-"], Some(&request));
        assert_eq!((code, v["failure"]["code"].as_str()), (1, Some("WORKER_CRASHED")), "{v:#}");

        let (code, v) =
            rig.run_with("fault-hang", &["--timeout-ms", "300"], &["dry-run", "-"], Some(&request));
        assert_eq!((code, v["failure"]["code"].as_str()), (1, Some("TIMEOUT")), "{v:#}");

        // An export that runs out of budget publishes nothing.
        let (code, v) = rig.run_with(
            &b,
            &["--timeout-ms", "0"],
            &["export", "--document", "plate", "--revision", "r17"],
            None,
        );
        assert_eq!((code, v["failure"]["code"].as_str()), (1, Some("TIMEOUT")), "{v:#}");
        let published = std::fs::read_dir(rig.store.join("plate/artifacts")).unwrap().count();
        assert_eq!(published, 0, "[{b}] an interrupted export leaves no artifact");

        // An artifact without a manifest (writer died between the two files) is not a release.
        let partial = rig.store.join(format!("plate/artifacts/r17/step-{b}"));
        std::fs::create_dir_all(&partial).unwrap();
        std::fs::write(partial.join("plate-r17.step"), "truncated").unwrap();
        let exp = rig.ok(&["export", "--document", "plate", "--revision", "r17"], None);
        assert_eq!(exp["validation"]["passed"], true);
        assert!(partial.join("manifest.json").exists());
        assert_ne!(std::fs::read_to_string(partial.join("plate-r17.step")).unwrap(), "truncated");

        assert_eq!(rig.head(), "r17");
        assert_eq!(
            rig.dry_run(&request)["checks_passed"],
            true,
            "[{b}] the document still works after faults"
        );
    }
}

#[test]
fn a_kernel_that_returns_an_open_shell_fails_valid_solid() {
    if !backends().contains(&"truck".to_string()) {
        return;
    }
    let rig = Rig::new("open", "truck");
    let (code, v) = rig.run_with(
        "fault-open-shell",
        &[],
        &["dry-run", "-"],
        Some(&tx("r17", &[("plate.width", 120.0, "mm")], true)),
    );
    assert_eq!(code, 3, "{v:#}");
    let c = check(&v["result"], "valid_solid");
    assert_eq!(c["passed"], false);
    assert!(c["evidence"]["tessellation"]["open_edges"].as_u64().unwrap() > 0);
}

#[test]
fn malformed_and_impossible_requests_get_machine_readable_diagnoses() {
    let b = backends().remove(0);
    let rig = Rig::new("diag", &b);
    let code = |t: &str| rig.fail(&["dry-run", "-"], Some(t))["code"].as_str().unwrap().to_string();
    assert_eq!(code(&tx("r17", &[("plate.nope", 1.0, "mm")], false)), "UNKNOWN_PARAMETER");
    assert_eq!(code(&tx("r17", &[("plate.width", 1.0, "furlong")], false)), "UNIT_MISMATCH");
    assert_eq!(code(&tx("r17", &[("plate.width", -5.0, "mm")], false)), "INVALID_VALUE");
    assert_eq!(
        code(&tx("r17", &[], false).replace("\"schema_version\":1", "\"schema_version\":2")),
        "UNSUPPORTED_SCHEMA_VERSION"
    );
    assert_eq!(
        code(&tx("r17", &[], true).replace("plate.body", "plate.nobody")),
        "UNKNOWN_REFERENCE"
    );
    assert_eq!(
        code(&tx("r17", &[], false).replace("\"operations\"", "\"surprise\":1,\"operations\"")),
        "MALFORMED_REQUEST"
    );
    assert_eq!(code("{"), "MALFORMED_REQUEST");
    // Every input has a ceiling, and going over it says which one.
    let many: Vec<(&str, f64, &str)> = vec![("plate.width", 100.0, "mm"); 257];
    let over = rig.fail(&["dry-run", "-"], Some(&tx("r17", &many, false)));
    assert_eq!(over["code"], "LIMIT_EXCEEDED");
    assert_eq!(
        (over["details"]["value"].as_u64(), over["details"]["max"].as_u64()),
        (Some(257), Some(256))
    );
    let huge = format!("{}{}", tx("r17", &[], false), " ".repeat(1 << 20));
    assert_eq!(code(&huge), "LIMIT_EXCEEDED");
    let schema = rig.ok(&["schema"], None);
    assert_eq!(schema["limits"]["operations_max"], 256);
    assert!(schema["failure_codes"].as_array().unwrap().iter().any(|c| c == "LIMIT_EXCEEDED"));
    assert_eq!(
        rig.fail(&["export", "--document", "plate", "--revision", "r99"], None)["code"],
        "UNKNOWN_REVISION"
    );
    assert_eq!(
        rig.fail(&["export", "--document", "plate", "--revision", "r17", "--format", "iges"], None)
            ["code"],
        "UNSUPPORTED_OPERATION"
    );
    assert_eq!(rig.fail(&["inspect", "bracket"], None)["code"], "UNKNOWN_DOCUMENT");
    assert_eq!(rig.commit("0000", "r17", "k").1["failure"]["code"], "CANDIDATE_NOT_FOUND");
    assert_eq!(rig.head(), "r17");
}

/// `cargo test -p ringwright --release -- --ignored --nocapture timings`
/// The store checks what it reads against what was committed.
#[test]
fn a_tampered_or_damaged_store_is_detected_not_trusted() {
    let b = backends().remove(0);
    let rig = Rig::new("tamper", &b);
    let revision = rig.store.join("plate/revisions/r17.json");
    let original = std::fs::read_to_string(&revision).unwrap();

    // A changed dimension no longer matches the digest recorded at commit.
    let edited = original.replacen("\"value\": 100.0", "\"value\": 101.0", 1);
    assert_ne!(edited, original, "the fixture's width is where the test expects it");
    std::fs::write(&revision, &edited).unwrap();
    for args in [&["inspect", "plate"][..], &["export", "--document", "plate", "--revision", "r17"]]
    {
        let f = rig.fail(args, None);
        assert_eq!(f["code"], "STORE_CORRUPT", "{args:?}: {f:#}");
    }
    let f = rig.fail(&["dry-run", "-"], Some(&tx("r17", &[("plate.width", 120.0, "mm")], true)));
    assert_eq!(f["code"], "STORE_CORRUPT");

    // A truncated file is corrupt too, not an internal error.
    std::fs::write(&revision, &original[..original.len() / 2]).unwrap();
    assert_eq!(rig.fail(&["inspect", "plate"], None)["code"], "STORE_CORRUPT");

    // Restored, the document works again; a mangled head pointer does not.
    std::fs::write(&revision, &original).unwrap();
    assert_eq!(rig.head(), "r17");
    std::fs::write(rig.store.join("plate/HEAD"), "not-a-revision").unwrap();
    assert_eq!(rig.fail(&["inspect", "plate"], None)["code"], "STORE_CORRUPT");
}

/// RFC 0001 section 3 step 4 and section 7: a release lists every declared
/// output or does not exist, and an interrupted export cannot leak into one.
#[test]
fn release_records_every_output_or_nothing() {
    let all = backends();
    for backend in &all {
        let rig = Rig::new("release", backend);
        let report = rig.dry_run(&tx("r17", &[("plate.width", 120.0, "mm")], true));
        assert_eq!(rig.commit(&digest(&report), "r17", "k").0, 0);
        let release = |approver| {
            ["release", "--document", "plate", "--revision", "r18", "--approver", approver]
        };

        // An export that died half way: a file with no manifest.
        let stray = rig.store.join(format!("plate/artifacts/r18/step-{backend}"));
        std::fs::create_dir_all(&stray).unwrap();
        std::fs::write(stray.join("plate-r18.step"), "half a file").unwrap();
        assert_eq!(rig.fail(&release(" "), None)["code"], "MALFORMED_REQUEST");
        assert!(!rig.store.join("plate/releases/r18.json").exists());

        let rec = rig.ok(&release("pat"), None);
        let outputs = rec["outputs"].as_array().unwrap();
        let ids: Vec<&str> = outputs.iter().map(|o| o["output"].as_str().unwrap()).collect();
        assert_eq!(ids, ["plate.step", "plate.review_mesh"], "[{backend}]");
        for o in outputs {
            let bytes = std::fs::read(o["file"].as_str().unwrap()).unwrap();
            assert_eq!(bytes.len() as u64, o["bytes"].as_u64().unwrap());
            assert!(bytes.len() > 1000, "[{backend}] the stray file was replaced by a real export");
        }
        assert!(rig.store.join("plate/releases/r18.json").exists());

        // Releasing again is idempotent: the original record, the original approver.
        let again = rig.ok(&release("sam"), None);
        assert_eq!(again, rec);
        let history = rig.ok(&["history", "plate"], None);
        let revisions = history["revisions"].as_array().unwrap();
        assert_eq!(
            (revisions[0]["revision"].as_str(), revisions[0]["released"].as_bool()),
            (Some("r18"), Some(true))
        );
        assert_eq!(revisions[0]["operations"][0]["op"], "set_parameter");
        assert_eq!(
            (revisions[1]["revision"].as_str(), revisions[1]["released"].as_bool()),
            (Some("r17"), Some(false))
        );

        // A different kernel would produce a different manifest for a released revision.
        if let Some(other) = all.iter().find(|b| *b != backend) {
            let (_, v) = rig.run_with(other, &[], &release("pat"), None);
            assert_eq!(v["failure"]["code"], "RELEASE_CONFLICT", "[{backend} then {other}] {v:#}");
        }

        // An artifact changed after it was validated cannot be released.
        let rig2 = Rig::new("release-tamper", backend);
        let report = rig2.dry_run(&tx("r17", &[("plate.width", 120.0, "mm")], true));
        assert_eq!(rig2.commit(&digest(&report), "r17", "k").0, 0);
        let mesh = rig2
            .ok(&["export", "--document", "plate", "--revision", "r18", "--format", "mesh"], None);
        assert_eq!(mesh["validation"]["passed"], true, "[{backend}] {mesh:#}");
        let path = mesh["path"].as_str().unwrap();
        let mut bytes = std::fs::read(path).unwrap();
        bytes.extend_from_slice(b"v 0 0 0\n");
        std::fs::write(path, bytes).unwrap();
        assert_eq!(rig2.fail(&release("pat"), None)["code"], "STORE_CORRUPT");
        assert!(!rig2.store.join("plate/releases/r18.json").exists());
    }
}

/// RFC 0001 section 4: repair is an explicit operation, recorded in history.
/// Section 7: a kernel that swaps two face ids is detected.
#[test]
fn references_change_only_by_explicit_repair_and_swapped_faces_are_caught() {
    if !backends().iter().any(|b| b == "occt") {
        return;
    }
    let rig = Rig::with_fixture("repair", "occt", "relief", "1");
    let repair = |at: [f64; 3]| {
        json!({
            "schema_version": 1, "document": "relief", "base_revision": "r1",
            "operations": [
                { "op": "set_parameter", "id": "relief.length", "value": 70, "unit": "mm" },
                { "op": "repair_reference", "annotation": "mount.datum", "face": {
                    "feature": "plate.extrude", "role": "end_cap",
                    "select": { "nearest": at }, "expect": 1 } },
            ],
            "checks": [{ "kind": "valid_solid", "body": "plate.body" }],
        })
        .to_string()
    };
    // Equidistant from both halves: still ambiguous, never an arbitrary pick.
    let f = rig.fail(&["dry-run", "-"], Some(&repair([0.0, 0.0, 8.0])));
    assert_eq!(f["code"], "AMBIGUOUS_REFERENCE", "{f:#}");
    assert_eq!(f["details"]["candidates"].as_array().unwrap().len(), 2);

    // Pointed at the left half, the slot commits.
    let report = rig.dry_run(&repair([-30.0, 0.0, 8.0]));
    let datum = report["references"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["annotation"] == "mount.datum")
        .unwrap();
    assert_eq!(datum["faces"].as_array().unwrap().len(), 1);
    assert!(datum["faces"][0]["centroid"][0].as_f64().unwrap() < 0.0);
    let repaired = report["repaired_references"].as_array().unwrap();
    assert_eq!((repaired.len(), repaired[0]["annotation"].as_str()), (1, Some("mount.datum")));
    assert_eq!(repaired[0]["from"]["select"], "all");
    let (code, v) = rig.run(
        &[
            "commit",
            "--document",
            "relief",
            "--candidate",
            &digest(&report),
            "--base",
            "r1",
            "--key",
            "slot",
        ],
        None,
    );
    assert_eq!(code, 0, "{v:#}");
    let history = rig.ok(&["history", "relief"], None);
    let ops = history["revisions"][0]["operations"].as_array().unwrap();
    assert_eq!(
        ops.iter().map(|o| o["op"].as_str().unwrap()).collect::<Vec<_>>(),
        ["set_parameter", "repair_reference"]
    );

    // The repaired reference survives a cold rebuild and an unrelated edit.
    let wider = rig.dry_run(&relief_tx("r2", &[("plate.width", 120.0)]));
    let datum = wider["references"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["annotation"] == "mount.datum")
        .unwrap();
    assert!(datum["faces"][0]["centroid"][0].as_f64().unwrap() < 0.0);

    // A kernel whose history swaps the two caps is refused before any reference uses it.
    let (code, v) = rig.run_with(
        "fault-swap-faces",
        &[],
        &["dry-run", "-"],
        Some(&relief_tx("r2", &[("plate.width", 120.0)])),
    );
    assert_eq!((code, v["failure"]["code"].as_str()), (1, Some("INVALID_GEOMETRY")), "{v:#}");
    assert!(v["failure"]["message"].as_str().unwrap().contains("face history"));
    assert_eq!(rig.ok(&["inspect", "relief"], None)["revision"], "r2");
}

/// Gate A: a boolean cut by a sketched profile and a fillet, with persistent
/// references to the faces they make.
#[test]
fn a_sketched_cut_and_a_fillet_rebuild_export_and_keep_their_references() {
    let edit = |base: &str, ops: &[(&str, f64)], clearance: bool| {
        let mut checks = vec![json!({ "kind": "valid_solid", "body": "plate.body" })];
        if clearance {
            checks.push(json!({
                "kind": "min_hole_edge_clearance", "pattern": "plate.holes",
                "boundary": "plate.outer_profile", "at_least": 5, "unit": "mm",
            }));
        }
        let ops: Vec<Value> = ops
            .iter()
            .map(|(id, v)| json!({ "op": "set_parameter", "id": id, "value": v, "unit": "mm" }))
            .collect();
        json!({
            "schema_version": 1, "document": "bracket", "base_revision": base,
            "operations": ops, "checks": checks,
        })
        .to_string()
    };
    for backend in backends() {
        let rig = Rig::with_fixture("bracket", &backend, "bracket", "1");
        let ops =
            rig.ok(&["inspect", "bracket"], None)["geometry_backend"]["supported_ops"].clone();
        if !ops.as_array().unwrap().iter().any(|o| o == "fillet_corners") {
            let f =
                rig.fail(&["dry-run", "-"], Some(&edit("r1", &[("corner.radius", 4.0)], false)));
            assert_eq!(
                (f["code"].as_str(), f["details"]["operation"].as_str()),
                (Some("UNSUPPORTED_OPERATION"), Some("profile_cut"))
            );
            continue;
        }

        let report =
            rig.dry_run(&edit("r1", &[("corner.radius", 4.0), ("window.width", 24.0)], false));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        let window = 0.5 * 24.0 * 16.0;
        let exact = (100.0 * 60.0 - 4.0 * PI * 9.0 - window - 4.0 * 16.0 * (1.0 - PI / 4.0)) * 8.0;
        let solid = &check(&report, "valid_solid")["evidence"];
        assert!(
            close(solid["kernel_volume"].as_f64().unwrap(), exact, 1e-9 * exact),
            "[{backend}] {solid:#}"
        );

        let faces = report["measurements"]["faces"].as_array().unwrap();
        assert!(faces.iter().all(|f| f["role"] != "unknown"), "[{backend}] {faces:#?}");
        let count = |feature: &str, role: &str| {
            faces.iter().filter(|f| f["feature"] == feature && f["role"] == role).count()
        };
        assert_eq!(
            (
                count("plate.fillet", "fillet"),
                count("window.cut", "wall"),
                count("plate.extrude", "side")
            ),
            (4, 3, 4)
        );
        let refs = report["references"].as_array().unwrap();
        let of = |id: &str| {
            refs.iter().find(|r| r["annotation"] == id).unwrap()["faces"]
                .as_array()
                .unwrap()
                .clone()
        };
        assert_eq!(of("blend.finish").len(), 4);
        // The datum is the hypotenuse: the wall through the window's centre.
        let datum = of("window.datum");
        assert_eq!(datum.len(), 1);
        assert!(close(datum[0]["centroid"][0].as_f64().unwrap(), 0.0, 1e-9));
        assert!(close(datum[0]["area"].as_f64().unwrap(), 24f64.hypot(16.0) * 8.0, 1e-6));

        // The clearance check is defined against straight outline edges. On a
        // rounded outline it refuses; it does not measure to the wrong thing.
        let f = rig.fail(&["dry-run", "-"], Some(&edit("r1", &[], true)));
        assert_eq!(f["code"], "MISSING_REFERENCE", "[{backend}] {f:#}");
        // A radius that cannot fit is the kernel's refusal, passed on.
        let f = rig.fail(&["dry-run", "-"], Some(&edit("r1", &[("corner.radius", 40.0)], false)));
        assert_eq!(f["code"], "INVALID_GEOMETRY", "[{backend}] {f:#}");

        let (code, v) = rig.run(
            &[
                "commit",
                "--document",
                "bracket",
                "--candidate",
                &digest(&report),
                "--base",
                "r1",
                "--key",
                "k",
            ],
            None,
        );
        assert_eq!(code, 0, "{v:#}");
        let release = rig.ok(
            &["release", "--document", "bracket", "--revision", "r2", "--approver", "pat"],
            None,
        );
        assert_eq!(release["outputs"].as_array().unwrap().len(), 2, "[{backend}] {release:#}");
        let step = rig.ok(&["export", "--document", "bracket", "--revision", "r2"], None);
        let volume = step["validation"]["comparisons"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "volume")
            .unwrap();
        assert!(
            close(volume["expected"].as_f64().unwrap(), exact, 1e-9) && volume["passed"] == true,
            "{volume:#}"
        );
    }
}

/// A design starts from nothing: an empty document, then transactions whose
/// operations add parameters, features, names and outputs.
#[test]
fn a_part_can_be_designed_from_an_empty_document() {
    let plate = fixtures::plate();
    let tx = |base: &str, ops: Value, checks: Value| {
        json!({
            "schema_version": 1, "document": "widget", "base_revision": base,
            "operations": ops, "checks": checks,
        })
        .to_string()
    };
    for backend in backends() {
        let store = std::env::temp_dir()
            .join(format!("ringwright-{}-design-{backend}", std::process::id()));
        let _ = std::fs::remove_dir_all(&store);
        let rig = Rig { store, backend: backend.clone() };
        rig.ok(&["create", "widget"], None);
        assert_eq!(rig.fail(&["create", "widget"], None)["code"], "MALFORMED_REQUEST");
        assert_eq!(
            rig.fail(&["create", "other", "--unit", "furlong"], None)["code"],
            "UNIT_MISMATCH"
        );

        // An empty document can be inspected and dry-run: it has no body yet.
        let empty = rig.ok(&["inspect", "widget"], None);
        assert_eq!(
            (empty["revision"].as_str(), empty["features"].as_array().map(Vec::len)),
            (Some("r1"), Some(0))
        );
        let nothing = rig.dry_run(&tx("r1", json!([]), json!([])));
        assert!(nothing["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d.as_str().unwrap().contains("no body")));

        // Step 1: parameters and the sketch. Still no body.
        let mut ops: Vec<Value> = plate
            .parameters
            .iter()
            .map(|(id, p)| json!({ "op": "add_parameter", "id": id, "parameter": p }))
            .collect();
        ops.push(json!({ "op": "add_feature", "feature": plate.features[0] }));
        let sketched = rig.dry_run(&tx("r1", json!(ops), json!([])));
        assert_eq!(sketched["sketches"][0]["degrees_of_freedom"], 0);
        assert_eq!(sketched["structure_changes"].as_array().unwrap().len(), 7);
        let commit = |digest: &str, base: &str, key: &str| {
            rig.run(
                &[
                    "commit",
                    "--document",
                    "widget",
                    "--candidate",
                    digest,
                    "--base",
                    base,
                    "--key",
                    key,
                ],
                None,
            )
        };
        assert_eq!(commit(&digest(&sketched), "r1", "sketch").0, 0);

        // A feature that refers to something that is not there is refused.
        let dangling = json!([{ "op": "add_feature", "feature": plate.features[2] }]);
        assert_eq!(
            rig.fail(&["dry-run", "-"], Some(&tx("r2", dangling, json!([]))))["code"],
            "MISSING_REFERENCE"
        );
        let twice = json!([{ "op": "add_feature", "feature": plate.features[0] }]);
        assert_eq!(
            rig.fail(&["dry-run", "-"], Some(&tx("r2", twice, json!([]))))["code"],
            "ALREADY_EXISTS"
        );

        // Step 2: the body, its names and outputs, checked as it is built.
        let mut ops: Vec<Value> = plate.features[1..]
            .iter()
            .map(|f| json!({ "op": "add_feature", "feature": f }))
            .collect();
        ops.extend(
            plate
                .names
                .iter()
                .map(|(name, r)| json!({ "op": "set_name", "name": name, "reference": r })),
        );
        ops.extend(plate.outputs.iter().map(|o| json!({ "op": "add_output", "output": o })));
        let checks = json!([
            { "kind": "valid_solid", "body": "plate.body" },
            { "kind": "min_hole_edge_clearance", "pattern": "plate.holes",
              "boundary": "plate.outer_profile", "at_least": 5, "unit": "mm" },
        ]);
        let built = rig.dry_run(&tx("r2", json!(ops), checks));
        assert_eq!(built["checks_passed"], true, "[{backend}] {built:#}");
        let clearance =
            check(&built, "min_hole_edge_clearance")["evidence"]["measured"].as_f64().unwrap();
        assert!(close(clearance, 7.0, 1e-6));
        assert_eq!(commit(&digest(&built), "r2", "body").0, 0);

        // What was designed is the fixture, and it releases like one.
        let designed = rig.ok(&["inspect", "widget"], None);
        let reference = Rig::new("design-ref", &backend);
        let fixture = reference.ok(&["inspect", "plate"], None);
        for part in ["parameters", "features", "named_references", "outputs"] {
            assert_eq!(designed[part], fixture[part], "[{backend}] {part}");
        }
        let release = rig.ok(
            &["release", "--document", "widget", "--revision", "r3", "--approver", "pat"],
            None,
        );
        assert_eq!(release["outputs"].as_array().unwrap().len(), 2);
        let history = rig.ok(&["history", "widget"], None);
        let kinds: Vec<&str> = history["revisions"][0]["operations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["op"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "add_feature",
                "add_feature",
                "set_name",
                "set_name",
                "set_name",
                "add_output",
                "add_output"
            ]
        );
    }
}

/// Most designs have no closed-form volume. Their exports are checked against
/// what the kernel measured, by the independent reader.
#[test]
fn a_part_with_no_analytic_oracle_exports_by_cross_check() {
    for backend in backends() {
        let rig = Rig::with_fixture("crosscheck", &backend, "relief", "1");
        let ops = rig.ok(&["inspect", "relief"], None)["geometry_backend"]["supported_ops"].clone();
        if !ops.as_array().unwrap().iter().any(|o| o == "box_cut") {
            continue;
        }
        // A pocket wide and long enough to cut into all four holes: the
        // analytic oracle has no formula for a box that meets a cylinder.
        let report =
            rig.dry_run(&relief_tx("r1", &[("relief.width", 76.0), ("relief.length", 44.0)]));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        let commit = [
            "commit",
            "--document",
            "relief",
            "--candidate",
            &digest(&report),
            "--base",
            "r1",
            "--key",
            "k",
        ];
        assert_eq!(rig.run(&commit, None).0, 0);
        for format in ["step", "mesh"] {
            let export = rig.ok(
                &["export", "--document", "relief", "--revision", "r2", "--format", format],
                None,
            );
            let validation = &export["validation"];
            assert_eq!(validation["oracle"], "kernel_cross_check", "[{backend}] {export:#}");
            assert_eq!(validation["passed"], true);
            let volume = validation["comparisons"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["name"] == "volume")
                .unwrap();
            // Less than the plate with an untouched pocket, more than without the holes' share.
            let whole = plate_volume(100.0, 60.0, 8.0, 6.0) - 76.0 * 44.0 * 3.0;
            let measured = volume["actual"].as_f64().unwrap();
            assert!(
                measured > whole && measured < whole + 4.0 * PI * 9.0 * 3.0,
                "[{backend}] {measured} vs {whole}"
            );
        }
        let release = rig.ok(
            &["release", "--document", "relief", "--revision", "r2", "--approver", "pat"],
            None,
        );
        assert_eq!(release["outputs"].as_array().unwrap().len(), 2);
    }
}

/// Arcs in a sketched outline: the link's two rounded ends.
#[test]
fn an_outline_with_arcs_rebuilds_measures_and_exports() {
    let edit = |ops: &[(&str, f64)], check: Value| {
        let ops: Vec<Value> = ops
            .iter()
            .map(|(id, v)| json!({ "op": "set_parameter", "id": id, "value": v, "unit": "mm" }))
            .collect();
        json!({
            "schema_version": 1, "document": "link", "base_revision": "r1",
            "operations": ops, "checks": [check],
        })
        .to_string()
    };
    let solid = json!({ "kind": "valid_solid", "body": "link.body" });
    for backend in backends() {
        let rig = Rig::with_fixture("link", &backend, "link", "1");
        let ops = rig.ok(&["inspect", "link"], None)["geometry_backend"]["supported_ops"].clone();
        if !ops.as_array().unwrap().iter().any(|o| o == "profile_cut") {
            // A backend that sweeps polygons only says so.
            let f = rig.fail(&["dry-run", "-"], Some(&edit(&[], solid.clone())));
            assert_eq!(f["code"], "UNSUPPORTED_OPERATION", "[{backend}] {f:#}");
            continue;
        }
        let report =
            rig.dry_run(&edit(&[("link.width", 24.0), ("link.length", 50.0)], solid.clone()));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        assert_eq!(report["sketches"][0]["degrees_of_freedom"], 0);
        // The solver splits the sketch and says how: no part holds all seven points.
        let split = &report["sketches"][0]["decomposition"];
        assert!(split["parts"].as_u64().unwrap() > 1, "{split:#}");
        assert!(split["largest_part"].as_u64().unwrap() < 14, "{split:#}");
        // Rectangle plus two half discs, less the two eyes.
        let exact = (50.0 * 24.0 + PI * 144.0 - 2.0 * PI * 16.0) * 5.0;
        let volume = check(&report, "valid_solid")["evidence"]["volume"]["value"].as_f64().unwrap();
        assert!(close(volume, exact, 1e-9 * exact), "[{backend}] {volume} vs {exact}");
        // The eyes are measured although each shares its axis with an end arc.
        assert_eq!(report["measurements"]["holes"].as_array().map(Vec::len), Some(2), "{report:#}");
        // The straight edges sweep planes, the arcs cylinders of half the width.
        let faces = report["measurements"]["faces"].as_array().unwrap();
        let side = |i: u64| {
            faces
                .iter()
                .find(|f| f["feature"] == "link.extrude" && f["role"] == "side" && f["index"] == i)
                .unwrap()
        };
        assert_eq!(
            (side(0)["surface"].as_str(), side(2)["surface"].as_str()),
            (Some("plane"), Some("plane"))
        );
        for arc in [1, 3] {
            assert_eq!(side(arc)["surface"], "cylinder", "[{backend}]");
            assert!(close(side(arc)["radius"].as_f64().unwrap(), 12.0, 1e-9));
        }
        // The clearance is measured to the arcs: half the width less the eye's radius.
        let named = json!({
            "schema_version": 1, "document": "link", "base_revision": "r1",
            "operations": [
                { "op": "set_parameter", "id": "link.width", "value": 24.0, "unit": "mm" },
                { "op": "set_name", "name": "link.eyes", "reference": {
                    "feature": "link.eyes", "role": "holes", "expect": 2 } },
            ],
            "checks": [
                { "kind": "min_hole_edge_clearance", "pattern": "link.eyes",
                  "boundary": "link.outline", "at_least": 7.9, "unit": "mm" },
                { "kind": "fully_constrained", "sketch": "link.sketch" },
                { "kind": "volume", "body": "link.body", "unit": "cm",
                  "at_least": 7.0, "at_most": 9.0 },
            ],
        });
        let measured = rig.dry_run(&named.to_string());
        assert_eq!(measured["checks_passed"], true, "[{backend}] {measured:#}");
        let clearance =
            check(&measured, "min_hole_edge_clearance")["evidence"]["measured"].as_f64();
        assert!(close(clearance.unwrap(), 8.0, 1e-6), "[{backend}] {clearance:?}");
        // The rounded ends are measured exactly, not from the mesh.
        assert_eq!(measured["measurements"]["body"]["bbox_method"], "kernel");
        assert!(close(
            measured["measurements"]["body"]["bbox_max"][0].as_f64().unwrap(),
            42.0,
            1e-9
        ));
        let mut tight = named.clone();
        tight["checks"][0]["at_least"] = json!(8.5);
        tight["checks"][2]["at_most"] = json!(7.5);
        let (status, failing) = rig.run(&["dry-run", "-"], Some(&tight.to_string()));
        assert_eq!(status, 3, "[{backend}] {failing:#}");

        let commit = [
            "commit",
            "--document",
            "link",
            "--candidate",
            &digest(&report),
            "--base",
            "r1",
            "--key",
            "k",
        ];
        assert_eq!(rig.run(&commit, None).0, 0);
        let export = rig.ok(&["export", "--document", "link", "--revision", "r2"], None);
        assert_eq!(
            (export["validation"]["oracle"].as_str(), export["validation"]["passed"].as_bool()),
            (Some("analytic"), Some(true))
        );
        let checked = export["validation"]["comparisons"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "volume")
            .unwrap();
        assert!(close(checked["expected"].as_f64().unwrap(), exact, 1e-9 * exact));
        // The rounded ends reach half a width past the centres.
        let reach = export["validation"]["comparisons"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "bbox_max.x")
            .unwrap();
        assert!(close(reach["expected"].as_f64().unwrap(), 37.0, 1e-9), "{reach:#}");
    }
}

/// A sketch whose points are all fixed where they are drawn.
fn fixed_sketch(id: &str, on: Option<Value>, points: &[[f64; 2]]) -> Value {
    let names: Vec<String> = (0..points.len()).map(|i| format!("p{i}")).collect();
    let placed: serde_json::Map<String, Value> =
        names.iter().zip(points).map(|(n, p)| (n.clone(), json!(p))).collect();
    let fixes: Vec<Value> =
        names.iter().zip(points).map(|(n, p)| json!({ "c": "fix", "p": n, "at": p })).collect();
    let mut sketch = json!({
        "type": "sketch", "points": placed, "constraints": fixes,
        "profiles": { "outline": names }, "point_sets": {},
    });
    if let Some(face) = on {
        sketch["on"] = face;
    }
    sketch["id"] = json!(id);
    sketch["version"] = json!(1);
    sketch
}

fn add(feature: Value) -> Value {
    json!({ "op": "add_feature", "feature": feature })
}

fn reference(feature: &str, role: &str) -> Value {
    json!({ "feature": feature, "role": role, "expect": 1 })
}

/// Sketches on faces: a boss on the plate's top, a pocket into the boss, and
/// a notch cut into one of the plate's sides.
#[test]
fn a_boss_a_pocket_and_a_notch_are_sketched_on_faces_and_follow_them() {
    let square = |half: f64| [[-half, -half], [half, -half], [half, half], [-half, half]];
    let mut side = reference("plate.extrude", "side");
    side["select"] = json!({ "index": 0 });
    let (top, body, outline) = ("end_cap", "body", "outline");
    let notch = [[45.0, 2.0], [55.0, 2.0], [55.0, 6.0], [45.0, 6.0]];
    let ops = json!([
        { "op": "add_parameter", "id": "boss.height",
          "parameter": { "value": 5.0, "unit": "mm", "greater_than": 0.0 } },
        add(fixed_sketch("boss.sketch", Some(reference("plate.extrude", top)), &square(15.0))),
        add(json!({ "id": "boss", "version": 1, "type": "boss", "height": "boss.height",
            "target": reference("plate.holes", body),
            "profile": reference("boss.sketch", outline) })),
        add(fixed_sketch("well.sketch", Some(reference("boss", "end_cap")), &square(5.0))),
        add(json!({ "id": "well", "version": 1, "type": "pocket", "depth": 3.0,
            "target": reference("boss", "body"), "profile": reference("well.sketch", "outline") })),
        // The front side's plane starts at the profile's first corner: x along the edge, y up.
        add(fixed_sketch("notch.sketch", Some(side), &notch)),
        add(json!({ "id": "notch", "version": 1, "type": "pocket", "depth": 4.0,
            "target": reference("well", body), "profile": reference("notch.sketch", outline) })),
        { "op": "set_name", "name": "plate.body", "reference": reference("notch", "body") },
    ]);
    let tx = |base: &str, ops: &Value| {
        json!({
            "schema_version": 1, "document": "plate", "base_revision": base, "operations": ops,
            "checks": [{ "kind": "valid_solid", "body": "plate.body" }],
        })
        .to_string()
    };
    let added = 900.0 * 5.0 - 100.0 * 3.0 - 10.0 * 4.0 * 4.0;
    for backend in backends() {
        let rig = Rig::with_fixture("faces", &backend, "plate", "1");
        let supported =
            rig.ok(&["inspect", "plate"], None)["geometry_backend"]["supported_ops"].clone();
        if !supported.as_array().unwrap().iter().any(|o| o == "sweep") {
            let f = rig.fail(&["dry-run", "-"], Some(&tx("r1", &ops)));
            assert_eq!(f["code"], "UNSUPPORTED_OPERATION", "[{backend}] {f:#}");
            continue;
        }
        let report = rig.dry_run(&tx("r1", &ops));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        let volume =
            |r: &Value| check(r, "valid_solid")["evidence"]["volume"]["value"].as_f64().unwrap();
        let exact = plate_volume(100.0, 60.0, 8.0, 6.0) + added;
        assert!(close(volume(&report), exact, 1e-9 * exact), "{} vs {exact}", volume(&report));
        // Every face is traced, and the new ones are where their sketches put them.
        let faces = report["measurements"]["faces"].as_array().unwrap();
        assert!(faces.iter().all(|f| f["role"] != "unknown" && f["feature"] != ""), "{faces:#?}");
        let at = |feature: &str, role: &str| -> Vec<f64> {
            let found: Vec<&Value> =
                faces.iter().filter(|f| f["feature"] == feature && f["role"] == role).collect();
            assert_eq!(found.len(), 1, "[{backend}] {feature}/{role}");
            found[0]["centroid"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect()
        };
        assert!(close(at("well", "floor")[2], 10.0, 1e-9));
        let floor = at("notch", "floor");
        assert!(
            close(floor[0], 0.0, 1e-9)
                && close(floor[1], -26.0, 1e-9)
                && close(floor[2], 4.0, 1e-9)
        );
        assert_eq!(rig.commit(&digest(&report), "r1", "faces").0, 0);

        // A thicker plate lifts the boss and the well with its top face.
        let thicker = json!([
            { "op": "set_parameter", "id": "plate.thickness", "value": 12.0, "unit": "mm" },
        ]);
        let report = rig.dry_run(&tx("r2", &thicker));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        let exact = plate_volume(100.0, 60.0, 12.0, 6.0) + added;
        assert!(close(volume(&report), exact, 1e-9 * exact));
        let moved = report["measurements"]["faces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["feature"] == "well" && f["role"] == "floor")
            .unwrap()["centroid"][2]
            .as_f64();
        assert!(close(moved.unwrap(), 14.0, 1e-9));
        assert_eq!(rig.commit(&digest(&report), "r2", "thicker").0, 0);

        let export = rig.ok(&["export", "--document", "plate", "--revision", "r3"], None);
        assert_eq!(export["validation"]["passed"], true, "[{backend}] {:#}", export["validation"]);
        assert_eq!(export["validation"]["oracle"], "kernel_cross_check");
        // What the kernel built is also the solid the document describes, point by point.
        let intent = &export["validation"]["intent"];
        assert_eq!(
            (intent["method"].as_str(), intent["passed"].as_bool()),
            (Some("point_membership"), Some(true))
        );
        assert!(
            intent["compared"].as_u64().unwrap() > 3000 && intent["disagreements"] == 0,
            "{intent:#}"
        );

        // What cannot be sketched on, or built from such a sketch, says why.
        let wall = add(fixed_sketch("bad", Some(reference("plate.holes", "wall")), &square(1.0)));
        let f = rig.fail(&["dry-run", "-"], Some(&tx("r3", &json!([wall]))));
        assert_eq!(f["code"], "UNSUPPORTED_OPERATION", "{f:#}");
        let lifted =
            json!([add(json!({ "id": "again", "version": 1, "type": "extrude", "depth": 2.0,
            "profile": reference("boss.sketch", "outline") }))]);
        let f = rig.fail(&["dry-run", "-"], Some(&tx("r3", &lifted)));
        assert_eq!(f["code"], "UNSUPPORTED_OPERATION", "{f:#}");
    }
}

/// Sketch planes beyond the faces of the first solid: a round hole in a side
/// face, an island on a pocket's floor, a plane at an angle, and an offset.
#[test]
fn sketches_on_a_pocket_floor_an_angled_plane_and_an_offset_plane() {
    let square = |cx: f64, cy: f64, half: f64| {
        [
            [cx - half, cy - half],
            [cx + half, cy - half],
            [cx + half, cy + half],
            [cx - half, cy + half],
        ]
    };
    let mut right = reference("plate.extrude", "side");
    right["select"] = json!({ "index": 1 });
    // A circle is two points joined by two arcs about one centre.
    let mut circle =
        fixed_sketch("port.sketch", Some(right), &[[28.0, 4.0], [32.0, 4.0], [30.0, 4.0]]);
    circle["profiles"] = json!({ "outline": ["p0", "p1"] });
    circle["arcs"] = json!([
        { "from": "p0", "to": "p1", "center": "p2" }, { "from": "p1", "to": "p0", "center": "p2" },
    ]);
    let mut tilted = fixed_sketch("slot.sketch", None, &square(0.0, 0.0, 2.0));
    tilted["plane"] =
        json!({ "origin": [-5.0, 0.0, "plate.thickness + 22"], "x": [0, 2, 0], "y": [-1, 0, 1] });
    let mut raised = fixed_sketch(
        "dimple.sketch",
        Some(reference("plate.extrude", "end_cap")),
        &square(22.0, 0.0, 2.0),
    );
    raised["offset"] = json!(5.0);
    let (top, floor) = (reference("plate.extrude", "end_cap"), reference("well", "floor"));
    let pocket = |id: &str, target: &str, sketch: &str, depth: f64| {
        add(json!({ "id": id, "version": 1, "type": "pocket", "depth": depth,
            "target": reference(target, "body"), "profile": reference(sketch, "outline") }))
    };
    let ops = json!([
        add(circle),
        pocket("port", "plate.holes", "port.sketch", 5.0),
        add(fixed_sketch("well.sketch", Some(top), &square(0.0, 0.0, 12.0))),
        pocket("well", "port", "well.sketch", 4.0),
        add(fixed_sketch("island.sketch", Some(floor), &square(0.0, 0.0, 3.0))),
        add(json!({ "id": "island", "version": 1, "type": "boss", "height": 2.0,
            "target": reference("well", "body"),
            "profile": reference("island.sketch", "outline") })),
        add(tilted),
        pocket("slot", "island", "slot.sketch", 60.0),
        add(raised),
        pocket("dimple", "slot", "dimple.sketch", 7.0),
        { "op": "set_name", "name": "plate.body", "reference": reference("dimple", "body") },
    ]);
    let tx = |base: &str, ops: &Value| {
        json!({
            "schema_version": 1, "document": "plate", "base_revision": base, "operations": ops,
            "checks": [{ "kind": "valid_solid", "body": "plate.body" }],
        })
        .to_string()
    };
    // The slot is a square prism through a slab at 45 degrees: its section widens by root 2.
    let changed =
        |t: f64| -PI * 4.0 * 5.0 - 576.0 * 4.0 + 36.0 * 2.0 - 16.0 * t * 2f64.sqrt() - 16.0 * 2.0;
    for backend in backends() {
        let rig = Rig::with_fixture("planes", &backend, "plate", "1");
        let supported =
            rig.ok(&["inspect", "plate"], None)["geometry_backend"]["supported_features"].clone();
        if !supported.as_array().unwrap().iter().any(|f| f == "pocket") {
            continue;
        }
        let report = rig.dry_run(&tx("r1", &ops));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        let volume =
            |r: &Value| check(r, "valid_solid")["evidence"]["volume"]["value"].as_f64().unwrap();
        let exact = plate_volume(100.0, 60.0, 8.0, 6.0) + changed(8.0);
        assert!(close(volume(&report), exact, 1e-9 * exact), "{} vs {exact}", volume(&report));
        let faces = report["measurements"]["faces"].as_array().unwrap();
        assert!(faces.iter().all(|f| f["role"] != "unknown" && f["feature"] != ""), "{faces:#?}");
        let top =
            faces.iter().find(|f| f["feature"] == "island" && f["role"] == "end_cap").unwrap();
        assert!(close(top["centroid"][2].as_f64().unwrap(), 6.0, 1e-9), "{top:#}");
        assert_eq!(rig.commit(&digest(&report), "r1", "planes").0, 0);
        let export = rig.ok(&["export", "--document", "plate", "--revision", "r2"], None);
        let intent = &export["validation"]["intent"];
        assert_eq!(export["validation"]["passed"], true, "[{backend}] {:#}", export["validation"]);
        assert_eq!(
            (intent["method"].as_str(), intent["disagreements"].as_u64()),
            (Some("point_membership"), Some(0))
        );

        // A thicker plate: every plane follows, the angled one through its expression.
        let thicker = json!([
            { "op": "set_parameter", "id": "plate.thickness", "value": 10.0, "unit": "mm" },
        ]);
        let report = rig.dry_run(&tx("r2", &thicker));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        let exact = plate_volume(100.0, 60.0, 10.0, 6.0) + changed(10.0);
        assert!(close(volume(&report), exact, 1e-9 * exact), "{} vs {exact}", volume(&report));

        // A plane cannot be given twice over, or by two parallel directions.
        let mut twice =
            fixed_sketch("bad", Some(reference("well", "floor")), &square(0.0, 0.0, 1.0));
        twice["plane"] = json!({ "origin": [0, 0, 0], "x": [1, 0, 0], "y": [0, 1, 0] });
        let f = rig.fail(&["dry-run", "-"], Some(&tx("r2", &json!([add(twice)]))));
        assert_eq!(f["code"], "INVALID_VALUE", "{f:#}");
        let mut flat = fixed_sketch("bad", None, &square(0.0, 0.0, 1.0));
        flat["plane"] = json!({ "origin": [0, 0, 0], "x": [1, 0, 0], "y": [2, 0, 0] });
        let f = rig.fail(&["dry-run", "-"], Some(&tx("r2", &json!([add(flat)]))));
        assert_eq!(f["code"], "INVALID_VALUE", "{f:#}");
    }
}

/// A block with rounded corners whose bottom edge is rounded all the way
/// round, and the same hollowed. Round a corner the kernel writes the fillet
/// as a spline swept about the corner's axis, and the hollow's inside as a
/// surface set off from that: the second reader must read both.
#[test]
fn a_rounded_edge_round_a_rounded_corner_is_exported_solid_and_hollowed() {
    let (w, l, h, corner, edge) = (60.0, 40.0, 30.0, 8.0, 5.0);
    let face = |feature: &str, role: &str| json!({ "feature": feature, "role": role });
    let mut corners = reference("block", "corner");
    corners["expect"] = json!(4);
    let shape = |hollow: bool| {
        let mut ops = vec![
            add(fixed_sketch("outline", None, &[[0.0, 0.0], [w, 0.0], [w, l], [0.0, l]])),
            add(json!({ "id": "block", "version": 1, "type": "extrude", "depth": h,
                "profile": reference("outline", "outline") })),
            add(json!({ "id": "round", "version": 1, "type": "fillet", "radius": corner,
                "target": reference("block", "body"), "corners": corners })),
            add(json!({ "id": "foot", "version": 1, "type": "edge_fillet", "radius": edge,
                "target": reference("round", "body"),
                "edges": [[face("block", "start_cap"), face("block", "side")],
                          [face("block", "start_cap"), face("round", "fillet")]] })),
        ];
        let mut last = "foot";
        if hollow {
            ops.push(add(json!({ "id": "hollow", "version": 1, "type": "shell", "thickness": 2.0,
                "target": reference("foot", "body"), "open": [face("block", "end_cap")] })));
            last = "hollow";
        }
        ops.push(json!({ "op": "set_name", "name": "body", "reference": reference(last, "body") }));
        ops.push(json!({ "op": "add_output",
            "output": { "id": "step", "kind": "step", "source": "body" } }));
        ops
    };
    // The block, less its corners, less what rounding the bottom edge takes: along the
    // straight runs a strip of section (1 - pi/4) r^2, and round the corners the same
    // section turned about the corner's axis, at its centroid's distance from it (Pappus).
    let solid = |w: f64, l: f64, h: f64, corner: f64, edge: f64| {
        let section = (1.0 - PI / 4.0) * edge * edge;
        let centroid = edge * (10.0 - 3.0 * PI) / (3.0 * (4.0 - PI));
        let straight = 2.0 * (w - 2.0 * corner) + 2.0 * (l - 2.0 * corner);
        (w * l - (4.0 - PI) * corner * corner) * h
            - section * (straight + 2.0 * PI * (corner - centroid))
    };
    // Hollowed by 2, what is taken out is the same shape, 2 smaller every way but the top.
    let outside = solid(w, l, h, corner, edge);
    let inside = solid(w - 4.0, l - 4.0, h - 2.0, corner - 2.0, edge - 2.0);
    for backend in backends() {
        let rig = Rig::with_fixture("revolved", &backend, "plate", "1");
        let supported =
            rig.ok(&["inspect", "plate"], None)["geometry_backend"]["supported_features"].clone();
        if !supported.as_array().unwrap().iter().any(|f| f == "shell") {
            continue;
        }
        for (name, hollow, exact) in [("solid", false, outside), ("tub", true, outside - inside)] {
            rig.ok(&["create", name], None);
            let tx = json!({
                "schema_version": 1, "document": name, "base_revision": "r1",
                "operations": shape(hollow),
                "checks": [{ "kind": "valid_solid", "body": "body" }],
            });
            let report = rig.dry_run(&tx.to_string());
            assert_eq!(report["checks_passed"], true, "[{backend}] {name}: {report:#}");
            let volume =
                check(&report, "valid_solid")["evidence"]["volume"]["value"].as_f64().unwrap();
            assert!(close(volume, exact, 1e-9 * exact), "[{backend}] {name}: {volume} vs {exact}");
            let candidate = digest(&report);
            let commit = [
                "commit",
                "--document",
                name,
                "--candidate",
                &candidate,
                "--base",
                "r1",
                "--key",
                name,
            ];
            rig.ok(&commit, None);
            let export = rig.ok(&["export", "--document", name, "--revision", "r2"], None);
            let said = &export["validation"];
            assert_eq!(said["passed"], true, "[{backend}] {name}: {said:#}");
            let read = said["comparisons"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["name"] == "volume")
                .unwrap()["actual"]
                .as_f64()
                .unwrap();
            // The reader's own sum over the file's faces, against the volume worked by hand.
            assert!(close(read, exact, 1e-6 * exact), "[{backend}] {name}: read {read} vs {exact}");
        }
    }
}

/// Edges named by the two faces that meet there: a chamfer round the top of
/// the plate and a fillet along one bottom edge.
#[test]
fn edges_between_named_faces_are_chamfered_and_filleted() {
    let face = |role: &str| json!({ "feature": "plate.extrude", "role": role });
    let mut front = face("side");
    front["index"] = json!(0);
    let ops = json!([
        add(json!({ "id": "bevel", "version": 1, "type": "chamfer", "distance": 1.0,
            "target": reference("plate.holes", "body"),
            "edges": [[face("end_cap"), face("side")]] })),
        add(json!({ "id": "round", "version": 1, "type": "edge_fillet", "radius": 2.0,
            "target": reference("bevel", "body"), "edges": [[face("start_cap"), front]] })),
        { "op": "set_name", "name": "plate.body", "reference": reference("round", "body") },
    ]);
    let tx = |base: &str, ops: &Value| {
        json!({
            "schema_version": 1, "document": "plate", "base_revision": base, "operations": ops,
            "checks": [{ "kind": "valid_solid", "body": "plate.body" }],
        })
        .to_string()
    };
    // A bevel d round a W x H top removes d^2 (W + H) - 4 d^3 / 3; a fillet r
    // along an edge of length W removes (1 - pi / 4) r^2 W.
    let exact =
        plate_volume(100.0, 60.0, 8.0, 6.0) - (160.0 - 4.0 / 3.0) - (1.0 - PI / 4.0) * 400.0;
    for backend in backends() {
        let rig = Rig::with_fixture("blends", &backend, "plate", "1");
        let supported =
            rig.ok(&["inspect", "plate"], None)["geometry_backend"]["supported_features"].clone();
        if !supported.as_array().unwrap().iter().any(|f| f == "chamfer") {
            let f = rig.fail(&["dry-run", "-"], Some(&tx("r1", &ops)));
            assert_eq!(f["code"], "UNSUPPORTED_OPERATION", "[{backend}] {f:#}");
            continue;
        }
        let report = rig.dry_run(&tx("r1", &ops));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        let volume = check(&report, "valid_solid")["evidence"]["volume"]["value"].as_f64().unwrap();
        assert!(close(volume, exact, 1e-9 * exact), "[{backend}] {volume} vs {exact}");
        let faces = report["measurements"]["faces"].as_array().unwrap();
        assert!(faces.iter().all(|f| f["role"] != "unknown" && f["feature"] != ""), "{faces:#?}");
        let count = |feature: &str, role: &str| {
            faces.iter().filter(|f| f["feature"] == feature && f["role"] == role).count()
        };
        assert_eq!((count("bevel", "chamfer"), count("round", "fillet")), (4, 1));
        assert_eq!(rig.commit(&digest(&report), "r1", "blends").0, 0);
        let export = rig.ok(&["export", "--document", "plate", "--revision", "r2"], None);
        assert_eq!(export["validation"]["passed"], true, "[{backend}] {:#}", export["validation"]);
        // There is no point-by-point model of a blend, and this plate is too thin
        // to have an interior clear of them: the export says it checked nothing.
        assert_eq!(export["validation"]["intent"]["method"], "unavailable");
        assert_eq!(export["validation"]["intent"]["checked"], false);

        // Faces that share no edge, and a face of a feature that is not there.
        let apart = json!([add(
            json!({ "id": "no", "version": 1, "type": "chamfer", "distance": 1.0,
            "target": reference("round", "body"), "edges": [[face("end_cap"), face("start_cap")]] })
        )]);
        let f = rig.fail(&["dry-run", "-"], Some(&tx("r2", &apart)));
        assert!(f["message"].as_str().unwrap().contains("share no edge"), "{f:#}");
        let ghost =
            json!([add(json!({ "id": "no", "version": 1, "type": "edge_fillet", "radius": 1.0,
            "target": reference("round", "body"),
            "edges": [[face("end_cap"), { "feature": "ghost", "role": "side" }]] }))]);
        let f = rig.fail(&["dry-run", "-"], Some(&tx("r2", &ghost)));
        assert_eq!(f["code"], "MISSING_REFERENCE", "{f:#}");
        // A role the feature does not produce is refused with the roles it does.
        let chamfer = |a: Value, b: Value| {
            json!([add(json!({ "id": "no", "version": 1, "type": "chamfer", "distance": 1.0,
                "target": reference("round", "body"), "edges": [[a, b]] }))])
        };
        let f = rig.fail(&["dry-run", "-"], Some(&tx("r2", &chamfer(face("top"), face("side")))));
        assert_eq!(f["code"], "INVALID_VALUE", "{f:#}");
        assert_eq!(f["details"]["face_roles"], json!(["start_cap", "end_cap", "side"]));
        // A face is not a reference: a `select` on it is refused, not ignored.
        let mut picky = face("side");
        picky["select"] = json!({ "index": 0 });
        let f = rig.fail(&["dry-run", "-"], Some(&tx("r2", &chamfer(face("end_cap"), picky))));
        assert_eq!(f["code"], "MALFORMED_REQUEST", "{f:#}");
    }
}

/// A box hollowed to a cup, and features repeated in a circle and in a row.
#[test]
fn a_shell_and_patterns_of_pockets_and_bosses() {
    let square = |cx: f64, cy: f64, half: f64| {
        [
            [cx - half, cy - half],
            [cx + half, cy - half],
            [cx + half, cy + half],
            [cx - half, cy + half],
        ]
    };
    let top = || Some(reference("plate.extrude", "end_cap"));
    let mut circle = fixed_sketch("dot.sketch", top(), &[[18.0, 0.0], [22.0, 0.0], [20.0, 0.0]]);
    circle["profiles"] = json!({ "outline": ["p0", "p1"] });
    circle["arcs"] = json!([
        { "from": "p0", "to": "p1", "center": "p2" }, { "from": "p1", "to": "p0", "center": "p2" },
    ]);
    let ops = json!([
        add(circle),
        add(json!({ "id": "dot", "version": 1, "type": "pocket", "depth": 3.0,
            "target": reference("plate.holes", "body"),
            "profile": reference("dot.sketch", "outline") })),
        add(json!({ "id": "dots", "version": 1, "type": "pattern",
            "target": reference("dot", "body"), "of": reference("dot", "body"),
            "layout": { "kind": "circular", "center": [0, 0], "count": 6 } })),
        add(fixed_sketch("stud.sketch", top(), &square(-30.0, -25.0, 2.0))),
        add(json!({ "id": "stud", "version": 1, "type": "boss", "height": 3.0,
            "target": reference("dots", "body"), "profile": reference("stud.sketch", "outline") })),
        add(json!({ "id": "studs", "version": 1, "type": "pattern",
            "target": reference("stud", "body"), "of": reference("stud", "body"),
            "layout": { "kind": "linear", "dx": "holes.spacing_x / 8", "dy": 0, "count": 7 } })),
        { "op": "set_name", "name": "plate.body", "reference": reference("studs", "body") },
    ]);
    let tx = |doc: &str, base: &str, ops: &Value, body: &str| {
        json!({
            "schema_version": 1, "document": doc, "base_revision": base, "operations": ops,
            "checks": [{ "kind": "valid_solid", "body": body }],
        })
        .to_string()
    };
    for backend in backends() {
        let rig = Rig::with_fixture("patterns", &backend, "plate", "1");
        let supported =
            rig.ok(&["inspect", "plate"], None)["geometry_backend"]["supported_features"].clone();
        if !supported.as_array().unwrap().iter().any(|f| f == "shell") {
            continue;
        }
        let report = rig.dry_run(&tx("plate", "r1", &ops, "plate.body"));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        let volume =
            |r: &Value| check(r, "valid_solid")["evidence"]["volume"]["value"].as_f64().unwrap();
        let exact = plate_volume(100.0, 60.0, 8.0, 6.0) - 6.0 * PI * 4.0 * 3.0 + 7.0 * 16.0 * 3.0;
        assert!(close(volume(&report), exact, 1e-9 * exact), "{} vs {exact}", volume(&report));
        let faces = report["measurements"]["faces"].as_array().unwrap();
        assert!(faces.iter().all(|f| f["role"] != "unknown" && f["feature"] != ""), "{faces:#?}");
        // Five more floors and six more tops, each traced to its pattern and in its place.
        let of = |feature: &str, role: &str| -> Vec<&Value> {
            faces.iter().filter(|f| f["feature"] == feature && f["role"] == role).collect()
        };
        assert_eq!((of("dots", "floor").len(), of("studs", "end_cap").len()), (5, 6));
        let last = of("studs", "end_cap")
            .iter()
            .map(|f| f["centroid"][0].as_f64().unwrap())
            .fold(-1e9, f64::max);
        assert!(close(last, 30.0, 1e-9), "{last}");
        assert_eq!(rig.commit(&digest(&report), "r1", "patterns").0, 0);
        // The copies are checked point by point like any other feature.
        let export = rig.ok(&["export", "--document", "plate", "--revision", "r2"], None);
        let intent = &export["validation"]["intent"];
        assert_eq!(
            (intent["method"].as_str(), intent["passed"].as_bool()),
            (Some("point_membership"), Some(true))
        );

        // A pattern needs at least two, and something it knows how to repeat.
        let mut one = ops[2]["feature"].clone();
        one["id"] = json!("again");
        one["target"] = reference("studs", "body");
        let refused = |feature: Value| {
            let ops = json!([add(feature)]);
            rig.fail(&["dry-run", "-"], Some(&tx("plate", "r2", &ops, "plate.body")))
        };
        let mut single = one.clone();
        single["layout"]["count"] = json!(1);
        let f = refused(single);
        assert_eq!(f["code"], "INVALID_VALUE", "{f:#}");
        assert!(f["message"].as_str().unwrap().contains("at least 2"), "{f:#}");
        let mut holes = one.clone();
        holes["of"] = reference("plate.holes", "body");
        assert_eq!(refused(holes)["code"], "UNSUPPORTED_OPERATION");
        // A pattern cannot be repeated, and a copy that misses the body is not dropped quietly.
        let mut nested = one.clone();
        nested["of"] = reference("dots", "body");
        assert_eq!(refused(nested)["code"], "UNSUPPORTED_OPERATION");
        let mut astray = one.clone();
        astray["layout"] = json!({ "kind": "linear", "dx": 200, "dy": 0, "count": 2 });
        let f = refused(astray);
        assert!(f["message"].as_str().unwrap().contains("removes nothing"), "{f:#}");
        // A feature works on the body as it now is, not as an earlier feature left it.
        let mut stale = one.clone();
        stale["target"] = reference("dot", "body");
        let f = refused(stale);
        assert_eq!(f["code"], "INVALID_VALUE", "{f:#}");
        assert!(f["message"].as_str().unwrap().contains("studs"), "{f:#}");
        // A misspelt field is refused, not ignored.
        let mut typo = one.clone();
        typo["layout"]["cuont"] = json!(4);
        assert_eq!(refused(typo)["code"], "MALFORMED_REQUEST");
        let mut typo = fixed_sketch("typo", None, &square(0.0, 0.0, 1.0));
        typo["ofset"] = json!(3.0);
        let f = refused(typo);
        assert_eq!(f["code"], "MALFORMED_REQUEST");
        // The error says which operation and which field, not only a line and column.
        assert_eq!(f["details"]["path"], "operations[0]", "{f:#}");
        assert!(f["message"].as_str().unwrap().contains("ofset"), "{f:#}");
        // A brief report carries a count in place of the list of faces.
        let nothing = tx("plate", "r2", &json!([]), "plate.body");
        let brief = rig.ok(&["dry-run", "--brief", "-"], Some(&nothing));
        assert!(brief["measurements"]["faces"]["count"].as_u64().unwrap() > 20, "{brief:#}");

        // A cup: a 40 x 30 x 20 block opened at the top, with walls 2 thick.
        rig.ok(&["create", "cup"], None);
        let cup = json!([
            add(fixed_sketch("base", None, &[[0.0, 0.0], [40.0, 0.0], [40.0, 30.0], [0.0, 30.0]])),
            add(json!({ "id": "block", "version": 1, "type": "extrude", "depth": 20.0,
                "profile": reference("base", "outline") })),
            add(json!({ "id": "hollow", "version": 1, "type": "shell", "thickness": 2.0,
                "target": reference("block", "body"),
                "open": [{ "feature": "block", "role": "end_cap" }] })),
            { "op": "set_name", "name": "body", "reference": reference("hollow", "body") },
        ]);
        let report = rig.dry_run(&tx("cup", "r1", &cup, "body"));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        let exact = 24000.0 - 36.0 * 26.0 * 18.0;
        assert!(close(volume(&report), exact, 1e-9 * exact), "{} vs {exact}", volume(&report));
        let faces = report["measurements"]["faces"].as_array().unwrap();
        assert!(faces.iter().all(|f| f["role"] != "unknown" && f["feature"] != ""), "{faces:#?}");
        assert_eq!(
            faces.iter().filter(|f| f["feature"] == "hollow" && f["role"] == "shell").count(),
            5
        );
        // Walls thicker than the block are refused.
        let mut thick = cup.clone();
        thick[2]["feature"]["thickness"] = json!(25.0);
        let f = rig.fail(&["dry-run", "-"], Some(&tx("cup", "r1", &thick, "body")));
        assert!(f["message"].as_str().unwrap().contains("shell"), "{f:#}");
    }
}

/// A loft between two sketches and a profile carried along a path, each
/// designed from an empty document.
#[test]
fn a_loft_between_profiles_and_a_sweep_along_a_path() {
    let square = |half: f64| [[-half, -half], [half, -half], [half, half], [-half, half]];
    let tx = |doc: &str, base: &str, ops: &Value| {
        json!({
            "schema_version": 1, "document": doc, "base_revision": base, "operations": ops,
            "checks": [{ "kind": "valid_solid", "body": "body" }],
        })
        .to_string()
    };
    for backend in backends() {
        let rig = Rig::new("loft", &backend);
        let supported =
            rig.ok(&["inspect", "plate"], None)["geometry_backend"]["supported_features"].clone();
        if !supported.as_array().unwrap().iter().any(|f| f == "loft") {
            continue;
        }
        let volume =
            |r: &Value| check(r, "valid_solid")["evidence"]["volume"]["value"].as_f64().unwrap();
        let commit = |doc: &str, report: &Value, base: &str| {
            let args =
                ["commit", "--document", doc, "--candidate", &digest(report), "--base", base];
            rig.run(&[&args[..], &["--key", "k"]].concat(), None).0
        };

        // A frustum: a 20 square at the bottom to a 10 square, `height` above it.
        rig.ok(&["create", "horn"], None);
        let mut upper = fixed_sketch("upper", None, &square(5.0));
        upper["offset"] = json!("height");
        let horn = json!([
            { "op": "add_parameter", "id": "height", "parameter": { "value": 12.0, "unit": "mm" } },
            add(fixed_sketch("lower", None, &square(10.0))),
            add(upper),
            add(json!({ "id": "horn", "version": 1, "type": "loft",
                "profiles": [reference("lower", "outline"), reference("upper", "outline")] })),
            { "op": "set_name", "name": "body", "reference": reference("horn", "body") },
        ]);
        let report = rig.dry_run(&tx("horn", "r1", &horn));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        let exact = 12.0 / 3.0 * (400.0 + 100.0 + 200.0);
        assert!(close(volume(&report), exact, 1e-9 * exact), "{} vs {exact}", volume(&report));
        let faces = report["measurements"]["faces"].as_array().unwrap();
        assert!(
            faces.iter().all(|f| f["role"] != "unknown" && f["feature"] == "horn"),
            "{faces:#?}"
        );
        assert_eq!(commit("horn", &report, "r1"), 0);
        // A loft between parallel planes has a point-by-point model, and the kernel agrees with it.
        let export = rig.ok(&["export", "--document", "horn", "--revision", "r2"], None);
        let intent = &export["validation"]["intent"];
        assert_eq!(
            (intent["method"].as_str(), intent["passed"].as_bool()),
            (Some("point_membership"), Some(true))
        );
        assert!(intent["inside"].as_u64().unwrap() > 500, "{intent:#}");
        // Profiles with different numbers of points cannot be joined corner to corner.
        let odd = json!([
            add(fixed_sketch("tip", None, &[[-1.0, -1.0], [1.0, -1.0], [0.0, 1.0]])),
            { "op": "replace_feature", "feature": { "id": "horn", "version": 1, "type": "loft",
                "profiles": [reference("lower", "outline"), reference("tip", "outline")] } },
        ]);
        let f = rig.fail(&["dry-run", "-"], Some(&tx("horn", "r2", &odd)));
        assert_eq!(f["code"], "INVALID_VALUE", "{f:#}");
        // Profiles that run opposite ways, start at opposite corners, or share a plane
        // would fold the solid; each is refused before a kernel sees it.
        let s5 = square(5.0);
        let folded: [(&str, Vec<[f64; 2]>, Value); 3] = [
            ("line up", s5.iter().rev().copied().collect(), json!("height")),
            ("line up", vec![s5[2], s5[3], s5[0], s5[1]], json!("height")),
            ("same plane", s5.to_vec(), json!(0.0)),
        ];
        for (why, points, offset) in folded {
            let mut upper = fixed_sketch("upper", None, &points);
            upper["offset"] = offset;
            let ops = json!([{ "op": "replace_feature", "feature": upper }]);
            let f = rig.fail(&["dry-run", "-"], Some(&tx("horn", "r2", &ops)));
            assert_eq!(f["code"], "INVALID_VALUE", "{f:#}");
            assert!(f["message"].as_str().unwrap().contains(why), "{f:#}");
        }

        // A 4 x 4 bar along +X for 30, then +Y for 20.
        rig.ok(&["create", "rail"], None);
        let mut route = fixed_sketch("route", None, &[[0.0, 0.0], [30.0, 0.0], [30.0, 20.0]]);
        route["profiles"] = json!({});
        route["point_sets"] = json!({ "path": ["p0", "p1", "p2"] });
        let mut section = fixed_sketch("section", None, &square(2.0));
        section["plane"] = json!({ "origin": [0, 0, 0], "x": [0, 1, 0], "y": [0, 0, 1] });
        let mut path = reference("route", "path");
        path["expect"] = json!(3);
        let rail = json!([
            add(route),
            add(section.clone()),
            add(json!({ "id": "rail", "version": 1, "type": "sweep_path",
                "profile": reference("section", "outline"), "path": path })),
            { "op": "set_name", "name": "body", "reference": reference("rail", "body") },
        ]);
        let report = rig.dry_run(&tx("rail", "r1", &rail));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        assert!(close(volume(&report), 800.0, 1e-6), "{}", volume(&report));
        let faces = report["measurements"]["faces"].as_array().unwrap();
        assert!(
            faces.iter().all(|f| f["role"] != "unknown" && f["feature"] == "rail"),
            "{faces:#?}"
        );
        assert_eq!(commit("rail", &report, "r1"), 0);
        let export = rig.ok(&["export", "--document", "rail", "--revision", "r2"], None);
        assert_eq!(export["validation"]["passed"], true, "[{backend}] {:#}", export["validation"]);
        // The sweep has a point-by-point model too, and the kernel agrees with it.
        let intent = &export["validation"]["intent"];
        assert_eq!(intent["method"], "point_membership", "{intent:#}");
        assert!(intent["inside"].as_u64().unwrap() > 100 && intent["disagreements"] == 0);
        // A profile that does not face along the path is refused, with the reason.
        section["plane"] = json!({ "origin": [0, 0, 0], "x": [1, 0, 0], "y": [0, 1, 0] });
        let skew = json!([{ "op": "replace_feature", "feature": section }]);
        let f = rig.fail(&["dry-run", "-"], Some(&tx("rail", "r2", &skew)));
        assert_eq!(f["code"], "INVALID_VALUE", "{f:#}");
        assert!(f["message"].as_str().unwrap().contains("square"), "{f:#}");
    }
}

/// A body started on a tilted plane, with the tilt and a pattern's count as
/// parameters, holes in its top face, and one edge picked out for a chamfer.
#[test]
fn a_tilted_body_with_parametric_angle_and_count_and_holes_in_a_face() {
    let top = || Some(reference("base", "end_cap"));
    let points_only = |id: &str, role: &str, at: &[[f64; 2]]| {
        let mut sketch = fixed_sketch(id, top(), at);
        let names: Vec<String> = (0..at.len()).map(|i| format!("p{i}")).collect();
        sketch["profiles"] = json!({});
        sketch["point_sets"] = json!({ role: names });
        sketch
    };
    let mut base = fixed_sketch(
        "base.sketch",
        None,
        &[[-20.0, -20.0], [20.0, -20.0], [20.0, 20.0], [-20.0, 20.0]],
    );
    base["plane"] =
        json!({ "origin": [0, 0, 0], "x": ["cos(tilt)", 0, "-sin(tilt)"], "y": [0, 1, 0] });
    let holes = |id: &str, target: &str, sketch: &str, diameter: f64, depth: Option<f64>| {
        let mut centers = reference(sketch, "at");
        centers["expect"] = json!(2);
        let mut f = json!({ "id": id, "version": 1, "type": "hole_pattern", "diameter": diameter,
            "target": reference(target, "body"), "centers": centers });
        if let Some(depth) = depth {
            f["depth"] = json!(depth);
        }
        add(f)
    };
    let (s30, c30) = (0.5, 3f64.sqrt() / 2.0);
    let stud = [[-16.5, -16.5], [-13.5, -16.5], [-13.5, -13.5], [-16.5, -13.5]];
    let ops = json!([
        { "op": "add_parameter", "id": "tilt", "parameter": { "value": 30.0, "unit": "deg" } },
        { "op": "add_parameter", "id": "n", "parameter": { "value": 4.0, "unit": "count" } },
        { "op": "add_parameter", "id": "size", "parameter": { "value": 40.0, "unit": "mm" } },
        { "op": "add_parameter", "id": "diagonal",
          "parameter": { "expr": "sqrt(2) * size", "unit": "mm" } },
        add(base),
        add(json!({ "id": "base", "version": 1, "type": "extrude", "depth": 30.0,
            "profile": reference("base.sketch", "outline") })),
        add(points_only("blind.at", "at", &[[-10.0, 0.0], [10.0, 0.0]])),
        holes("blind", "base", "blind.at", 6.0, Some(8.0)),
        add(points_only("through.at", "at", &[[0.0, -12.0], [0.0, 12.0]])),
        holes("through", "blind", "through.at", 4.0, None),
        add(fixed_sketch("stud.sketch", top(), &stud)),
        add(json!({ "id": "stud", "version": 1, "type": "boss", "height": 2.0,
            "target": reference("through", "body"),
            "profile": reference("stud.sketch", "outline") })),
        add(json!({ "id": "studs", "version": 1, "type": "pattern",
            "target": reference("stud", "body"), "of": reference("stud", "body"),
            "layout": { "kind": "linear", "dx": "size / 4", "dy": 0, "count": "n" } })),
        // Of the four sides, the one whose centre is nearest this point: the side on y = -20.
        add(json!({ "id": "bevel", "version": 1, "type": "chamfer", "distance": 1.0,
            "target": reference("studs", "body"), "edges": [[
                { "feature": "base", "role": "end_cap" },
                { "feature": "base", "role": "side", "nearest": [15.0 * s30, -20.0, 15.0 * c30] },
            ]] })),
        { "op": "set_name", "name": "body", "reference": reference("bevel", "body") },
    ]);
    let tx = |base: &str, ops: &Value| {
        json!({
            "schema_version": 1, "document": "wedge", "base_revision": base, "operations": ops,
            "checks": [{ "kind": "valid_solid", "body": "body" }],
        })
        .to_string()
    };
    let exact =
        |studs: f64| 48000.0 - 2.0 * PI * 9.0 * 8.0 - 2.0 * PI * 4.0 * 30.0 + studs * 18.0 - 20.0;
    for backend in backends() {
        let rig = Rig::new("wedge", &backend);
        let supported =
            rig.ok(&["inspect", "plate"], None)["geometry_backend"]["supported_features"].clone();
        if !supported.as_array().unwrap().iter().any(|f| f == "chamfer") {
            continue;
        }
        rig.ok(&["create", "wedge"], None);
        let report = rig.dry_run(&tx("r1", &ops));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        let volume =
            |r: &Value| check(r, "valid_solid")["evidence"]["volume"]["value"].as_f64().unwrap();
        assert!(
            close(volume(&report), exact(4.0), 1e-9 * exact(4.0)),
            "{} vs {}",
            volume(&report),
            exact(4.0)
        );
        // The body leans: its top face looks along (sin 30, 0, cos 30).
        let faces = report["measurements"]["faces"].as_array().unwrap();
        assert!(faces.iter().all(|f| f["role"] != "unknown" && f["feature"] != ""), "{faces:#?}");
        let top_face =
            faces.iter().find(|f| f["feature"] == "base" && f["role"] == "end_cap").unwrap();
        assert!(close(top_face["normal"][0].as_f64().unwrap(), s30, 1e-9), "{top_face:#}");
        assert_eq!(faces.iter().filter(|f| f["feature"] == "bevel").count(), 1);
        let commit = |report: &Value, base: &str| {
            let args =
                ["commit", "--document", "wedge", "--candidate", &digest(report), "--base", base];
            rig.run(&[&args[..], &["--key", base]].concat(), None).0
        };
        assert_eq!(commit(&report, "r1"), 0);
        // The part is thick enough to be checked point by point away from the bevel.
        let export = rig.ok(&["export", "--document", "wedge", "--revision", "r2"], None);
        let intent = &export["validation"]["intent"];
        assert_eq!(
            (intent["method"].as_str(), intent["passed"].as_bool()),
            (Some("point_membership"), Some(true))
        );
        assert!(intent["inside"].as_u64().unwrap() > 300, "{intent:#}");
        assert!(intent["note"].as_str().unwrap().contains("left out"), "{intent:#}");

        // The angle and the count are parameters like any other.
        let edit = json!([
            { "op": "set_parameter", "id": "tilt", "value": 45.0, "unit": "deg" },
            { "op": "set_parameter", "id": "n", "value": 3.0, "unit": "count" },
        ]);
        let report = rig.dry_run(&tx("r2", &edit));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        assert!(close(volume(&report), exact(3.0), 1e-9 * exact(3.0)), "{}", volume(&report));
        let faces = report["measurements"]["faces"].as_array().unwrap();
        let top_face =
            faces.iter().find(|f| f["feature"] == "base" && f["role"] == "end_cap").unwrap();
        assert!(close(top_face["normal"][0].as_f64().unwrap(), 0.5f64.sqrt(), 1e-9));
        // A count that is not whole, an angle given as a length, an unknown function.
        let refuse = |ops: Value| rig.fail(&["dry-run", "-"], Some(&tx("r2", &ops)));
        let part = json!([{ "op": "set_parameter", "id": "n", "value": 2.5, "unit": "count" }]);
        assert_eq!(refuse(part)["code"], "INVALID_VALUE");
        let length = json!([{ "op": "set_parameter", "id": "tilt", "value": 45.0, "unit": "mm" }]);
        assert_eq!(refuse(length)["code"], "UNIT_MISMATCH");
        let root = json!([{ "op": "add_parameter", "id": "bad",
            "parameter": { "expr": "root(2) * size", "unit": "mm" } }]);
        assert!(refuse(root)["message"].as_str().unwrap().contains("unknown function"));
        // Features that work along Z say what to use on a body that leans.
        let boxed = json!([add(json!({ "id": "box", "version": 1, "type": "box_cut",
            "target": reference("bevel", "body"), "min": [0, 0, 0], "max": [1, 1, 1] }))]);
        let f = refuse(boxed);
        assert_eq!(f["code"], "UNSUPPORTED_OPERATION", "{f:#}");
        assert!(f["message"].as_str().unwrap().contains("pocket"), "{f:#}");
    }
}

/// `view` writes the scene of what was asked for, and when there is no
/// viewer to show it with, says so and how to get one.
#[test]
fn view_writes_the_scene_and_names_a_missing_viewer() {
    for backend in backends() {
        let rig = Rig::new("view", &backend);
        let view = |extra: &[&str]| {
            let out = Command::new(BIN)
                .args(["--store", rig.store.to_str().unwrap(), "--backend", &backend])
                .args(["view", "--document", "plate"])
                .args(extra)
                .env("RINGWRIGHT_VIEWER", "/nowhere/ringwright-view")
                .output()
                .unwrap();
            serde_json::from_slice::<Value>(&out.stdout).unwrap()
        };
        let scene_file = rig.store.join("plate").join("view").join("scene.rwv");
        let scene = || ringwright_core::view::decode(&std::fs::read(&scene_file).unwrap()).unwrap();
        for extra in [&["--image", "unused.png"][..], &[]] {
            let v = view(extra);
            assert_eq!(v["failure"]["code"], "UNSUPPORTED_OPERATION", "[{backend}] {v:#}");
            assert!(v["failure"]["details"]["hint"].as_str().unwrap().contains("cargo build"));
            assert_eq!(scene().title, "plate r17");
            assert!(scene().triangles.len() > 100 && scene().edges.len() >= 12);
        }
        // A candidate can be looked at before it is committed.
        let wider = RFC_TRANSACTION.replace("120", "140");
        let digest = rig.dry_run(&wider)["candidate_digest"].as_str().unwrap().to_string();
        let before = scene();
        view(&["--candidate", &digest]);
        assert!(scene().title.starts_with("plate candidate "), "{}", scene().title);
        let width = |s: &ringwright_core::view::Scene| {
            let xs = s.positions.iter().map(|p| p[0]);
            xs.clone().fold(f32::MIN, f32::max) - xs.fold(f32::MAX, f32::min)
        };
        assert!((width(&scene()) - 140.0).abs() < 1e-3 && width(&before) < 139.0);
        let v = view(&["--candidate", &digest, "--revision", "r17"]);
        assert_eq!(v["failure"]["code"], "MALFORMED_REQUEST", "[{backend}] {v:#}");
        let v = view(&["--look", "sideways"]);
        assert_eq!(v["failure"]["code"], "MALFORMED_REQUEST", "[{backend}] {v:#}");
        // Nothing has been clicked; then the viewer records a click.
        assert_eq!(rig.ok(&["picked", "plate"], None)["picked"], Value::Null);
        let record = json!({ "shown": "plate r17", "point": [1.0, 2.0, 3.0], "about": "plane",
            "face": { "feature": "plate.body", "role": "end_cap" } });
        std::fs::write(scene_file.with_extension("pick.json"), record.to_string()).unwrap();
        let picked = rig.ok(&["picked", "plate"], None);
        assert_eq!(picked["picked"], record);
        let reference = json!({ "feature": "plate.body", "role": "end_cap", "select": "all",
            "expect": 1 });
        assert_eq!(picked["reference"], reference);
    }
}

/// Every face of a body the kernel can trace gets a name in the scene, and
/// each name means that face alone: a sketch placed on it lands on its plane.
#[test]
fn every_face_in_a_scene_has_a_name_that_leads_back_to_it() {
    if !backends().iter().any(|b| b == "occt") {
        return;
    }
    let rig = Rig::with_fixture("facenames", "occt", "bracket", "1");
    let shown = Command::new(BIN)
        .args(["--store", rig.store.to_str().unwrap(), "--backend", "occt"])
        .args(["view", "--document", "bracket"])
        .env("RINGWRIGHT_VIEWER", "/nowhere/ringwright-view")
        .output()
        .unwrap();
    assert!(!shown.status.success(), "there is no viewer; the scene is written all the same");
    let file = rig.store.join("bracket").join("view").join("scene.rwv");
    let scene = ringwright_core::view::decode(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(scene.face_of.len(), scene.triangles.len());
    assert!(scene.faces.len() >= 10, "{} faces", scene.faces.len());
    let mut names: Vec<&str> = scene.faces.iter().map(|f| f.name.as_str()).collect();
    assert!(names.iter().all(|n| !n.is_empty()), "every face is named: {names:#?}");
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), scene.faces.len(), "no two faces share a name");
    // Each name, turned into a reference the way `picked` does, resolves to
    // one face, and that face has the area of the triangles the scene files
    // under that name.
    std::fs::write(rig.store.join("bracket/view/scene.pick.json"), "{}").unwrap();
    let mut operations = Vec::new();
    for (at, face) in scene.faces.iter().enumerate() {
        let record = json!({ "face": serde_json::from_str::<Value>(&face.name).unwrap() });
        std::fs::write(rig.store.join("bracket/view/scene.pick.json"), record.to_string()).unwrap();
        let reference = rig.ok(&["picked", "bracket"], None)["reference"].clone();
        operations.push(json!({ "op": "add_annotation", "annotation": {
            "id": format!("face{at}"), "kind": "probe", "face": reference } }));
    }
    let tx = json!({ "schema_version": 1, "document": "bracket", "base_revision": "r1",
        "operations": operations });
    let report = rig.dry_run(&tx.to_string());
    // The fixture has annotations of its own; these are the ones added here.
    let resolved: Vec<&Value> = (report["references"].as_array().unwrap().iter())
        .filter(|r| r["kind"] == "probe")
        .collect();
    assert_eq!(resolved.len(), scene.faces.len());
    for (at, r) in resolved.iter().enumerate() {
        assert_eq!(r["annotation"], format!("face{at}"));
        let faces = r["faces"].as_array().unwrap();
        assert_eq!(faces.len(), 1, "face{at} resolves to one face: {r:#}");
        let area: f64 = (scene.triangles.iter().zip(&scene.face_of))
            .filter(|(_, f)| **f as usize == at)
            .map(|(t, _)| {
                let p = t.map(|i| scene.positions[i as usize].map(f64::from));
                let (u, v) =
                    ([0, 1, 2].map(|k| p[1][k] - p[0][k]), [0, 1, 2].map(|k| p[2][k] - p[0][k]));
                let c = [
                    u[1] * v[2] - u[2] * v[1],
                    u[2] * v[0] - u[0] * v[2],
                    u[0] * v[1] - u[1] * v[0],
                ];
                c.iter().map(|x| x * x).sum::<f64>().sqrt() / 2.0
            })
            .sum();
        let exact = faces[0]["area"].as_f64().unwrap();
        assert!((area - exact).abs() <= 0.01 * exact, "face{at}: {area} drawn, {exact} named");
    }
}

/// Of the solutions a sketch's constraints allow, the solver takes the one
/// the drawing means, and the report says what that took.
#[test]
fn a_sketch_is_solved_to_the_handedness_it_was_drawn_with() {
    let sketch = |b: [f64; 2], extra: Value| {
        let mut constraints = vec![
            json!({ "c": "fix", "p": "o", "at": [0, 0] }),
            json!({ "c": "fix", "p": "x", "at": [10, 0] }),
            json!({ "c": "distance", "a": "o", "b": "b", "value": 10 }),
            json!({ "c": "angle", "a": "o", "b": "x", "u": "o", "v": "b", "value": "lean" }),
        ];
        constraints.extend(extra.as_array().unwrap().iter().cloned());
        json!({ "id": "s", "version": 1, "type": "sketch",
            "points": { "o": [0, 0], "x": [10, 0], "b": b },
            "constraints": constraints, "profiles": {}, "point_sets": { "tip": ["b"] } })
    };
    let tx = |ops: Value| {
        json!({ "schema_version": 1, "document": "lean", "base_revision": "r1", "operations": ops })
            .to_string()
    };
    let lean = json!({ "op": "add_parameter", "id": "lean",
        "parameter": { "value": 30.0, "unit": "deg" } });
    for backend in backends() {
        let rig = Rig::new("lean", &backend);
        rig.ok(&["create", "lean"], None);
        // Drawn pointing down and to the left, where the angle's equation is
        // as well met half a turn away. The angle asked for is what comes out.
        let report = rig.dry_run(&tx(json!([lean.clone(), add(sketch([-8.0, -5.5], json!([])))])));
        let solved = &report["sketches"][0];
        assert_eq!(solved["degrees_of_freedom"], 0, "[{backend}] {solved:#}");
        assert!(solved["handedness"]["restored"].as_u64().unwrap() >= 1, "{solved:#}");
        assert!(solved["handedness"].get("forced").is_none(), "{solved:#}");
        // Pinned half a turn away, the angle cannot be had, and that is refused.
        let pin = json!([{ "c": "fix", "p": "b", "at": [-8.660254037844387, -5.0] }]);
        let f = rig.fail(
            &["dry-run", "-"],
            Some(&tx(json!([lean.clone(), add(sketch([-8.0, -5.5], pin))]))),
        );
        assert_eq!(f["code"], "BRANCH_FLIP", "[{backend}] {f:#}");
    }
}

/// A turned part designed from an empty document: a flanged bushing, then a
/// groove cut round it.
#[test]
fn a_bushing_is_revolved_from_a_section_and_grooved() {
    let section = [[5.0, 0.0], [15.0, 0.0], [15.0, 3.0], [8.0, 3.0], [8.0, 20.0], [5.0, 20.0]];
    let revolve = |angle: Option<f64>| {
        let mut f = json!({ "id": "bushing", "version": 1, "type": "revolve", "axis": "y",
            "profile": reference("section", "outline") });
        if let Some(a) = angle {
            f["angle"] = json!(a);
        }
        f
    };
    let tx = |base: &str, ops: Value| {
        json!({
            "schema_version": 1, "document": "bushing", "base_revision": base, "operations": ops,
            "checks": [{ "kind": "valid_solid", "body": "body" }],
        })
        .to_string()
    };
    let full = PI * ((225.0 - 25.0) * 3.0 + (64.0 - 25.0) * 17.0);
    for backend in backends() {
        let rig = Rig::new("bushing", &backend);
        let ops = rig.ok(&["inspect", "plate"], None)["geometry_backend"]["supported_ops"].clone();
        if !ops.as_array().unwrap().iter().any(|o| o == "sweep") {
            continue;
        }
        rig.ok(&["create", "bushing"], None);
        let commit = |report: &Value, base: &str, key: &str| {
            let args =
                ["commit", "--document", "bushing", "--candidate", &digest(report), "--base", base];
            rig.run(&[&args[..], &["--key", key]].concat(), None).0
        };
        let build = json!([
            add(fixed_sketch("section", None, &section)),
            add(revolve(None)),
            { "op": "set_name", "name": "body", "reference": reference("bushing", "body") },
            { "op": "add_output", "output": { "id": "step", "kind": "step", "source": "body" } },
        ]);
        let report = rig.dry_run(&tx("r1", build));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        let volume =
            |r: &Value| check(r, "valid_solid")["evidence"]["volume"]["value"].as_f64().unwrap();
        assert!(close(volume(&report), full, 1e-9 * full), "{} vs {full}", volume(&report));
        let faces = report["measurements"]["faces"].as_array().unwrap();
        assert_eq!(faces.len(), 6);
        assert!(
            faces.iter().all(|f| f["feature"] == "bushing" && f["role"] == "side"),
            "{faces:#?}"
        );
        let bore = faces.iter().find(|f| f["index"] == 5).unwrap();
        assert_eq!(bore["surface"], "cylinder");
        assert!(close(bore["radius"].as_f64().unwrap(), 5.0, 1e-9));
        assert_eq!(commit(&report, "r1", "build"), 0);

        // A quarter of a turn has a quarter of the volume and two flat ends.
        let quarter = json!([{ "op": "replace_feature", "feature": revolve(Some(90.0)) }]);
        let report = rig.dry_run(&tx("r2", quarter));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        assert!(close(volume(&report), full / 4.0, 1e-9 * full));
        assert_eq!(report["measurements"]["faces"].as_array().unwrap().len(), 8);

        // A groove turned out of the sleeve, round the same axis.
        let ring = [[7.0, 8.0], [8.0, 8.0], [8.0, 12.0], [7.0, 12.0]];
        let groove = json!([
            add(fixed_sketch("groove.sketch", None, &ring)),
            add(json!({ "id": "groove", "version": 1, "type": "revolve", "axis": "y",
                "operation": "cut", "target": reference("bushing", "body"),
                "profile": reference("groove.sketch", "outline") })),
            { "op": "set_name", "name": "body", "reference": reference("groove", "body") },
        ]);
        let report = rig.dry_run(&tx("r2", groove));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        let exact = full - PI * (64.0 - 49.0) * 4.0;
        assert!(close(volume(&report), exact, 1e-9 * exact), "{} vs {exact}", volume(&report));
        let faces = report["measurements"]["faces"].as_array().unwrap();
        assert!(faces.iter().all(|f| f["role"] != "unknown"), "{faces:#?}");
        assert_eq!(
            faces.iter().filter(|f| f["feature"] == "groove" && f["role"] == "wall").count(),
            3
        );
        assert_eq!(commit(&report, "r2", "groove"), 0);
        let export = rig.ok(&["export", "--document", "bushing", "--revision", "r3"], None);
        assert_eq!(export["validation"]["passed"], true, "[{backend}] {:#}", export["validation"]);
        let intent = &export["validation"]["intent"];
        assert_eq!(intent["method"], "point_membership", "{intent:#}");
        assert!(
            intent["inside"].as_u64().unwrap() > 500 && intent["disagreements"] == 0,
            "{intent:#}"
        );

        // A part turn, exported: the model and the kernel agree which way it turns.
        let part = json!([{ "op": "replace_feature", "feature": revolve(Some(135.0)) }]);
        let report = rig.dry_run(&tx("r3", part));
        assert_eq!(report["checks_passed"], true, "[{backend}] {report:#}");
        assert_eq!(commit(&report, "r3", "part"), 0);
        let export = rig.ok(&["export", "--document", "bushing", "--revision", "r4"], None);
        let intent = &export["validation"]["intent"];
        assert_eq!(intent["passed"], true, "[{backend}] {intent:#}");
        assert!(intent["inside"].as_u64().unwrap() > 200, "{intent:#}");

        // A section that crosses its axis, and an angle past a full turn, are refused.
        let across = [[-1.0, 0.0], [4.0, 0.0], [4.0, 2.0], [-1.0, 2.0]];
        let bad = json!([
            add(fixed_sketch("across", None, &across)),
            add(json!({ "id": "bad", "version": 1, "type": "revolve", "axis": "y",
                "operation": "cut", "target": reference("groove", "body"),
                "profile": reference("across", "outline") })),
        ]);
        let f = rig.fail(&["dry-run", "-"], Some(&tx("r4", bad)));
        assert_eq!(f["code"], "INVALID_VALUE", "{f:#}");
        let past = json!([{ "op": "replace_feature", "feature": revolve(Some(400.0)) }]);
        assert_eq!(rig.fail(&["dry-run", "-"], Some(&tx("r4", past)))["code"], "INVALID_VALUE");
    }
}

/// A transaction against the face-split fixture.
fn relief_tx(base: &str, ops: &[(&str, f64)]) -> String {
    let ops: Vec<Value> = ops
        .iter()
        .map(|(id, v)| json!({ "op": "set_parameter", "id": id, "value": v, "unit": "mm" }))
        .collect();
    json!({
        "schema_version": 1, "document": "relief", "base_revision": base, "operations": ops,
        "checks": [{ "kind": "valid_solid", "body": "plate.body" }],
    })
    .to_string()
}

/// RFC 0001 section 4 and the gate A exit criterion: a relief cut that splits
/// the mounting face returns the intended reference or an ambiguity.
#[test]
fn face_split_fixture_returns_the_intended_reference_or_an_ambiguity() {
    for backend in backends() {
        let rig = Rig::with_fixture("split", &backend, "relief", "1");
        let inspect = rig.ok(&["inspect", "relief"], None);
        assert_eq!(inspect["annotations"].as_array().unwrap().len(), 2);
        let caps = &inspect["geometry_backend"];
        let has = |list: &str, item: &str| caps[list].as_array().unwrap().iter().any(|c| c == item);

        if !has("supported_ops", "box_cut") {
            // A backend without the operation says so; it does not approximate.
            assert!(!has("capabilities", "face_history"));
            let f = rig.fail(&["dry-run", "-"], Some(&relief_tx("r1", &[("relief.length", 30.0)])));
            assert_eq!(f["code"], "UNSUPPORTED_OPERATION", "[{backend}] {f:#}");
            assert_eq!(f["details"]["operation"], "box_cut");
            continue;
        }
        assert!(has("capabilities", "face_history"), "[{backend}] box_cut without face history");

        // 1. A pocket: the top stays one face and both consumers get it.
        let pocket = rig.dry_run(&relief_tx("r1", &[("relief.length", 30.0)]));
        assert_eq!(pocket["checks_passed"], true, "[{backend}] {pocket:#}");
        let refs = pocket["references"].as_array().unwrap();
        assert_eq!(refs.len(), 2);
        for r in refs {
            assert_eq!(
                (r["producer"].as_str(), r["role"].as_str()),
                (Some("plate.extrude"), Some("end_cap"))
            );
            let faces = r["faces"].as_array().unwrap();
            assert_eq!(faces.len(), 1, "[{backend}] {r:#}");
            assert_eq!(faces[0]["normal"], json!([0.0, 0.0, 1.0]));
            assert!(close(faces[0]["centroid"][2].as_f64().unwrap(), 8.0, 1e-9));
            let top_area = 100.0 * 60.0 - 4.0 * PI * 9.0 - 10.0 * 30.0;
            assert!(
                close(faces[0]["area"].as_f64().unwrap(), top_area, 1e-6),
                "[{backend}] {faces:#?}"
            );
        }
        // No face of the result is left without a producing feature.
        let faces = pocket["measurements"]["faces"].as_array().unwrap();
        assert!(
            faces.iter().all(|f| f["role"] != "unknown" && f["feature"] != ""),
            "[{backend}] {faces:#?}"
        );
        assert_eq!(
            faces.iter().filter(|f| f["feature"] == "plate.relief" && f["role"] == "floor").count(),
            1
        );
        assert_eq!(
            faces.iter().filter(|f| f["feature"] == "plate.relief" && f["role"] == "wall").count(),
            4
        );
        assert_eq!(
            faces.iter().filter(|f| f["feature"] == "plate.holes" && f["role"] == "wall").count(),
            4
        );
        // The kernel's exact volume agrees with the analytic one.
        let exact = plate_volume(100.0, 60.0, 8.0, 6.0) - 10.0 * 30.0 * 3.0;
        let solid = &check(&pocket, "valid_solid")["evidence"];
        assert_eq!(solid["kernel_valid"], true);
        assert!(
            close(solid["kernel_volume"].as_f64().unwrap(), exact, 1e-9 * exact),
            "[{backend}] {solid:#}"
        );

        // 2. A slot through both long sides splits the top in two. The datum
        //    means one face, so the edit is refused with both candidates.
        let f = rig.fail(&["dry-run", "-"], Some(&relief_tx("r1", &[("relief.length", 70.0)])));
        assert_eq!(f["code"], "AMBIGUOUS_REFERENCE", "[{backend}] {f:#}");
        let d = &f["details"];
        assert_eq!(d["annotation"], json!({ "id": "mount.datum", "kind": "mounting_datum" }));
        assert_eq!(
            (d["producer"].as_str(), d["role"].as_str(), d["found"].as_u64()),
            (Some("plate.extrude"), Some("end_cap"), Some(2))
        );
        let c = d["candidates"].as_array().unwrap();
        assert_eq!(c.len(), 2);
        let xs: Vec<f64> = c.iter().map(|f| f["centroid"][0].as_f64().unwrap()).collect();
        assert!(
            xs[0] * xs[1] < 0.0 && close(xs[0].abs(), xs[1].abs(), 1e-9),
            "[{backend}] candidates are not the two halves: {xs:?}"
        );
        for half in c {
            assert_eq!(half["normal"], json!([0.0, 0.0, 1.0]));
            assert!(close(half["area"].as_f64().unwrap(), 45.0 * 60.0 - 2.0 * PI * 9.0, 1e-6));
        }

        // 3. A cut that removes the whole top leaves nothing to refer to.
        let f = rig.fail(
            &["dry-run", "-"],
            Some(&relief_tx("r1", &[("relief.length", 70.0), ("relief.width", 130.0)])),
        );
        assert_eq!(f["code"], "MISSING_REFERENCE", "[{backend}] {f:#}");
        assert_eq!(f["details"]["annotation"]["id"], "coating.top");
        assert_eq!(f["details"]["found"], 0);

        // Neither refused edit produced a candidate or moved the head.
        assert_eq!(rig.ok(&["inspect", "relief"], None)["revision"], "r1");

        // 4. The pocket commits, and its export passes the second reader with
        //    the pocket in the volume oracle.
        let (code, v) = rig.run(
            &[
                "commit",
                "--document",
                "relief",
                "--candidate",
                &digest(&pocket),
                "--base",
                "r1",
                "--key",
                "pocket",
            ],
            None,
        );
        assert_eq!((code, v["result"]["revision"].as_str()), (0, Some("r2")), "[{backend}] {v:#}");
        let export = rig.ok(&["export", "--document", "relief", "--revision", "r2"], None);
        assert_eq!(export["validation"]["passed"], true, "[{backend}] {export:#}");
        let vol = export["validation"]["comparisons"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "volume")
            .unwrap();
        assert!(close(vol["expected"].as_f64().unwrap(), exact, 1e-9));

        // 5. An unrelated edit, rebuilt from the stored revision, resolves
        //    both references to the same producer, role and count.
        let wider = rig.dry_run(&relief_tx("r2", &[("plate.width", 120.0)]));
        let semantic = |r: &Value| -> Vec<(String, String, String, usize)> {
            r["references"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| {
                    (
                        a["annotation"].to_string(),
                        a["producer"].to_string(),
                        a["role"].to_string(),
                        a["faces"].as_array().unwrap().len(),
                    )
                })
                .collect()
        };
        assert_eq!(semantic(&pocket), semantic(&wider), "[{backend}]");
    }
}

#[test]
#[ignore = "prints timings; not an assertion"]
fn timings() {
    // Nearest-rank percentile; `percent` is a whole number.
    let pct = |v: &mut Vec<f64>, percent: usize| {
        v.sort_by(f64::total_cmp);
        v[((v.len() - 1) * percent + 50) / 100]
    };
    let ms = |t: std::time::Instant| t.elapsed().as_secs_f64() * 1e3;
    const N: usize = 40;
    for b in backends() {
        let rig = Rig::new("timings", &b);
        // Cold open: the first command against a store this process has never read.
        let t = std::time::Instant::now();
        rig.ok(&["inspect", "plate"], None);
        let cold_open = ms(t);
        let (mut dry, mut export, mut failures) = (Vec::new(), Vec::new(), 0);
        let (mut peak_rss, mut threads) = (0u64, 0u64);
        for i in 0..N {
            let t = std::time::Instant::now();
            let edit = tx("r17", &[("plate.width", 110.0 + i as f64 * 0.25, "mm")], true);
            let (code, v) = rig.run(&["dry-run", "-"], Some(&edit));
            dry.push(ms(t));
            failures += usize::from(code != 0 || v["result"]["checks_passed"] != true);
            let worker = &v["result"]["measurements"]["worker"];
            peak_rss = peak_rss.max(worker["peak_rss_kib"].as_u64().unwrap_or(0));
            threads = threads.max(worker["threads"].as_u64().unwrap_or(0));
            let _ = std::fs::remove_dir_all(rig.store.join("plate/artifacts/r17"));
            let t = std::time::Instant::now();
            let (code, _) = rig.run(&["export", "--document", "plate", "--revision", "r17"], None);
            export.push(ms(t));
            failures += usize::from(code != 0);
        }
        println!(
            "{b}: cold open {cold_open:.1} ms | dry-run p50 {:.1} p95 {:.1} ms | \
             STEP export+validate p50 {:.1} p95 {:.1} ms | worker peak RSS {:.1} MiB, \
             {threads} thread(s) | {failures} failure(s) in {} commands \
             (model: plate, 10 faces; process start and serialization included)",
            pct(&mut dry, 50),
            pct(&mut dry, 95),
            pct(&mut export, 50),
            pct(&mut export, 95),
            peak_rss as f64 / 1024.0,
            2 * N
        );
    }
}

fn measured(report: &Value, kind: &str) -> f64 {
    check(report, kind)["evidence"]["measured"].as_f64().unwrap()
}

#[test]
fn measurement_checks_gate_a_commit_on_what_the_kernel_built() {
    for b in backends() {
        let rig = Rig::new("measure", &b);
        let face = |role: &str| json!({ "feature": "plate.extrude", "role": role, "expect": 1 });
        let with = |checks: Value| {
            json!({
                "schema_version": 1, "document": "plate", "base_revision": "r17",
                "operations": [{ "op": "set_parameter", "id": "plate.width", "value": 120,
                                 "unit": "mm" }],
                "checks": checks,
            })
            .to_string()
        };
        // 1. Size, mass and balance, each against a figure worked out by hand.
        let volume = plate_volume(120.0, 60.0, 8.0, 6.0);
        let rep = rig.dry_run(&with(json!([
            { "kind": "extent", "body": "plate.body", "axis": "x", "at_least": 120,
              "at_most": 120, "unit": "mm" },
            { "kind": "extent", "body": "plate.body", "axis": "z", "at_most": 0.8, "unit": "cm" },
            { "kind": "mass", "body": "plate.body", "density": 1.24, "density_unit": "g/cm3",
              "at_most": 80, "unit": "g" },
            { "kind": "center_of_mass", "body": "plate.body", "axis": "z", "at_least": 3.9,
              "at_most": 4.1, "unit": "mm" },
        ])));
        assert_eq!(rep["checks_passed"], true, "[{b}] {rep:#}");
        let sizes: Vec<f64> = rep["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["kind"] == "extent")
            .map(|c| c["evidence"]["measured"].as_f64().unwrap())
            .collect();
        assert!(close(sizes[0], 120.0, 1e-6) && close(sizes[1], 0.8, 1e-7), "[{b}] {sizes:?}");
        // The mass is the analytic volume at that density, within the chord error of a mesh.
        let grams = measured(&rep, "mass");
        assert!(close(grams, volume * 1.24e-3, 0.02), "[{b}] mass {grams}");
        assert!(close(measured(&rep, "center_of_mass"), 4.0, 1e-3), "[{b}]");
        // The same mass in other units.
        let kg = rig.dry_run(&with(json!([
            { "kind": "mass", "body": "plate.body", "density": 1240, "density_unit": "kg/m3",
              "at_most": 0.08, "unit": "kg" },
        ])));
        assert!(close(measured(&kg, "mass") * 1000.0, grams, 1e-9), "[{b}]");

        // 2. A bound that is not met fails the dry-run, and its candidate cannot be committed.
        let (code, heavy) = rig.run(
            &["dry-run", "-"],
            Some(&with(json!([
                { "kind": "mass", "body": "plate.body", "density": 7.85, "density_unit": "g/cm3",
                  "at_most": 80, "unit": "g" },
            ]))),
        );
        assert_eq!(code, 3, "[{b}] {heavy:#}");
        let heavy = &heavy["result"];
        assert_eq!(check(heavy, "mass")["passed"], false);
        let (code, refused) = rig.commit(&digest(heavy), "r17", "heavy");
        assert_eq!((code, refused["failure"]["code"].as_str()), (1, Some("CHECK_FAILED")));
        assert_eq!(rig.head(), "r17");

        // 3. What cannot be measured is refused with a reason, never guessed.
        let code_of = |checks: Value| {
            let out = rig.fail(&["dry-run", "-"], Some(&with(checks)));
            out["code"].as_str().unwrap().to_string()
        };
        assert_eq!(
            code_of(json!([{ "kind": "extent", "body": "plate.body", "axis": "x",
                             "unit": "mm" }])),
            "MALFORMED_REQUEST"
        );
        assert_eq!(
            code_of(json!([{ "kind": "mass", "body": "plate.body", "density": 1.24,
                             "density_unit": "lb/ft3", "at_most": 80, "unit": "g" }])),
            "UNIT_MISMATCH"
        );
        let between = |from: Value, to: Value| {
            json!([{ "kind": "face_distance", "from": from, "to": to, "at_least": 8,
                     "at_most": 8, "unit": "mm" }])
        };
        let caps = between(face("start_cap"), face("end_cap"));
        if b != "occt" {
            // A kernel that cannot say which face is which is not asked to.
            assert_eq!(code_of(caps), "UNSUPPORTED_OPERATION", "[{b}]");
            continue;
        }
        // 4. Between two faces, by name: the plate's thickness, however it was drawn.
        let rep = rig.dry_run(&with(caps));
        assert_eq!(rep["checks_passed"], true, "[{b}] {rep:#}");
        assert!(close(measured(&rep, "face_distance"), 8.0, 1e-9), "[{b}]");
        let side = |i: u32| {
            json!({ "feature": "plate.extrude", "role": "side", "select": { "index": i },
                    "expect": 1 })
        };
        let across = rig.dry_run(&with(json!([
            { "kind": "face_distance", "from": side(0), "to": side(2), "at_least": 59.9,
              "unit": "mm" },
        ])));
        let apart = measured(&across, "face_distance");
        assert!(close(apart, 60.0, 1e-9) || close(apart, 120.0, 1e-9), "[{b}] {apart}");
        // A cap and a side are square to each other: there is no one distance.
        assert_eq!(code_of(between(face("end_cap"), side(0))), "UNSUPPORTED_OPERATION");
        // All four sides at once is four faces where one was asked for.
        let every =
            json!({ "feature": "plate.extrude", "role": "side", "expect": { "at_least": 1 } });
        assert_eq!(code_of(between(face("end_cap"), every)), "AMBIGUOUS_REFERENCE");
        assert_eq!(
            code_of(between(
                face("end_cap"),
                json!({ "feature": "plate.extrude",
                                                    "role": "lid", "expect": 1 })
            )),
            "MISSING_REFERENCE"
        );
    }
}

/// Two plates, the second turned and moved as given, with the checks asked of them.
fn two_plates(unit: &str, turns: Value, by: [f64; 3], checks: Value) -> String {
    json!({
        "schema_version": 1, "name": "stack", "unit": unit,
        "parts": [
            { "name": "lower", "document": "plate", "revision": "r17" },
            { "name": "upper", "document": "plate", "turns": turns, "move": by },
        ],
        "checks": checks,
    })
    .to_string()
}

/// A file named with no folder is written in the folder the command is run from, and the
/// command says it succeeded. Its parent is the empty path, which names no directory to sync.
#[test]
fn a_file_named_without_a_folder_is_written_where_the_command_runs() {
    for b in backends() {
        let rig = Rig::new("bare-name", &b);
        let here = rig.store.join("here");
        std::fs::create_dir_all(&here).unwrap();
        let assembly = json!({
            "schema_version": 1, "name": "one", "unit": "mm",
            "parts": [{ "name": "a", "document": "plate" }], "checks": [],
        });
        let mut child = Command::new(BIN)
            .current_dir(&here)
            .args(["--store", rig.store.to_str().unwrap(), "--backend", &b])
            .args(["assemble", "--scene", "one.rwv", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(assembly.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let said: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            (out.status.code(), said["ok"].as_bool()),
            (Some(0), Some(true)),
            "[{b}] {said:#}"
        );
        assert!(here.join("one.rwv").metadata().unwrap().len() > 0, "[{b}] the scene is there");
    }
}

#[test]
fn parts_put_together_are_checked_against_each_other() {
    for b in backends() {
        // The plate is 8 thick and lies on z = 0.
        let rig = Rig::new("assemble", &b);
        let both = |unit: &str, gap: (f64, f64)| {
            json!([
                { "kind": "interference", "unit": unit },
                { "kind": "clearance", "between": ["lower", "upper"], "at_least": gap.0,
                  "at_most": gap.1, "unit": unit },
            ])
        };
        // One on the other: they touch, and touching is neither overlap nor a gap.
        let (code, out) = rig.run(
            &["assemble", "-"],
            Some(&two_plates("mm", json!([]), [0.0, 0.0, 8.0], both("mm", (0.0, 0.0)))),
        );
        let rep = &out["result"];
        assert_eq!((code, rep["checks_passed"].as_bool()), (0, Some(true)), "[{b}] {out:#}");
        assert_eq!(rep["parts"][1]["revision"], "r17", "[{b}] the head is named");
        assert!(close(rep["parts"][1]["min"][2].as_f64().unwrap(), 8.0, 1e-9), "[{b}] {rep:#}");
        assert_eq!(check(rep, "interference")["evidence"]["overlapping"], json!([]), "[{b}]");
        // Turned over about x and lifted back, it is the same stack; in centimetres too.
        let over = json!([{ "about": "x", "degrees": 180 }]);
        let (code, _) = rig.run(
            &["assemble", "-"],
            Some(&two_plates("cm", over, [0.0, 0.0, 1.6], both("mm", (0.0, 0.0)))),
        );
        assert_eq!(code, 0, "[{b}] turned and in cm");
        // Held 2.5 above: the gap is measured, and a bound it misses fails.
        let held = |gap| two_plates("mm", json!([]), [0.0, 0.0, 10.5], both("mm", gap));
        let (code, out) = rig.run(&["assemble", "-"], Some(&held((2.0, 3.0))));
        let gap = check(&out["result"], "clearance")["evidence"]["measured"].as_f64().unwrap();
        assert!(code == 0 && close(gap, 2.5, 1e-9), "[{b}] {out:#}");
        let (code, out) = rig.run(&["assemble", "-"], Some(&held((3.0, 4.0))));
        assert_eq!((code, out["result"]["checks_passed"].as_bool()), (3, Some(false)), "[{b}]");
        // Sunk 1.5 into the lower plate: both checks fail, and the depth is given.
        let (code, out) = rig.run(
            &["assemble", "-"],
            Some(&two_plates("mm", json!([]), [0.0, 0.0, 6.5], both("mm", (0.0, 0.0)))),
        );
        let sunk = &check(&out["result"], "interference")["evidence"];
        assert_eq!(code, 3, "[{b}] {out:#}");
        assert!(close(sunk["measured"].as_f64().unwrap(), 1.5, 1e-6), "[{b}] {sunk:#}");
        assert_eq!(sunk["overlapping"][0]["parts"], json!(["lower", "upper"]), "[{b}]");
        assert_eq!(check(&out["result"], "clearance")["evidence"]["overlapping"], true, "[{b}]");
        // Asked where: the overlap is counted in a box it is in, left out of one it is told to
        // ignore, and not seen in a box it is not in. Asked for overlap, the same stack passes.
        let asked = |more: Value| {
            let mut check =
                json!({ "kind": "interference", "between": ["lower", "upper"], "unit": "mm" });
            check.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let (code, out) = rig.run(
                &["assemble", "-"],
                Some(&two_plates("mm", json!([]), [0.0, 0.0, 6.5], json!([check]))),
            );
            (code, out["result"]["checks"][0]["evidence"].clone())
        };
        let slab = |z: [f64; 2]| json!({ "min": [-1e6, -1e6, z[0]], "max": [1e6, 1e6, z[1]] });
        let (code, held) = asked(json!({ "depth_at_least": 1.0 }));
        assert!(
            code == 0 && close(held["measured"].as_f64().unwrap(), 1.5, 1e-6),
            "[{b}] {held:#}"
        );
        let (code, left) = asked(json!({ "ignoring": [slab([6.0, 9.0])] }));
        assert_eq!((code, left["measured"].as_f64()), (0, Some(0.0)), "[{b}] {left:#}");
        assert!(left["points_ignored"].as_u64().unwrap() > 100, "[{b}] {left:#}");
        let (code, away) = asked(json!({ "within": slab([20.0, 30.0]) }));
        assert_eq!((code, away["overlapping"].clone()), (0, json!([])), "[{b}] {away:#}");
        let (code, there) = asked(json!({ "within": slab([6.0, 9.0]) }));
        assert!(
            code == 3 && there["overlapping"][0]["points_inside"].as_u64().unwrap() > 100,
            "[{b}]"
        );
        // Told that anything nearer than 2 is touching, an overlap of 1.5 is not one.
        let (code, loose) = asked(json!({ "touching_within": 2.0 }));
        assert_eq!((code, loose["measured"].as_f64()), (0, Some(0.0)), "[{b}] {loose:#}");
        // A part that is not there, and a name used twice, are refused.
        let lost = json!([{ "kind": "clearance", "between": ["lower", "lid"], "at_most": 0, "unit": "mm" }]);
        let (_, out) =
            rig.run(&["assemble", "-"], Some(&two_plates("mm", json!([]), [0.0; 3], lost)));
        assert_eq!(out["failure"]["code"].as_str(), Some("UNKNOWN_REFERENCE"), "[{b}] {out:#}");
        let twice = two_plates("mm", json!([]), [0.0; 3], json!([])).replace("upper", "lower");
        let (_, out) = rig.run(&["assemble", "-"], Some(&twice));
        assert_eq!(out["failure"]["code"].as_str(), Some("ALREADY_EXISTS"), "[{b}] {out:#}");
    }
}

#[test]
fn overhang_is_measured_for_the_way_up_a_part_is_made() {
    for b in backends() {
        // The plate: 120 by 60 by 8 with four 6 mm holes through its thickness.
        let rig = Rig::new("overhang", &b);
        let plate = |up: &str, area_at_most: f64| {
            json!({
                "schema_version": 1, "document": "plate", "base_revision": "r17",
                "operations": [{ "op": "set_parameter", "id": "plate.width", "value": 120,
                                 "unit": "mm" }],
                "checks": [{ "kind": "overhang", "body": "plate.body", "up": up,
                             "beyond_deg": 45, "area_at_most": area_at_most, "unit": "mm" }],
            })
            .to_string()
        };
        // Lying flat it rests on its 120 by 60 face, less the four holes, and overhangs nothing.
        let rep = rig.dry_run(&plate("z", 0.0));
        let flat = &check(&rep, "overhang")["evidence"];
        let holes = 4.0 * std::f64::consts::PI * 9.0;
        assert!(rep["checks_passed"] == true && flat["measured"] == 0.0, "[{b}] {flat:#}");
        assert!(close(flat["on_the_bed"].as_f64().unwrap(), 7200.0 - holes, 0.5), "[{b}] {flat:#}");
        // Stood on a long edge the holes lie sideways, and the roof of each leans past
        // 45 degrees over a quarter of its turn: 3 * pi / 2 round by 8 deep, four times.
        let roofs = 4.0 * 8.0 * 3.0 * std::f64::consts::FRAC_PI_2;
        let rep = rig.dry_run(&plate("y", 160.0));
        let stood = &check(&rep, "overhang")["evidence"];
        let area = stood["measured"].as_f64().unwrap();
        assert!(rep["checks_passed"] == true && close(area, roofs, 8.0), "[{b}] {stood:#}");
        assert!(close(stood["on_the_bed"].as_f64().unwrap(), 960.0, 1e-6), "[{b}] {stood:#}");
        assert!(stood["steepest_deg"].as_f64().unwrap() > 85.0, "[{b}] {stood:#}");
        // A hole's roof is held up on both sides: with bridges of 6 allowed, nothing overhangs.
        let bridging =
            plate("y", 0.0).replace("\"beyond_deg\":45", "\"beyond_deg\":45,\"bridges_up_to\":6.5");
        let rep = rig.dry_run(&bridging);
        let held = &check(&rep, "overhang")["evidence"];
        assert!(rep["checks_passed"] == true, "[{b}] {held:#}");
        assert!(close(held["bridged"].as_f64().unwrap(), area, 1.0), "[{b}] {held:#}");
        assert!(held["longest_bridge"].as_f64().unwrap() <= 6.01, "[{b}] {held:#}");
        // A bound the roofs exceed fails the check and refuses the commit.
        let (code, over) = rig.run(&["dry-run", "-"], Some(&plate("y", 100.0)));
        assert_eq!((code, over["result"]["checks_passed"].as_bool()), (3, Some(false)), "[{b}]");
        let (code, refused) = rig.commit(&digest(&over["result"]), "r17", "overhang");
        assert_eq!((code, refused["failure"]["code"].as_str()), (1, Some("CHECK_FAILED")));
        // An angle that is not one is refused, not measured.
        let bad = plate("z", 0.0).replace("\"beyond_deg\":45", "\"beyond_deg\":90");
        let (_, out) = rig.run(&["dry-run", "-"], Some(&bad));
        assert_eq!(out["failure"]["code"].as_str(), Some("INVALID_VALUE"), "[{b}] {out:#}");
    }
}

#[test]
fn the_thinnest_wall_is_found_and_bounds_a_commit() {
    for b in backends() {
        // The plate: 120 by 60 by 8 with four 6 mm holes. Its thinnest wall is not
        // its thickness but the 7 mm between a hole and the nearer long edge.
        let rig = Rig::new("thin", &b);
        let plate = |at_least: f64| {
            json!({
                "schema_version": 1, "document": "plate", "base_revision": "r17",
                "operations": [{ "op": "set_parameter", "id": "plate.width", "value": 120,
                                 "unit": "mm" }],
                "checks": [{ "kind": "min_thickness", "body": "plate.body",
                             "at_least": at_least, "unit": "mm" }],
            })
            .to_string()
        };
        let rep = rig.dry_run(&plate(6.9));
        let found = &check(&rep, "min_thickness")["evidence"];
        let least = found["measured"].as_f64().unwrap();
        // A hole's wall is flat facets inside the true circle, so the figure is 7
        // or up to the chord error more.
        assert!(rep["checks_passed"] == true && (7.0..7.02).contains(&least), "[{b}] {found:#}");
        assert_eq!(found["faces_that_meet_told_apart"], b == "occt", "[{b}]");
        // The evidence says where: between a hole's wall and the plate's long edge.
        let ends = [&found["from"], &found["to"]].map(|p| p[1].as_f64().unwrap().abs());
        assert!(ends.iter().any(|y| close(*y, 30.0, 1e-6)), "[{b}] {ends:?}");
        assert!(found["walls_measured"].as_u64().unwrap() > 10_000, "[{b}] {found:#}");
        let (code, thin) = rig.run(&["dry-run", "-"], Some(&plate(7.5)));
        assert_eq!((code, thin["result"]["checks_passed"].as_bool()), (3, Some(false)), "[{b}]");
        let (code, refused) = rig.commit(&digest(&thin["result"]), "r17", "thin");
        assert_eq!((code, refused["failure"]["code"].as_str()), (1, Some("CHECK_FAILED")));

        // The relief fixture: a pocket 3 deep in an 8 mm plate leaves a 5 mm floor.
        if b != "occt" {
            continue;
        }
        let rig = Rig::with_fixture("thin-relief", &b, "relief", "1");
        let rep = rig.dry_run(
            &json!({
                "schema_version": 1, "document": "relief", "base_revision": "r1",
                "operations": [{ "op": "set_parameter", "id": "relief.depth", "value": 6.5,
                                 "unit": "mm" }],
                "checks": [{ "kind": "min_thickness", "body": "plate.body", "at_least": 1,
                             "unit": "mm" }],
            })
            .to_string(),
        );
        let found = &check(&rep, "min_thickness")["evidence"];
        assert!(close(found["measured"].as_f64().unwrap(), 1.5, 1e-6), "[{b}] {found:#}");
        // Straight down through the floor of the pocket.
        assert!(close(found["from"][0].as_f64().unwrap(), found["to"][0].as_f64().unwrap(), 1e-6));
    }
}
