//! Deterministic simulation of the transaction engine.
//!
//! A seeded generator drives the engine with random dry-runs and commits:
//! good edits, bad units, unknown parameters, out-of-range values, stale
//! bases, reused idempotency keys, candidates that fail their checks. A small
//! model, which shares no code with the engine, predicts each outcome from
//! the plate's closed-form geometry. Any disagreement fails the test and
//! prints the seed, which reproduces the run exactly:
//!
//! ```sh
//! RINGWRIGHT_SIM_SEED=7 RINGWRIGHT_SIM_STEPS=2000 cargo test -p ringwright --test simulation
//! ```
// Test code: a failed unwrap is a failed test, and a scenario reads best in one piece.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::too_many_lines)]

use ringwright_core::doc::{Expect as Count, Reference, Select};
use ringwright_core::engine::{DryRunReport, Engine};
use ringwright_core::fixtures;
use ringwright_core::schema::{Check, Failure, FailureCode, Operation, Res, Transaction};
use ringwright_core::store::Store;
use ringwright_geom::InProcess;
use std::collections::BTreeMap;
use std::f64::consts::PI;

const SEEDS_DEFAULT: [u64; 3] = [1, 2, 3];
const STEPS_DEFAULT: usize = 150;
const CLEARANCE_REQUIRED: f64 = 5.0;
const PARAMETERS: [&str; 6] = [
    "plate.width",
    "plate.height",
    "plate.thickness",
    "holes.diameter",
    "holes.spacing_x",
    "holes.spacing_y",
];

/// xorshift64*: small, fast, and the same on every platform.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    /// A length between `lo` and `hi` millimetres, in quarter-millimetre
    /// steps: exactly representable in every unit the edits are written in.
    fn between(&mut self, lo: u32, hi: u32) -> f64 {
        f64::from(lo) + self.below(((hi - lo) * 4 + 1) as usize) as f64 / 4.0
    }
}

type Params = BTreeMap<&'static str, f64>;

/// One generated edit, with the value the model expects it to become in mm.
struct Edit {
    id: String,
    value: f64,
    unit: &'static str,
}

fn random_edit(rng: &mut Rng) -> Edit {
    if rng.chance(3) {
        return Edit { id: "plate.nope".into(), value: 1.0, unit: "mm" };
    }
    let id = PARAMETERS[rng.below(PARAMETERS.len())];
    let mm = if rng.chance(8) {
        // 3 mm is a legal value that makes most hole patterns overlap.
        [0.0, -5.0, 0.25, 5000.0, 3.0][rng.below(5)]
    } else {
        match id {
            "plate.width" => rng.between(60, 200),
            "plate.height" => rng.between(40, 120),
            "plate.thickness" => rng.between(2, 20),
            "holes.diameter" => rng.between(2, 12),
            "holes.spacing_x" => rng.between(10, 150),
            _ => rng.between(10, 90),
        }
    };
    let (unit, per_mm) = match rng.below(20) {
        0 => ("furlong", 1.0),
        1 | 2 => ("cm", 10.0),
        3 => ("m", 1000.0),
        4 => ("in", 25.4),
        _ => ("mm", 1.0),
    };
    Edit { id: id.into(), value: mm / per_mm, unit }
}

/// What the model expects of a dry-run.
#[derive(Debug, PartialEq)]
enum Expect {
    Fails(FailureCode),
    /// The plate is an ordinary one: the engine must measure exactly this.
    Regular {
        clearance: f64,
        volume: f64,
    },
    /// Holes touch each other or the rim. The engine may refuse or may report
    /// failing checks; it must never report that the checks passed.
    MustNotPass,
}

fn to_mm(value: f64, unit: &str) -> Option<f64> {
    let per_unit = match unit {
        "mm" => 1.0,
        "cm" => 10.0,
        "m" => 1000.0,
        "in" => 25.4,
        _ => return None,
    };
    Some(value * per_unit)
}

