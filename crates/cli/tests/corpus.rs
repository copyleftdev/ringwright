//! Corpus run: every STEP file of the NIST MBE PMI test cases through
//! `ringwright probe-step`, checked against invariants that hold for any
//! corpus and against the pinned expectations in `corpus/nist/expected.json`.
//!
//! The files are not in the repository. Fetch them, then run:
//!
//! ```sh
//! corpus/nist/fetch.sh
//! cargo test --release -p ringwright --features occt --test corpus -- --ignored --nocapture
//! ```
//!
//! `RINGWRIGHT_CORPUS_BLESS=1` rewrites the expectations from the current run.
// Test code: a failed unwrap is a failed test, and a scenario reads best in one piece.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::too_many_lines)]

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_ringwright");
/// Wall-clock budget for one import, generous for a debug build.
const TIMEOUT_MS: &str = "300000";
/// Volume and area are compared with the pinned values to this relative tolerance.
const PINNED_RELATIVE_TOLERANCE: f64 = 1e-9;
/// The kernel's own export, read back, may move volume and area by this much.
const ROUND_TRIP_LIMIT: f64 = 1e-5;
/// A coarse tessellation still has to be this close to the exact volume.
const MESH_RELATIVE_TOLERANCE: f64 = 1e-2;
/// When Ringwright's own reader can read a file, it must agree with the kernel to this.
/// On parts with many trimmed spline faces the two differ by up to 5e-6, which is
/// also how far the kernel's own round trip moves those parts.
const SECOND_READER_TOLERANCE: f64 = 1e-5;
/// Exports of one part by different CAD systems must agree at least this well.
const CROSS_EXPORT_LIMIT: f64 = 2e-3;

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/nist")
}

fn step_files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("stp")) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn relative(a: f64, b: f64) -> f64 {
    (a - b).abs() / a.abs().max(b.abs()).max(f64::MIN_POSITIVE)
}

/// The part a file is an export of: `ctc_01`, `ftc_06`, … An STC is a
/// simplified annotation of the FTC with the same number and the same geometry.
fn part_of(name: &str) -> String {
    let rest = name.strip_prefix("nist_").unwrap_or(name);
    let (kind, number) = (&rest[..3], &rest[4..6]);
    format!("{}_{number}", if kind == "stc" { "ftc" } else { kind })
}

/// What is pinned for one file: only values that must not change silently.
fn summary(probe: &Value) -> Value {
    let inventory = &probe["inventory"];
    let import = &probe["import"];
    let mut s = json!({
        "source_digest": probe["source_digest"],
        "instances": inventory["instances"], "pmi": inventory["pmi"],
        "imported": import["ok"],
    });
    if import["ok"] == true {
        let reader = &probe["second_reader"];
        s["solids"] = import["solids"].clone();
        s["faces"] = import["faces"].clone();
        s["volume"] = import["kernel"]["volume"].clone();
        s["area"] = import["kernel"]["area"].clone();
        s["surface_kinds"] = import["surface_kinds"].clone();
        s["round_trip_exact"] =
            json!(probe["round_trip"]["volume_relative_change"].as_f64().unwrap() < 1e-9);
        let said = |r: &Value| if r["read"] == true { json!("read") } else { r["reason"].clone() };
        s["second_reader"] = said(reader);
        s["second_reader_on_export"] = said(&probe["second_reader_on_export"]);
    } else {
        s["failure"] = import["failure"]["code"].clone();
    }
    s
}

/// Invariants that hold for any file the kernel imports.
fn check_import(name: &str, probe: &Value) {
    let import = &probe["import"];
    assert!(import["solids"].as_u64().unwrap() >= 1, "{name}: no solid");
    assert_eq!(import["valid"], true, "{name}: the kernel's checker rejects the body");
    assert_eq!(import["mesh"]["watertight"], true, "{name}: the tessellation is not closed");
    let volume = import["kernel"]["volume"].as_f64().unwrap();
    assert!(volume > 0.0, "{name}: volume {volume}");
    let mesh = import["mesh"]["volume"].as_f64().unwrap();
    assert!(
        relative(volume, mesh) < MESH_RELATIVE_TOLERANCE,
        "{name}: mesh {mesh} vs exact {volume}"
    );

    let trip = &probe["round_trip"];
    assert_eq!(trip["solids"][0], trip["solids"][1], "{name}: round trip changed the solid count");
    assert_eq!(trip["faces"][0], trip["faces"][1], "{name}: round trip changed the face count");
    for change in ["volume_relative_change", "area_relative_change"] {
        let moved = trip[change].as_f64().unwrap();
        assert!(moved <= ROUND_TRIP_LIMIT, "{name}: round trip {change} = {moved:e}");
    }
    // The independent reader, on the file itself and on the kernel's export of it.
    for which in ["second_reader", "second_reader_on_export"] {
        let reader = &probe[which];
        if reader["read"] == true {
            let gap = reader["volume_relative_to_kernel"].as_f64().unwrap();
            assert!(gap <= SECOND_READER_TOLERANCE, "{name}: {which} and kernel differ by {gap:e}");
        }
    }
}

