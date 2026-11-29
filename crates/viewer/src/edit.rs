//! A local, explicit editing session. The viewer proposes and displays;
//! only the existing Ringwright CLI evaluates and commits the transaction.

use crate::model::{self, Model};
use ringwright_core::schema::{
    Check, CheckResult, CommitReceipt, Generator, Operation, Transaction,
};
use serde::Deserialize;
use serde_json::Value;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone)]
struct Target {
    cli: PathBuf,
    store: PathBuf,
    document: String,
    backend: String,
    parameter: String,
    checks: Vec<Check>,
}

#[derive(Debug)]
enum Fault {
    Refused { code: String, message: String },
    Unconfirmed(String),
}

impl Fault {
    fn text(&self) -> String {
        match self {
            Self::Refused { code, message } => format!("{code}: {message}"),
            Self::Unconfirmed(message) => message.clone(),
        }
    }

    fn stale(&self) -> bool {
        matches!(self, Self::Refused { code, .. } if code == "STALE_REVISION")
    }
}

type ResultOf<T> = Result<T, Fault>;

fn unconfirmed(text: impl ToString) -> Fault {
    Fault::Unconfirmed(text.to_string())
}

impl Target {
    fn call(&self, args: &[&str], input: Option<Vec<u8>>, dry_run: bool) -> ResultOf<Value> {
        let mut command = Command::new(&self.cli);
        command.arg("--store").arg(&self.store).args(["--backend", &self.backend]);
        command.env_remove("RINGWRIGHT_SERVER").args(args);
        command.stdout(Stdio::piped()).stderr(Stdio::null());
        command.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
        let mut child = command.spawn().map_err(unconfirmed)?;
        if let Some(bytes) = input {
            let written =
                child.stdin.take().is_some_and(|mut stdin| stdin.write_all(&bytes).is_ok());
            if !written {
                drop(child.kill());
                drop(child.wait());
                return Err(unconfirmed("could not submit the transaction"));
            }
        }
        let out = child.wait_with_output().map_err(unconfirmed)?;
        let json: Value = serde_json::from_slice(&out.stdout)
            .map_err(|e| unconfirmed(format!("no valid CLI reply: {e}")))?;
        match (json["ok"].as_bool(), out.status.code()) {
            (Some(true), Some(0)) => Ok(json["result"].clone()),
            (Some(true), Some(3)) if dry_run => Ok(json["result"].clone()),
            (Some(false), Some(1)) => Err(Fault::Refused {
                code: json["failure"]["code"].as_str().unwrap_or("REFUSED").into(),
                message: json["failure"]["message"].as_str().unwrap_or("request refused").into(),
            }),
            _ => Err(unconfirmed(format!("unexpected CLI exit: {}", out.status))),
        }
    }

    fn inspect(&self, expected: Option<&str>) -> ResultOf<Base> {
        let info = self.call(&["inspect", &self.document], None, false)?;
        let head = info["revision"].as_str().ok_or_else(|| unconfirmed("missing revision"))?;
        if expected.is_some_and(|r| r != head) {
            return Err(unconfirmed(format!(
                "document is at {head}; reopen against that revision"
            )));
        }
        if info["document"] != self.document || info["geometry_backend"]["name"] != self.backend {
            return Err(unconfirmed("inspect returned a different document or backend"));
        }
        let param = info["parameters"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|p| p["id"] == self.parameter)
            .ok_or_else(|| unconfirmed("no such parameter"))?;
        let unit = param["unit"].as_str().ok_or_else(|| unconfirmed("missing parameter unit"))?;
        let value =
            param["value"].as_f64().ok_or_else(|| unconfirmed("missing parameter value"))?;
        let version = info["geometry_backend"]["version"]
            .as_str()
            .ok_or_else(|| unconfirmed("missing backend version"))?;
        Ok(Base {
            revision: head.into(),
            version: version.into(),
            unit: unit.into(),
            value,
            editable: param["editable"] == true,
        })
    }