/// The model: applies edits the way the schema says, then classifies the plate.
fn predict(base: &Params, edits: &[Edit]) -> (Params, Expect) {
    let mut p = base.clone();
    for e in edits {
        let Some(slot) = PARAMETERS.iter().find(|n| **n == e.id) else {
            return (p, Expect::Fails(FailureCode::UnknownParameter));
        };
        let Some(mm) = to_mm(e.value, e.unit) else {
            return (p, Expect::Fails(FailureCode::UnitMismatch));
        };
        if mm <= 0.0 {
            return (p, Expect::Fails(FailureCode::InvalidValue));
        }
        p.insert(slot, mm);
    }
    let (w, h, t) = (p["plate.width"], p["plate.height"], p["plate.thickness"]);
    let (d, sx, sy) = (p["holes.diameter"], p["holes.spacing_x"], p["holes.spacing_y"]);
    let clearance = ((w - sx) / 2.0 - d / 2.0).min((h - sy) / 2.0 - d / 2.0);
    let apart = (sx - d).min(sy - d);
    // Every length is a multiple of 0.25 mm, so a gap is either at least 0.125 mm
    // or it is zero or negative: holes that touch or overlap each other or the rim.
    let regular = clearance > 0.1 && apart > 0.1;
    let volume = w * h * t - PI * d * d * t;
    (p, if regular { Expect::Regular { clearance, volume } } else { Expect::MustNotPass })
}

struct Candidate {
    digest: String,
    base: String,
    passed: bool,
    params: Params,
}

struct Sim<'a> {
    engine: Engine<'a>,
    rng: Rng,
    exact_volume: bool,
    head: u64,
    params: Params,
    candidates: Vec<Candidate>,
    /// Idempotency key -> (revision it produced, candidate, base).
    keys: BTreeMap<String, (u64, String, String)>,
    tally: BTreeMap<&'static str, usize>,
}