fn compare_with_pinned(name: &str, got: &Value, pinned: &Value) {
    for key in ["volume", "area"] {
        if let (Some(g), Some(p)) = (got[key].as_f64(), pinned[key].as_f64()) {
            assert!(
                relative(g, p) <= PINNED_RELATIVE_TOLERANCE,
                "{name}: {key} {g} is pinned at {p}"
            );
        }
    }
    let mut exact = (got.clone(), pinned.clone());
    for side in [&mut exact.0, &mut exact.1] {
        let fields = side.as_object_mut().unwrap();
        fields.remove("volume");
        fields.remove("area");
    }
    assert_eq!(exact.0, exact.1, "{name}: differs from corpus/nist/expected.json");
}

#[test]
#[ignore = "needs the corpus: run corpus/nist/fetch.sh, and build with --features occt"]
fn nist_pmi_step_files() {
    let dir = corpus_dir();
    let files = step_files(&dir.join("files"));
    assert!(!files.is_empty(), "no STEP files under {}; run corpus/nist/fetch.sh", dir.display());
    let store = std::env::temp_dir().join(format!("ringwright-corpus-{}", std::process::id()));

    let mut summaries: Map<String, Value> = Map::new();
    let mut volumes: BTreeMap<String, Vec<(String, f64)>> = BTreeMap::new();
    let (mut imported, mut read_back, mut export_read, mut drifted) = (0, 0, 0, Vec::new());
    for path in &files {
        let name = path.file_name().unwrap().to_str().unwrap().to_string();
        let out = Command::new(BIN)
            .args([
                "--store",
                store.to_str().unwrap(),
                "--backend",
                "occt",
                "--timeout-ms",
                TIMEOUT_MS,
            ])
            .args(["probe-step", path.to_str().unwrap()])
            .output()
            .unwrap();
        let reply: Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(reply["ok"], true, "{name}: {reply:#}");
        let probe = &reply["result"];
        assert!(probe["inventory"].get("error").is_none(), "{name}: {}", probe["inventory"]);
        if probe["import"]["ok"] == true {
            imported += 1;
            check_import(&name, probe);
            read_back += usize::from(probe["second_reader"]["read"] == true);
            export_read += usize::from(probe["second_reader_on_export"]["read"] == true);
            let moved = probe["round_trip"]["volume_relative_change"].as_f64().unwrap();
            if moved > 1e-9 {
                drifted.push(format!("{name} ({moved:.1e})"));
            }
            let volume = probe["import"]["kernel"]["volume"].as_f64().unwrap();
            volumes.entry(part_of(&name)).or_default().push((name.clone(), volume));
        }
        let s = summary(probe);
        eprintln!(
            "{name:36} {:>6} inst  {:>3} tol {:>3} dim  {}",
            s["instances"],
            s["pmi"]["tolerances"],
            s["pmi"]["dimensions"],
            match s["imported"] == true {
                true => format!(
                    "{} faces  V={:.3}  reader: {}",
                    s["faces"],
                    s["volume"].as_f64().unwrap(),
                    s["second_reader"]
                ),
                false => format!("not imported: {}", s["failure"]),
            }
        );
        summaries.insert(name, s);
    }

    // Different CAD systems exported each part; their solids must be the same part.
    for (part, exports) in &volumes {
        let lo = exports.iter().map(|e| e.1).fold(f64::INFINITY, f64::min);
        let hi = exports.iter().map(|e| e.1).fold(f64::NEG_INFINITY, f64::max);
        eprintln!("{part}: {} exports, volume spread {:.1e}", exports.len(), relative(lo, hi));
        assert!(relative(lo, hi) <= CROSS_EXPORT_LIMIT, "{part}: exports disagree: {exports:?}");
    }
    eprintln!(
        "{} files parsed, {imported} imported, {read_back} also read by the second reader \
         ({export_read} of the kernel's exports); \
         round trip not exact on {}: {drifted:?}",
        files.len(),
        drifted.len()
    );

    let pinned_path = dir.join("expected.json");
    if std::env::var_os("RINGWRIGHT_CORPUS_BLESS").is_some() {
        let text = format!("{:#}\n", Value::Object(summaries));
        std::fs::write(&pinned_path, text).unwrap();
        eprintln!("wrote {}", pinned_path.display());
        return;
    }
    let pinned: Value =
        serde_json::from_str(&std::fs::read_to_string(&pinned_path).unwrap()).unwrap();
    assert_eq!(
        summaries.len(),
        pinned.as_object().unwrap().len(),
        "the corpus has a different number of files"
    );
    for (name, got) in &summaries {
        compare_with_pinned(name, got, &pinned[name]);
    }
}
