//! Drawing export gates D1 to D7 (docs/testing.md), through the binary.
//!
//! The oracles are hand-derived lengths and the kernel's bounding box, not
//! the hidden-line algorithm under test. D5 is a seeded simulation:
//! `RINGWRIGHT_SIM_SEED` and `RINGWRIGHT_SIM_STEPS` pick and size the run.
#![cfg(feature = "occt")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::too_many_lines)]
#![allow(clippy::let_underscore_must_use)]

use serde_json::{json, Value};
use std::f64::consts::PI;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ringwright");
const CHORD: f64 = 0.01;
const ORTHO: [&str; 6] = ["front", "top", "right", "left", "back", "bottom"];

struct Rig {
    store: PathBuf,
}

impl Rig {
    fn new(test: &str) -> Rig {
        let store =
            std::env::temp_dir().join(format!("ringwright-drawing-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&store);
        std::fs::create_dir_all(&store).unwrap();
        Rig { store }
    }

    fn run(&self, args: &[&str], stdin: Option<&str>) -> Value {
        let mut child = Command::new(BIN)
            .args(["--store", self.store.to_str().unwrap(), "--backend", "occt"])
            .args(["--timeout-ms", "300000"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin.unwrap_or("").as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(v["ok"] == true, "{args:?}: {v:#}");
        v["result"].clone()
    }

    /// A new document built by one transaction of features.
    fn part(&self, name: &str, features: Vec<Value>) {
        self.run(&["create", name], None);
        let ops: Vec<Value> =
            features.into_iter().map(|f| json!({"op": "add_feature", "feature": f})).collect();
        let tx = json!({"schema_version": 1, "document": name, "base_revision": "r1", "operations": ops});
        let dry = self.run(&["dry-run", "--brief", "-"], Some(&tx.to_string()));
        let digest = dry["candidate_digest"].as_str().unwrap();
        self.run(
            &["commit", "--document", name, "--candidate", digest, "--base", "r1", "--key", name],
            None,
        );
    }

    fn draw(&self, doc: &str, views: &[&str], file: &str) -> Value {
        let out = self.store.join(file);
        self.run(
            &[
                "drawing",
                "--document",
                doc,
                "--views",
                &views.join(","),
                "--out",
                out.to_str().unwrap(),
            ],
            None,
        )
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.store);
        }
    }
}

fn rectangle(id: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> Value {
    json!({"id": id, "version": 1, "type": "sketch",
        "points": {"a": [x0, y0], "b": [x1, y0], "c": [x1, y1], "d": [x0, y1]},
        "profiles": {"outline": ["a", "b", "c", "d"]},
        "constraints": [{"c": "fix", "p": "a", "at": [x0, y0]}, {"c": "fix", "p": "b", "at": [x1, y0]},
                        {"c": "fix", "p": "c", "at": [x1, y1]}, {"c": "fix", "p": "d", "at": [x0, y1]}]})
}

fn extrude(id: &str, sketch: &str, role: &str, depth: f64) -> Value {
    json!({"id": id, "version": 1, "type": "extrude", "depth": depth,
           "profile": {"feature": sketch, "role": role, "expect": 1}})
}

fn view<'a>(r: &'a Value, name: &str) -> &'a Value {
    r["views"].as_array().unwrap().iter().find(|v| v["name"] == name).unwrap()
}

fn num(v: &Value, key: &str) -> f64 {
    v[key].as_f64().unwrap()
}

#[test]
fn d2_a_box_is_its_outline_in_every_view_and_nothing_hidden() {
    let rig = Rig::new("d2");
    let (a, b, c) = (30.0, 20.0, 10.0);
    rig.part("box", vec![rectangle("s", 0.0, 0.0, a, b), extrude("e", "s", "outline", c)]);
    let r = rig.draw("box", &["front", "top", "right"], "box.svg");
    for (name, want) in [("front", 2.0 * (a + c)), ("top", 2.0 * (a + b)), ("right", 2.0 * (b + c))]
    {
        let v = view(&r, name);
        assert!((num(v, "visible_length") - want).abs() < 1e-6, "{name}: {v}");
        assert_eq!(num(v, "hidden_length"), 0.0, "{name} hides nothing once covered lines go");
    }
}

#[test]
fn d3_holes_are_circles_from_above_and_hidden_lines_from_the_side() {
    let rig = Rig::new("d3");
    rig.run(&["init", "plate", "--revision", "17"], None);
    let r = rig.draw("plate", &["front", "top", "right"], "plate.pdf");
    let (w, h, t, d) = (100.0, 60.0, 8.0, 6.0);
    let top = view(&r, "top");
    let want = 2.0 * (w + h) + 4.0 * PI * d;
    assert!((num(top, "visible_length") - want).abs() < 0.05, "{top}");
    assert_eq!(num(top, "hidden_length"), 0.0);
    // Two holes stand behind each other in each side view: four hidden lines, not eight.
    for name in ["front", "right"] {
        let v = view(&r, name);
        assert!((num(v, "hidden_length") - 4.0 * t).abs() < 0.05, "{name}: {v}");
    }
    assert!((num(view(&r, "front"), "visible_length") - 2.0 * (w + t)).abs() < 1e-6);
}

#[test]
fn d4_a_round_bar_has_two_silhouettes_side_on_and_a_circle_end_on() {
    let rig = Rig::new("d4");
    let (r, h) = (5.0, 12.0);
    let disc = json!({"id": "s", "version": 1, "type": "sketch",
        "points": {"o": [0.0, 0.0], "a": [r, 0.0], "b": [-r, 0.0]},
        "profiles": {"disc": ["a", "b"]},
        "arcs": [{"from": "a", "to": "b", "center": "o"}, {"from": "b", "to": "a", "center": "o"}],
        "constraints": [{"c": "fix", "p": "o", "at": [0.0, 0.0]}, {"c": "fix", "p": "a", "at": [r, 0.0]},
                        {"c": "fix", "p": "b", "at": [-r, 0.0]}]});
    rig.part("bar", vec![disc, extrude("e", "s", "disc", h)]);
    let out = rig.draw("bar", &["front", "top"], "bar.dxf");
    let top = view(&out, "top");
    assert!((num(top, "visible_length") - 2.0 * PI * r).abs() < 0.05, "{top}");
    let front = view(&out, "front");
    assert!((num(front, "visible_length") - (2.0 * h + 4.0 * r)).abs() < 1e-6, "{front}");
    assert_eq!(num(front, "hidden_length"), 0.0);
}

/// World axes a standard view's drawing x and y run along.
fn axes(view: &str) -> (usize, usize) {
    match view {
        "front" | "back" => (0, 2),
        "top" | "bottom" => (0, 1),
        _ => (1, 2),
    }
}

fn kernel_extent(r: &Value) -> [f64; 3] {
    let mut e = [0.0; 3];
    for d in r["dimensions"].as_array().unwrap() {
        let k = ["x", "y", "z"].iter().position(|a| d["axis"] == *a).unwrap();
        e[k] = num(d, "kernel");
        assert!((num(d, "value") - num(d, "kernel")).abs() <= 0.005 + 2.0 * CHORD, "D6: {d}");
    }
    e
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    /// A whole number below `n`, by integer arithmetic.
    fn below(&mut self, n: u64) -> usize {
        self.next();
        usize::try_from(self.0 % n).unwrap()
    }

    fn between(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next()
    }
}

/// A random box with corner notches: notches under 45% of each side never
/// meet, so the body's extent is the box's.
fn notched_box(rng: &mut Rng) -> ([f64; 3], Vec<Value>) {
    let size = [rng.between(5.0, 80.0), rng.between(5.0, 80.0), rng.between(5.0, 80.0)];
    let mut feats =
        vec![rectangle("s", 0.0, 0.0, size[0], size[1]), extrude("e", "s", "outline", size[2])];
    let mut last = "e".to_string();
    let notches = rng.below(4);
    // Each notch at its own corner, so none lies inside another and removes nothing.
    let first = rng.below(8);
    for i in 0..notches {
        let corner = (first + 3 * i) % 8;
        let (mut lo, mut hi) = ([0.0; 3], [0.0; 3]);
        for k in 0..3 {
            let depth = rng.between(0.1, 0.45) * size[k];
            if corner >> k & 1 == 0 {
                (lo[k], hi[k]) = (-1.0, depth);
            } else {
                (lo[k], hi[k]) = (size[k] - depth, size[k] + 1.0);
            }
        }
        let id = format!("n{i}");
        feats.push(json!({"id": id, "version": 1, "type": "box_cut", "min": lo, "max": hi,
                          "target": {"feature": last, "role": "body", "expect": 1}}));
        last = id;
    }
    (size, feats)
}

#[test]
fn d1_d5_seeded_notched_boxes_span_their_extent_in_all_six_views() {
    let seed: u64 =
        std::env::var("RINGWRIGHT_SIM_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(7);
    let steps: usize =
        std::env::var("RINGWRIGHT_SIM_STEPS").ok().and_then(|s| s.parse().ok()).unwrap_or(10);
    let rig = Rig::new("d5");
    let mut rng = Rng(seed.max(1));
    for step in 0..steps {
        let (size, feats) = notched_box(&mut rng);
        let name = format!("b{step}");
        rig.part(&name, feats);
        let r = rig.draw(&name, &ORTHO, &format!("{name}.svg"));
        let kernel = kernel_extent(&r);
        for k in 0..3 {
            assert!(
                (kernel[k] - size[k]).abs() < 1e-6,
                "seed {seed} step {step}: extent {kernel:?} vs {size:?}"
            );
        }
        for v in ORTHO {
            let drawn = view(&r, v);
            let (ax, ay) = axes(v);
            let e = [drawn["extent"][0].as_f64().unwrap(), drawn["extent"][1].as_f64().unwrap()];
            let ctx = format!("seed {seed} step {step} view {v}");
            assert!(
                (e[0] - kernel[ax]).abs() < 1e-6 && (e[1] - kernel[ay]).abs() < 1e-6,
                "D1 {ctx}: {e:?}"
            );
            assert!(
                num(drawn, "visible_length") >= 2.0 * (e[0] + e[1]) - 1e-6,
                "D5 {ctx}: {drawn}"
            );
        }
    }
}

#[test]
fn d7_the_same_drawing_is_the_same_bytes() {
    let rig = Rig::new("d7");
    rig.run(&["init", "plate", "--revision", "17"], None);
    for ext in ["svg", "pdf", "dxf"] {
        let a = rig.draw("plate", &["front", "top", "right", "iso"], &format!("a.{ext}"));
        let b = rig.draw("plate", &["front", "top", "right", "iso"], &format!("b.{ext}"));
        assert_eq!(a["sha256"], b["sha256"], "{ext}");
        let bytes = std::fs::read(rig.store.join(format!("a.{ext}"))).unwrap();
        assert_eq!(bytes.len(), usize::try_from(a["bytes"].as_u64().unwrap()).unwrap());
    }
}