impl Sim<'_> {
    fn count(&mut self, what: &'static str) {
        *self.tally.entry(what).or_default() += 1;
    }

    fn head_is(&self, when: &str) {
        let head = self.engine.store.head("plate").unwrap();
        assert_eq!(head, format!("r{}", self.head), "head after {when}");
    }

    fn dry_run(&mut self) {
        let edits: Vec<Edit> =
            (0..1 + self.rng.below(3)).map(|_| random_edit(&mut self.rng)).collect();
        let stale = self.rng.chance(5);
        let base = format!("r{}", if stale { self.head + 1 } else { self.head });
        let tx = Transaction {
            schema_version: 1,
            document: "plate".into(),
            base_revision: base.clone(),
            operations: edits
                .iter()
                .map(|e| Operation::SetParameter {
                    id: e.id.clone(),
                    value: e.value,
                    unit: e.unit.into(),
                })
                .collect(),
            checks: vec![
                Check::ValidSolid { body: "plate.body".into() },
                Check::MinHoleEdgeClearance {
                    pattern: "plate.holes".into(),
                    boundary: "plate.outer_profile".into(),
                    at_least: CLEARANCE_REQUIRED,
                    unit: "mm".into(),
                },
            ],
        };
        let (params, expect) = match stale {
            true => (self.params.clone(), Expect::Fails(FailureCode::StaleRevision)),
            false => predict(&self.params, &edits),
        };
        let result = self.engine.dry_run(&tx);
        self.judge(&tx, &expect, &result);
        if let Ok(report) = &result {
            self.judge_staleness(&params, report);
        }
        if let Ok(report) = result {
            let passed = report.checks_passed;
            self.candidates.push(Candidate {
                digest: report.candidate_digest,
                base,
                passed,
                params,
            });
        }
        self.head_is("a dry-run");
    }

    /// Which features an edit must mark as changed, from the dependency
    /// structure of the plate alone: the sketch reads the outline and the
    /// spacing, the extrusion reads the sketch and the thickness, the holes
    /// read both and the diameter. A dependency edge the engine dropped shows
    /// up as a feature it calls unchanged that this says must change.
    fn must_change(&self, next: &Params) -> Vec<&'static str> {
        let differs = |name: &str| (self.params[name] - next[name]).abs() > 1e-7;
        let sketch = ["plate.width", "plate.height", "holes.spacing_x", "holes.spacing_y"]
            .iter()
            .any(|n| differs(n));
        let extrude = sketch || differs("plate.thickness");
        let holes = extrude || differs("holes.diameter");
        [(sketch, "plate.sketch"), (extrude, "plate.extrude"), (holes, "plate.holes")]
            .into_iter()
            .filter_map(|(changed, id)| changed.then_some(id))
            .collect()
    }

    fn judge_staleness(&self, next: &Params, report: &DryRunReport) {
        let must = self.must_change(next);
        assert_eq!(report.changed_features, must, "stale or over-invalidated features");
        let outputs: &[&str] =
            if must.contains(&"plate.holes") { &["plate.step", "plate.review_mesh"] } else { &[] };
        assert_eq!(report.invalidated_outputs, outputs, "outputs invalidated by {must:?}");
    }

    fn judge(&mut self, tx: &Transaction, expect: &Expect, result: &Res<DryRunReport>) {
        let context =
            || format!("{tx:?}\nexpected {expect:?}\ngot {:?}", result.as_ref().map(|r| &r.checks));
        match (expect, result) {
            (Expect::Fails(code), Err(f)) => {
                assert_eq!(f.code, *code, "{}", context());
                self.count("refused as predicted");
            }
            (Expect::Regular { clearance, volume }, Ok(r)) => {
                let check = |kind: &str| r.checks.iter().find(|c| c.kind == kind).unwrap();
                assert!(check("valid_solid").passed, "{}", context());
                let c = check("min_hole_edge_clearance");
                let measured = c.evidence["measured"].as_f64().unwrap();
                assert!(
                    (measured - clearance).abs() < 1e-6,
                    "clearance {measured} vs {clearance}\n{}",
                    context()
                );
                assert_eq!(c.passed, *clearance >= CLEARANCE_REQUIRED - 1e-6, "{}", context());
                assert_eq!(r.checks_passed, c.passed);
                let solid = &check("valid_solid").evidence;
                if self.exact_volume {
                    let kernel = solid["kernel_volume"].as_f64().unwrap();
                    assert!(
                        (kernel - volume).abs() <= 1e-9 * volume,
                        "volume {kernel} vs {volume}"
                    );
                }
                // A tessellation inscribes the holes, so it can only overestimate.
                let mesh = solid["tessellation_volume"].as_f64().unwrap();
                assert!(
                    mesh >= volume - 1e-6 && mesh - volume < 0.01 * volume,
                    "mesh {mesh} vs {volume}"
                );
                self.count(if c.passed {
                    "measured, checks pass"
                } else {
                    "measured, checks fail"
                });
            }
            (Expect::MustNotPass, Ok(r)) => {
                assert!(!r.checks_passed, "an irregular plate passed its checks\n{}", context());
                self.count("irregular, checks fail");
            }
            (Expect::MustNotPass, Err(f)) => {
                assert_ne!(f.code, FailureCode::Internal, "{f:?}\n{}", context());
                self.count("irregular, refused");
            }
            _ => panic!("the engine and the model disagree\n{}", context()),
        }
    }

    fn commit(&mut self) {
        let bogus = self.rng.chance(4);
        if self.candidates.is_empty() && !bogus {
            return;
        }
        let key = format!("key-{}", self.rng.below(8 + self.keys.len()));
        let (digest, base, passed, params) = match bogus {
            true => ("0".repeat(64), format!("r{}", self.head), false, self.params.clone()),
            false => {
                // Mostly recent candidates, so that many are still current.
                let back = self.rng.below(self.candidates.len().min(4));
                let c = &self.candidates[self.candidates.len() - 1 - back];
                (c.digest.clone(), c.base.clone(), c.passed, c.params.clone())
            }
        };
        let expected_base = if self.rng.chance(5) { "r1".to_string() } else { base.clone() };

        let expect: Result<u64, FailureCode> = match self.keys.get(&key) {
            Some((rev, d, b)) if *d == digest && *b == expected_base => Ok(*rev),
            Some(_) => Err(FailureCode::IdempotencyConflict),
            None if bogus => Err(FailureCode::CandidateNotFound),
            None if base != expected_base => Err(FailureCode::MalformedRequest),
            None if expected_base != format!("r{}", self.head) => Err(FailureCode::StaleRevision),
            None if !passed => Err(FailureCode::CheckFailed),
            None => Ok(self.head + 1),
        };
        let result: Result<String, Failure> =
            self.engine.commit("plate", &digest, &expected_base, &key).map(|r| r.revision);
        match (&expect, &result) {
            (Ok(rev), Ok(got)) => {
                assert_eq!(*got, format!("r{rev}"), "commit of {digest} with {key}");
                if *rev > self.head {
                    self.head = *rev;
                    self.params = params;
                    self.keys.insert(key, (*rev, digest, expected_base));
                    self.count("committed");
                } else {
                    self.count("commit replayed");
                }
            }
            (Err(code), Err(f)) => {
                assert_eq!(f.code, *code, "commit of {digest} on {expected_base} with {key}");
                self.count("commit refused as predicted");
            }
            _ => panic!(
                "commit of {digest} on {expected_base} with {key}: \
                 expected {expect:?}, got {result:?}"
            ),
        }
        self.head_is("a commit");
    }

    /// The stored head, read cold, holds exactly the parameters the model has.
    fn audit(&self) {
        let rec = self.engine.store.revision("plate", &format!("r{}", self.head)).unwrap();
        for (name, value) in &self.params {
            let stored = rec.document.parameters[*name].value.unwrap();
            assert!((stored - value).abs() < 1e-9, "{name}: stored {stored}, model {value}");
        }
    }
}