    fn preview(&self, base: &Base, value: f64) -> ResultOf<(Preview, Model)> {
        let tx = Transaction {
            schema_version: 1,
            document: self.document.clone(),
            base_revision: base.revision.clone(),
            operations: vec![Operation::SetParameter {
                id: self.parameter.clone(),
                value,
                unit: base.unit.clone(),
            }],
            checks: self.checks.clone(),
        };
        let input = serde_json::to_vec(&tx).map_err(unconfirmed)?;
        let reply = self.call(&["dry-run", "--brief", "-"], Some(input), true)?;
        let p: Preview = serde_json::from_value(reply).map_err(unconfirmed)?;
        if p.document != self.document
            || p.base_revision != base.revision
            || p.generator.backend != self.backend
            || p.generator.backend_version != base.version
            || !hex_digest(&p.candidate_digest)
            || !hex_digest(&p.review_geometry.mesh_digest)
            || p.checks.len() != self.checks.len()
            || p.checks.is_empty()
            || p.checks_passed != p.checks.iter().all(|check| check.passed)
            || p.changed_parameters.len() != 1
            || p.changed_parameters[0].id != self.parameter
            || p.changed_parameters[0].unit != base.unit
            || p.changed_parameters[0].to != value
            || p.changed_parameters[0].from != base.value
        {
            return Err(unconfirmed("the preview does not match this edit"));
        }
        let title = format!("{} {} preview", p.document, p.base_revision);
        let model =
            model::verified_obj(&p.review_geometry.mesh, &p.review_geometry.mesh_digest, &title)
                .map_err(unconfirmed)?;
        Ok((p, model))
    }

    fn apply(&self, request: &Apply) -> ResultOf<CommitReceipt> {
        let reply = self.call(
            &[
                "commit",
                "--document",
                &self.document,
                "--candidate",
                &request.digest,
                "--base",
                &request.base,
                "--key",
                &request.key,
            ],
            None,
            false,
        )?;
        let receipt: CommitReceipt = serde_json::from_value(reply).map_err(unconfirmed)?;
        if receipt.document != self.document
            || receipt.parent != request.base
            || receipt.candidate_digest != request.digest
            || receipt.idempotency_key != request.key
        {
            return Err(unconfirmed("receipt does not match this Apply"));
        }
        Ok(receipt)
    }
}

fn hex_digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Clone)]
struct Base {
    revision: String,
    version: String,
    unit: String,
    value: f64,
    editable: bool,
}

#[derive(Deserialize)]
struct Geometry {
    mesh: PathBuf,
    mesh_digest: String,
}

#[derive(Deserialize)]
struct Change {
    id: String,
    from: f64,
    to: f64,
    unit: String,
}

#[derive(Deserialize)]
struct Preview {
    document: String,
    base_revision: String,
    candidate_digest: String,
    generator: Generator,
    review_geometry: Geometry,
    changed_parameters: Vec<Change>,
    checks: Vec<CheckResult>,
    checks_passed: bool,
}

#[derive(Clone)]
struct Apply {
    base: String,
    digest: String,
    key: String,
    value: f64,
}

enum Finished {
    Preview(Box<ResultOf<(Preview, Model)>>),
    Apply(Apply, ResultOf<CommitReceipt>),
    Inspect(ResultOf<Base>),
}

pub struct Session {
    target: Target,
    base: Base,
    input: String,
    status: String,
    shown: Option<Preview>,
    presented: bool,
    stale: bool,
    uncertain: Option<Apply>,
    busy: Option<Receiver<Finished>>,
    applying: Option<Apply>,
    discard_pending: bool,
    next_model: Option<Model>,
    sequence: u64,
    nonce: u128,
}

impl Session {
    pub fn open(args: &[String]) -> Result<Self, String> {
        let [cli, store, doc, base, backend, parameter, checks] = args else {
            return Err("use --edit CLI STORE DOCUMENT BASE BACKEND PARAMETER CHECKS.json".into());
        };
        let file = std::fs::File::open(checks).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.take(65_537).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() > 65_536 {
            return Err("check list is larger than 64 KiB".into());
        }
        let checks: Vec<Check> = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        if checks.is_empty() {
            return Err("supply at least one explicit check".into());
        }
        let target = Target {
            cli: std::fs::canonicalize(cli).map_err(|e| format!("CLI: {e}"))?,
            store: std::fs::canonicalize(store).map_err(|e| format!("store: {e}"))?,
            document: doc.clone(),
            backend: backend.clone(),
            parameter: parameter.clone(),
            checks,
        };
        let base = target.inspect(Some(base)).map_err(|e| e.text())?;
        let nonce =
            SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_nanos();
        let input = base.value.to_string();
        Ok(Self {
            target,
            base,
            input,
            nonce,
            status: "Enter a dimension and select Preview.".into(),
            shown: None,
            presented: false,
            stale: false,
            uncertain: None,
            busy: None,
            applying: None,
            discard_pending: false,
            next_model: None,
            sequence: 0,
        })
    }