fn simulate(backend: &str, seed: u64, steps: usize) -> BTreeMap<&'static str, usize> {
    let dir = std::env::temp_dir()
        .join(format!("ringwright-sim-{}-{backend}-{seed}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    let store = Store::new(&dir);
    store.init(&fixtures::plate(), 1).unwrap();
    let worker = InProcess(backend.to_string());
    let info = ringwright_geom::info(backend).unwrap();
    let params: Params = [100.0, 60.0, 8.0, 6.0, 80.0, 40.0]
        .into_iter()
        .zip(PARAMETERS)
        .map(|(v, n)| (n, v))
        .collect();
    let mut sim = Sim {
        engine: Engine { store: &store, worker: &worker },
        // Seed 0 would make xorshift emit zeros forever.
        rng: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
        exact_volume: info.capabilities.iter().any(|c| c == "mass_properties"),
        head: 1,
        params,
        candidates: Vec::new(),
        keys: BTreeMap::new(),
        tally: BTreeMap::new(),
    };
    for step in 0..steps {
        match sim.rng.below(10) {
            0..=5 => sim.dry_run(),
            _ => sim.commit(),
        }
        if step % 25 == 0 {
            sim.audit();
        }
    }
    sim.audit();
    let tally = sim.tally;
    std::fs::remove_dir_all(&dir).unwrap();
    tally
}

#[test]
fn the_engine_agrees_with_an_independent_model_under_random_transactions() {
    let env = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok());
    let seeds: Vec<u64> = env("RINGWRIGHT_SIM_SEED").map_or(SEEDS_DEFAULT.to_vec(), |s| vec![s]);
    let steps = env("RINGWRIGHT_SIM_STEPS").map_or(STEPS_DEFAULT, |s| usize::try_from(s).unwrap());
    for backend in ringwright_geom::backends() {
        let mut total: BTreeMap<&'static str, usize> = BTreeMap::new();
        for seed in &seeds {
            eprintln!("simulating {backend}, seed {seed}, {steps} steps");
            for (what, n) in simulate(backend, *seed, steps) {
                *total.entry(what).or_default() += n;
            }
        }
        eprintln!("{backend}: {total:#?}");
        // A simulation that never reaches the interesting outcomes proves nothing.
        for must in
            ["committed", "measured, checks pass", "measured, checks fail", "refused as predicted"]
        {
            assert!(
                total.get(must).copied().unwrap_or(0) > 0,
                "[{backend}] no step ended in {must:?}"
            );
        }
    }
}

/// Changes a few bytes of `text` the way a damaged or hostile file might be.
fn mutate(rng: &mut Rng, text: &str) -> String {
    let mut bytes = text.as_bytes().to_vec();
    for _ in 0..1 + rng.below(4) {
        let at = rng.below(bytes.len());
        match rng.below(6) {
            0 => bytes[at] = b"0123456789.-+E#(),;'$* "[rng.below(23)],
            1 => drop(bytes.remove(at)),
            2 => bytes.insert(at, b"()#,9"[rng.below(5)]),
            3 => bytes.truncate(at.max(1)),
            4 => {
                // Repeat a slice: duplicate instances, doubled lists.
                let len = rng.below(200).min(bytes.len() - at);
                let slice = bytes[at..at + len].to_vec();
                bytes.splice(at..at, slice);
            }
            _ => {
                // Point one reference somewhere else, perhaps at itself.
                if let Some(hash) = bytes[at..].iter().position(|b| *b == b'#') {
                    let digits = format!("{}", rng.below(700));
                    let from = at + hash + 1;
                    let to = from + bytes[from..].iter().take_while(|b| b.is_ascii_digit()).count();
                    bytes.splice(from..to, digits.into_bytes());
                }
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The second reader takes whatever a kernel wrote. Whatever it is given, it
/// must answer or refuse; it must not panic, hang or report numbers that are
/// not numbers.
#[test]
fn the_step_reader_survives_damaged_files() {
    use ringwright_core::doc::Tolerance;
    use ringwright_core::eval::evaluate;
    use ringwright_core::geom_api::GeomRequest;

    const MUTATIONS: usize = 400;
    for backend in ringwright_geom::backends() {
        let request = GeomRequest {
            plan: evaluate(&fixtures::plate()).unwrap().plan,
            tolerance: Tolerance { linear: 1e-6, angular: 1e-9 },
            chord_tolerance: 0.01,
            want_step: true,
            timestamp: "2026-01-01T00:00:00Z".into(),
            views: Vec::new(),
        };
        let step = ringwright_geom::run(backend, &request).unwrap().step.unwrap();
        let intact = ringwright_stepcheck::read(&step).unwrap();
        assert_eq!(intact.holes.len(), 4);

        let mut rng = Rng(0x5EED ^ backend.len() as u64);
        let (mut refused, mut answered) = (0, 0);
        for _ in 0..MUTATIONS {
            let damaged = mutate(&mut rng, &step);
            match ringwright_stepcheck::read(&damaged) {
                Err(_) => refused += 1,
                Ok(report) => {
                    answered += 1;
                    let numbers =
                        report.bbox_min.iter().chain(&report.bbox_max).chain([&report.volume]);
                    assert!(
                        numbers.clone().all(|v| v.is_finite()),
                        "non-finite report from a damaged file"
                    );
                }
            }
        }
        eprintln!(
            "{backend}: {MUTATIONS} damaged STEP files, {refused} refused, {answered} answered"
        );
        assert!(
            refused > 0 && answered > 0,
            "[{backend}] the mutations are not exercising both paths"
        );
    }
}

/// What the model expects of the two face references on the relief fixture.
#[derive(Debug, PartialEq)]
enum Faces {
    /// Both annotations resolve; the body has this volume.
    Resolve {
        volume: f64,
    },
    Refused(FailureCode),
    /// The cut's edge coincides with the plate's: no claim either way.
    Unspecified,
}

/// The relief model. `r` is (width, length, depth) of the cut, `height` the
/// plate's, and `pinned` whether the datum was repaired to pick the face
/// nearest (-30, 0, top).
fn predict_faces(r: [f64; 3], height: f64, pinned: bool) -> Faces {
    let [width, length, depth] = r;
    if length == height || width == 100.0 {
        return Faces::Unspecified;
    }
    let plate = (100.0 * height - 4.0 * PI * 9.0) * 8.0;
    let through = length > height;
    if width > 100.0 {
        // The cut spans the plate's width: nothing of the top is left, or two
        // strips either side of it, equally far from the pinned point.
        return Faces::Refused(if through {
            FailureCode::MissingReference
        } else {
            FailureCode::AmbiguousReference
        });
    }
    match (through, pinned) {
        // A pocket: the top is still one face.
        (false, _) => Faces::Resolve { volume: plate - width * length * depth },
        // A slot: two halves. Only a pinned datum knows which one it means.
        (true, true) => Faces::Resolve { volume: plate - width * height * depth },
        (true, false) => Faces::Refused(FailureCode::AmbiguousReference),
    }
}

/// RFC 0001 section 4 under random edits: a reference resolves, or the edit is
/// refused as ambiguous or missing, exactly when the geometry says so, and a
/// reference only ever changes by an explicit repair.
#[test]
fn face_references_agree_with_the_model_under_random_relief_edits() {
    const STEPS: usize = 200;
    let with_history = |b: &&str| {
        ringwright_geom::info(b).unwrap().capabilities.iter().any(|c| c == "face_history")
    };
    for backend in ringwright_geom::backends().into_iter().filter(with_history) {
        let dir = std::env::temp_dir()
            .join(format!("ringwright-sim-relief-{}-{backend}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        let store = Store::new(&dir);
        store.init(&fixtures::relief(), 1).unwrap();
        let worker = InProcess(backend.to_string());
        let engine = Engine { store: &store, worker: &worker };
        let mut rng = Rng(0xFACE);
        // Committed state: cut (width, length, depth), plate height, datum pinned.
        let (mut cut, mut height, mut pinned, mut head) = ([10.0, 40.0, 3.0], 60.0, false, 1u64);
        let mut tally: BTreeMap<String, usize> = BTreeMap::new();

        for step in 0..STEPS {
            let (mut next, mut next_height, mut next_pinned) = (cut, height, pinned);
            let mut operations = Vec::new();
            let mut set = |id: &str, value: f64| {
                operations.push(Operation::SetParameter {
                    id: id.into(),
                    value,
                    unit: "mm".into(),
                });
            };
            for _ in 0..1 + rng.below(2) {
                match rng.below(4) {
                    0 => {
                        next[0] = if rng.chance(15) { 130.0 } else { rng.between(2, 40) };
                        set("relief.width", next[0]);
                    }
                    1 => {
                        next[1] = rng.between(10, 140);
                        set("relief.length", next[1]);
                    }
                    2 => {
                        next[2] = rng.between(1, 7);
                        set("relief.depth", next[2]);
                    }
                    _ => {
                        next_height = rng.between(50, 120);
                        set("plate.height", next_height);
                    }
                }
            }
            if rng.chance(12) {
                // A repair either pins the datum to the left half or returns
                // it to "whatever the top is".
                next_pinned = !pinned;
                let select =
                    if next_pinned { Select::Nearest([-30.0, 0.0, 8.0]) } else { Select::All };
                operations.push(Operation::RepairReference {
                    annotation: "mount.datum".into(),
                    face: Reference {
                        feature: "plate.extrude".into(),
                        role: "end_cap".into(),
                        select,
                        expect: Count::Exactly(1),
                    },
                });
            }
            let tx = Transaction {
                schema_version: 1,
                document: "relief".into(),
                base_revision: format!("r{head}"),
                operations,
                checks: vec![Check::ValidSolid { body: "plate.body".into() }],
            };
            let expect = predict_faces(next, next_height, next_pinned);
            let result = engine.dry_run(&tx);
            let context = || format!("step {step}: {tx:?}\nexpected {expect:?}");
            match (&expect, &result) {
                (Faces::Unspecified, _) => {}
                (Faces::Refused(code), Err(f)) => assert_eq!(f.code, *code, "{f:?}\n{}", context()),
                (Faces::Resolve { volume }, Ok(report)) => {
                    assert!(report.checks_passed, "{}", context());
                    assert_eq!(report.references.len(), 2);
                    let datum =
                        report.references.iter().find(|r| r.annotation == "mount.datum").unwrap();
                    assert_eq!(datum.faces.len(), 1, "{}", context());
                    assert!(
                        !next_pinned || next[1] < next_height || datum.faces[0].centroid[0] < 0.0
                    );
                    let kernel = report.checks[0].evidence["kernel_volume"].as_f64().unwrap();
                    assert!(
                        (kernel - volume).abs() <= 1e-9 * volume,
                        "volume {kernel} vs {volume}\n{}",
                        context()
                    );
                }
                _ => panic!(
                    "the engine and the model disagree\n{}\ngot {:?}",
                    context(),
                    result.map(|r| r.references)
                ),
            }
            *tally
                .entry(format!("{expect:?}").split(['(', ' ']).next().unwrap().to_string())
                .or_default() += 1;
            // Commit about a third of the candidates that resolved.
            if let (Ok(report), true) = (&result, rng.chance(35)) {
                let key = format!("step-{step}");
                let receipt = engine
                    .commit("relief", &report.candidate_digest, &format!("r{head}"), &key)
                    .unwrap();
                head += 1;
                assert_eq!(receipt.revision, format!("r{head}"));
                (cut, height, pinned) = (next, next_height, next_pinned);
            }
            assert_eq!(store.head("relief").unwrap(), format!("r{head}"));
        }
        eprintln!("{backend}: {tally:?}, head r{head}");
        for must in ["Resolve", "Refused"] {
            assert!(
                tally.get(must).copied().unwrap_or(0) > 10,
                "[{backend}] too few {must} outcomes: {tally:?}"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