    fn clear_preview(&mut self) {
        self.shown = None;
        self.presented = false;
        self.next_model = Some(Model {
            title: format!("{} {}", self.target.document, self.base.revision),
            radius: 1.0,
            ..Model::default()
        });
    }

    fn job(&mut self, work: impl FnOnce(Target) -> Finished + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        let target = self.target.clone();
        std::thread::spawn(move || drop(tx.send(work(target))));
        self.busy = Some(rx);
    }

    fn preview(&mut self) {
        if !self.base.editable || self.stale || self.busy.is_some() || self.uncertain.is_some() {
            return;
        }
        let Some(value) = self.input.trim().parse::<f64>().ok().filter(|v| v.is_finite()) else {
            self.status = "Enter a finite number.".into();
            return;
        };
        self.clear_preview();
        let base = self.base.clone();
        self.status = "Building candidate…".into();
        self.job(move |target| Finished::Preview(Box::new(target.preview(&base, value))));
    }

    fn can_apply(&self) -> bool {
        self.presented
            && self.busy.is_none()
            && !self.stale
            && self.uncertain.is_none()
            && self.shown.as_ref().is_some_and(|p| p.checks_passed)
    }

    fn apply(&mut self) {
        if self.busy.is_some() {
            return;
        }
        let request = if let Some(request) = self.uncertain.take() {
            request
        } else {
            if !self.can_apply() {
                return;
            }
            let Some(p) = &self.shown else { return };
            let Some(change) = p.changed_parameters.first() else { return };
            self.sequence += 1;
            Apply {
                base: p.base_revision.clone(),
                digest: p.candidate_digest.clone(),
                key: format!("viewer-{}-{}-{}", std::process::id(), self.nonce, self.sequence),
                value: change.to,
            }
        };
        self.applying = Some(request.clone());
        self.status = "Applying reviewed candidate…".into();
        self.job(move |target| {
            let result = target.apply(&request);
            Finished::Apply(request, result)
        });
    }

    fn finish_apply(&mut self, request: Apply, result: ResultOf<CommitReceipt>) {
        self.applying = None;
        match result {
            Ok(receipt) => {
                self.base.revision = receipt.revision;
                self.base.value = request.value;
                self.shown = None;
                self.presented = false;
                self.status =
                    format!("Committed {} ({}).", self.base.revision, receipt.candidate_digest);
            }
            Err(fault @ Fault::Unconfirmed(_)) => {
                self.status =
                    format!("Apply outcome unknown. Retry the same request. {}", fault.text());
                self.uncertain = Some(request);
            }
            Err(fault) => self.refuse(fault),
        }
    }

    fn refuse(&mut self, fault: Fault) {
        self.stale = fault.stale();
        self.clear_preview();
        self.status = fault.text();
    }

    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.busy else { return false };
        let finished = match rx.try_recv() {
            Ok(done) => Some(done),
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => None,
        };
        self.busy = None;
        if std::mem::take(&mut self.discard_pending) {
            return true;
        }
        match finished {
            Some(Finished::Preview(result)) => match *result {
                Ok((preview, model)) => {
                    self.status = "Candidate ready. Review geometry and checks.".into();
                    self.shown = Some(preview);
                    self.presented = false;
                    self.next_model = Some(model);
                }
                Err(fault) => self.refuse(fault),
            },
            Some(Finished::Apply(request, result)) => self.finish_apply(request, result),
            Some(Finished::Inspect(result)) => match result {
                Ok(base) => {
                    self.input = base.value.to_string();
                    self.base = base;
                    self.stale = false;
                    self.clear_preview();
                    self.status = "Current revision loaded. Preview the edit again.".into();
                }
                Err(fault) => self.status = fault.text(),
            },
            None => {
                self.status =
                    "The operation stopped without a result. Reopen to inspect HEAD.".into()
            }
        }
        true
    }

    pub fn applying(&self) -> bool {
        self.applying.is_some()
    }

    pub fn model_pending(&self) -> bool {
        self.next_model.is_some()
    }

    pub fn take_model(&mut self) -> Option<Model> {
        self.next_model.take()
    }

    /// Only the window calls this, after presenting the frame that uses the mesh.
    pub fn observe_frame(&mut self, visible: bool) -> bool {
        let ready = visible && self.shown.is_some() && self.next_model.is_none();
        std::mem::replace(&mut self.presented, ready) != ready
    }

    pub fn panel(&mut self, ui: &mut egui::Ui) {
        ui.label(format!(
            "{} · {} · {}",
            self.target.document, self.base.revision, self.target.backend
        ));
        ui.label(format!("{} ({})", self.target.parameter, self.base.unit));
        ui.label(format!("Current: {}", self.base.value));
        let idle = self.applying.is_none() && self.uncertain.is_none();
        let editable = idle && !self.stale && self.base.editable;
        let changed =
            ui.add_enabled(editable, egui::TextEdit::singleline(&mut self.input)).changed();
        if changed {
            self.cancel();
            self.status = "Input changed. Preview again.".into();
        }
        if !self.base.editable {
            ui.label("Derived parameter (read-only)");
        }
        ui.horizontal(|ui| self.buttons(ui, editable, idle));
        ui.label(&self.status);
        if let Some(p) = &self.shown {
            let change = &p.changed_parameters[0];
            ui.label(format!("{} → {} {}", change.from, change.to, change.unit));
            let short = &p.candidate_digest[..12];
            ui.label(format!("Candidate {short}")).on_hover_text(&p.candidate_digest);
            egui::ScrollArea::vertical().max_height(145.0).show(ui, |ui| {
                for check in &p.checks {
                    let state = if check.passed { "Pass" } else { "Fail" };
                    ui.collapsing(format!("{state}: {}", check.kind), |ui| {
                        ui.label(&check.message);
                        ui.label(check.evidence.to_string());
                    });
                }
            });
        }
    }

    fn cancel(&mut self) {
        self.discard_pending = self.busy.is_some();
        self.clear_preview();
        self.status = "Preview discarded. Nothing was applied.".into();
    }

    fn buttons(&mut self, ui: &mut egui::Ui, editable: bool, idle: bool) {
        let free = self.busy.is_none();
        if ui.add_enabled(editable && free, egui::Button::new("Preview")).clicked() {
            self.preview();
        }
        let retry = self.uncertain.is_some();
        let label = if retry { "Retry Apply" } else { "Apply" };
        if ui.add_enabled(self.can_apply() || (retry && free), egui::Button::new(label)).clicked() {
            self.apply();
        }
        if ui
            .add_enabled(
                idle && (self.shown.is_some() || !free) && !self.stale,
                egui::Button::new("Cancel"),
            )
            .clicked()
        {
            self.cancel();
        }
        if self.stale && free && ui.button("Reload HEAD").clicked() {
            self.status = "Reading current revision…".into();
            self.job(|target| Finished::Inspect(target.inspect(None)));
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use serde_json::json;

    fn temp(label: &str) -> PathBuf {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir =
            std::env::temp_dir().join(format!("rw-edit-{label}-{}-{now}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    fn finish(s: &mut Session) {
        let start = std::time::Instant::now();
        while !s.poll() && start.elapsed().as_secs() < 15 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(s.busy.is_none(), "editor worker timed out");
    }

    #[test]
    fn review_bytes_are_checked_before_loading_a_model() {
        let d = temp("mesh");
        let p = d.join("review.obj");
        let obj = b"v 0 0 0\nv 2 0 0\nv 0 2 0\nf 1 2 3\n";
        let hash = ringwright_core::digest::sha256_hex(obj);
        std::fs::write(&p, obj).unwrap();
        let loaded = model::verified_obj(&p, &hash, "candidate").unwrap();
        assert_eq!(loaded.triangles, 1);
        std::fs::write(&p, b"rewritten").unwrap();
        assert!(model::verified_obj(&p, &hash, "candidate").unwrap_err().contains("digest"));
        assert_eq!(loaded.triangles, 1);
        std::fs::remove_dir_all(d).unwrap();
    }

    fn plate_session() -> (PathBuf, Session) {
        let d = temp("live");
        let cli = std::env::var("RINGWRIGHT_TEST_CLI").expect("absolute path to built ringwright");
        let store = d.join("store");
        let checks = d.join("checks.json");
        std::fs::create_dir(&store).unwrap();
        let args = ["--store", store.to_str().unwrap(), "--backend", "truck"];
        let init = Command::new(&cli)
            .env_remove("RINGWRIGHT_SERVER")
            .args(args)
            .args(["init", "plate", "--revision", "17"])
            .output()
            .unwrap();
        assert!(init.status.success(), "{:?}", init);
        std::fs::write(
            &checks,
            json!([
                {"kind":"valid_solid","body":"plate.body"},
                {"kind":"min_hole_edge_clearance","pattern":"plate.holes",
                 "boundary":"plate.outer_profile","at_least":5,"unit":"mm"}
            ])
            .to_string(),
        )
        .unwrap();
        let session = Session::open(&[
            cli,
            store.to_str().unwrap().into(),
            "plate".into(),
            "r17".into(),
            "truck".into(),
            "plate.width".into(),
            checks.to_str().unwrap().into(),
        ])
        .unwrap();

        (d, session)
    }

    /// Pass the real Ringwright binary using RINGWRIGHT_TEST_CLI and run with --ignored.
    #[test]
    #[ignore = "needs a separately built ringwright CLI"]
    fn editor_round_trip_with_real_cli() {
        let (d, mut s) = plate_session();

        // Cancel a result in flight; the old response must not make Apply available.
        s.input = "140".into();
        s.preview();
        s.cancel();
        finish(&mut s);
        assert!(!s.can_apply() && s.shown.is_none());
        assert_eq!(s.target.inspect(None).unwrap().revision, "r17");

        // A failed check still gives review geometry but never enables Apply.
        s.input = "94".into();
        s.preview();
        finish(&mut s);
        assert!(s.take_model().unwrap().triangles > 0);
        assert!(s.observe_frame(true));
        s.apply();
        assert!(!s.applying() && !s.can_apply());

        s.input = "140".into();
        s.preview();
        finish(&mut s);
        assert!(!s.can_apply());
        let shape = s.take_model().unwrap();
        assert!((shape.high[0] - shape.low[0] - 140.0).abs() < 1e-3);
        assert!(s.observe_frame(true) && s.can_apply());
        assert!(s.observe_frame(false) && !s.can_apply());
        assert!(s.observe_frame(true) && s.can_apply());

        // Another client commits a different edit before Apply.
        let (other, _) = s.target.preview(&s.base, 120.0).unwrap();
        let other_req = Apply {
            base: "r17".into(),
            digest: other.candidate_digest,
            key: "other-client".into(),
            value: 120.0,
        };
        let first = s.target.apply(&other_req).unwrap();
        assert_eq!(first.revision, "r18");
        assert_eq!(s.target.apply(&other_req).unwrap().revision, first.revision);
        s.apply();
        finish(&mut s);
        assert!(s.stale && !s.can_apply() && s.shown.is_none());
        assert_eq!(s.target.inspect(None).unwrap().value, 120.0);

        s.job(|t| Finished::Inspect(t.inspect(None)));
        finish(&mut s);
        s.input = "140".into();
        s.preview();
        finish(&mut s);
        assert!(s.take_model().is_some());
        let digest = s.shown.as_ref().unwrap().candidate_digest.clone();
        assert!(s.observe_frame(true) && s.can_apply());
        s.apply();
        finish(&mut s);
        assert_eq!(s.target.inspect(None).unwrap().revision, "r19");
        assert!(s.status.contains(&digest) && !s.can_apply());
        std::fs::remove_dir_all(d).unwrap();
    }
}
