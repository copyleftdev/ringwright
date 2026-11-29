//! `ringwright`: headless entry point. Every command prints one JSON document.

mod mcp;
mod pool;
#[cfg(unix)]
mod server;
mod viewer;
mod worker;

use pool::JobWorker;
use ringwright_core::assembly::Assembly;
use ringwright_core::doc::{self, Document};
use ringwright_core::engine::{self, Engine};
use ringwright_core::fixtures;
use ringwright_core::geom_api::BackendInfo;
use ringwright_core::limits::{self, TRANSACTION_BYTES_MAX};
use ringwright_core::schema::*;
use ringwright_core::store::Store;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::io::Read;
use std::time::Duration;
use worker::ProcessWorker;

const TIMEOUT_MS_DEFAULT: u64 = 30_000;
/// Exit status when an internal invariant was violated.
pub(crate) const EXIT_INVARIANT: i32 = 101;

const USAGE: &str = "\
ringwright [--store DIR] [--backend NAME] [--timeout-ms N] <command>

  schema                                   operations, checks, units, formats, limits, failure codes
  backends                                 geometry backends built into this binary
  create <name> [--unit U]                 create an empty document, to design in
  init <fixture> [--revision N]            create a fixture: plate, relief, bracket or link
  inspect <document>                       revision, parameters, dependencies, supported checks
  dry-run [--brief] <file|->               evaluate a transaction as an isolated candidate;
                                           --brief gives a count in place of the face list
  commit --document D --candidate DIGEST --base REV --key KEY
  export --document D --revision REV [--format step|mesh]
  release --document D --revision REV --approver NAME
                                           generate every declared output and record the manifest
  history <document>                       revisions back from the head, with their operations
  assemble [--scene FILE.rwv] [--image FILE.png] [--look V] [--show] <file|->
                                           put committed parts together and check them against
                                           each other; --scene keeps what was put together,
                                           --image draws it, --show opens it in a window
  view --document D [--revision REV | --candidate DIGEST] [--image FILE.png] [--look V]
                                           show the body in a window that follows the document
                                           (the head by default), or draw it to a PNG file;
                                           V is iso, front, top or right
  drawing --document D --out FILE.svg|pdf|dxf [--revision REV | --candidate DIGEST]
          [--views front,top,right,iso] [--sheet A4|A3|A2|A1] [--scale 2:1] [--no-hidden]
                                           project the body into standard views with hidden
                                           lines removed (third angle), dimension its overall
                                           extents and write one drawing sheet (occt backend)
  picked <document>                        the face last clicked in that document's viewer:
                                           its name, as a feature refers to it
  probe-step <file> [--export-to FILE]     import a foreign STEP file and report what survives;
                                           optionally keep the kernel's own export of it
  mcp                                      serve these commands as MCP tools on stdio
  serve [--socket PATH] [--jobs N] [--cache-mb M]
                                           run commands for many callers in this one process: no
                                           more than N geometry workers at once (the machine's
                                           cores by default), and what one job built the next is
                                           given. A command run with RINGWRIGHT_SERVER set to the
                                           socket, or with --server PATH, is handed to it
  serve --stats | --stop                   ask a running server what it has done, or to finish
                                           the jobs in hand and stop

Defaults: --store $RINGWRIGHT_STORE or ./.ringwright, --backend $RINGWRIGHT_BACKEND or the
most capable built-in backend (occt when built in, else truck), --timeout-ms
$RINGWRIGHT_TIMEOUT_MS or 30000.
Exit status: 0 success, 1 failure, 3 dry-run or assemble completed with failing checks,
101 internal invariant violated (still one JSON document on stdout).";

pub(crate) struct Args {
    pub rest: Vec<String>,
}

impl Args {
    /// Removes `--name value` and returns the value.
    fn opt(&mut self, name: &str) -> Res<Option<String>> {
        let Some(i) = self.rest.iter().position(|a| a == name) else {
            return Ok(None);
        };
        if i + 1 >= self.rest.len() {
            return Err(malformed(format!("{name} needs a value")));
        }
        let value = self.rest.remove(i + 1);
        self.rest.remove(i);
        Ok(Some(value))
    }
    /// Whether a flag that takes no value is present; it is removed.
    fn flag(&mut self, name: &str) -> bool {
        let at = self.rest.iter().position(|a| a == name);
        at.map(|i| self.rest.remove(i)).is_some()
    }
    fn required(&mut self, name: &str) -> Res<String> {
        self.opt(name)?.ok_or_else(|| malformed(format!("{name} is required")))
    }
    fn number(&mut self, name: &str, default: u64) -> Res<u64> {
        match self.opt(name)? {
            Some(n) => n.parse().map_err(|_| malformed(format!("{name} {n:?} is not a number"))),
            None => Ok(default),
        }
    }
    fn positional(&mut self, what: &str) -> Res<String> {
        if self.rest.is_empty() {
            return Err(malformed(format!("missing {what}")));
        }
        Ok(self.rest.remove(0))
    }
    fn done(&self) -> Res<()> {
        match self.rest.first() {
            None => Ok(()),
            Some(a) => Err(malformed(format!("unexpected argument {a:?}"))),
        }
    }
}

fn malformed(m: String) -> Failure {
    Failure::new(FailureCode::MalformedRequest, m)
}

fn to_json<T: Serialize>(value: T) -> Res<Value> {
    serde_json::to_value(value).map_err(Failure::internal)
}

/// Where documents live, which kernel builds them, and how long it may take.
pub(crate) struct Settings {
    pub store_dir: String,
    pub backend: String,
    pub timeout_ms: u64,
}

impl Settings {
    fn from(args: &mut Args) -> Res<Settings> {
        let store_dir = args
            .opt("--store")?
            .or_else(|| std::env::var("RINGWRIGHT_STORE").ok())
            .unwrap_or_else(|| ".ringwright".into());
        let backend = args
            .opt("--backend")?
            .or_else(|| std::env::var("RINGWRIGHT_BACKEND").ok())
            .or_else(|| ringwright_geom::backends().first().map(|s| s.to_string()))
            .ok_or_else(|| {
                Failure::new(
                    FailureCode::UnsupportedOperation,
                    "this binary has no geometry backend",
                )
            })?;
        // A machine that is busy with many builds at once can be given more time for all of them.
        let usual = std::env::var("RINGWRIGHT_TIMEOUT_MS")
            .ok()
            .and_then(|ms| ms.parse().ok())
            .unwrap_or(TIMEOUT_MS_DEFAULT);
        Ok(Settings { store_dir, backend, timeout_ms: args.number("--timeout-ms", usual)? })
    }
}

/// What every command needs: where documents live and which kernel builds them.
pub(crate) struct Session {
    store_dir: String,
    store: Store,
    worker: JobWorker,
}

impl Session {
    /// A session that does its own work, with nothing shared.
    fn alone(settings: Settings) -> Session {
        let process = ProcessWorker {
            backend: settings.backend,
            timeout: Duration::from_millis(settings.timeout_ms),
        };
        Session {
            store: Store::new(&settings.store_dir),
            store_dir: settings.store_dir,
            worker: JobWorker { process, pool: None },
        }
    }

    fn engine(&self) -> Engine<'_> {
        Engine { store: &self.store, worker: &self.worker }
    }
}

/// Every operation a transaction may carry, with its fields.
fn operations() -> Value {
    json!([
        { "op": "set_parameter",
          "fields": { "id": "parameter id", "value": "number", "unit": "length unit" } },
        { "op": "add_parameter",
          "fields": { "id": "parameter id", "parameter": {
              "value": "number, for a driving parameter",
              "expr": "expression, for a derived one",
              "unit": "length unit",
              "greater_than": "optional exclusive lower bound",
              "description": "optional" } } },
        { "op": "remove_parameter", "fields": { "id": "parameter id" } },
        { "op": "add_feature",
          "fields": { "feature": "{id, version, type, ...}: see vocabulary.features" } },
        { "op": "replace_feature",
          "fields": { "feature": "a feature with the id of the one it replaces" } },
        { "op": "remove_feature", "fields": { "id": "feature id" } },
        { "op": "set_name",
          "fields": { "name": "name for checks and outputs to use",
                      "reference": "see vocabulary.reference" } },
        { "op": "remove_name", "fields": { "name": "name" } },
        { "op": "add_output",
          "fields": { "output": {
              "id": "output id", "kind": "step or mesh", "source": "a name" } } },
        { "op": "remove_output", "fields": { "id": "output id" } },
        { "op": "add_annotation",
          "fields": { "annotation": {
              "id": "annotation id", "kind": "free text", "face": "reference to faces" } } },
        { "op": "remove_annotation", "fields": { "id": "annotation id" } },
        { "op": "repair_reference",
          "fields": { "annotation": "annotation id", "face": "see vocabulary.reference" } },
    ])
}

/// The checks a transaction can require, as `schema` lists them.
fn checks() -> Value {
    json!([
        { "kind": "valid_solid", "fields": { "body": "named reference to one body" } },
        { "kind": "min_hole_edge_clearance", "fields": {
            "pattern": "named reference to a hole pattern",
            "boundary": "named reference to a profile",
            "at_least": "number", "unit": "length unit" },
          "note": "measured from each hole's rim to the outline's lines and arcs" },
        { "kind": "fully_constrained", "fields": { "sketch": "id of a sketch feature" },
          "note": "fails while the sketch has degrees of freedom left" },
        { "kind": "volume", "fields": {
            "body": "named reference to one body",
            "unit": "length unit; the volume is in it cubed",
            "at_least": "number", "at_most": "number" },
          "note": "give at_least, at_most or both; the measured volume is in the evidence" },
        { "kind": "extent", "fields": {
            "body": "named reference to one body", "axis": "\"x\", \"y\" or \"z\"",
            "unit": "length unit", "at_least": "number", "at_most": "number" },
          "note": "the body's size along one axis of the document" },
        { "kind": "mass", "fields": {
            "body": "named reference to one body", "density": "number",
            "density_unit": "\"g/cm3\" or \"kg/m3\"", "unit": "\"g\" or \"kg\"",
            "at_least": "number", "at_most": "number" },
          "note": "the kernel's volume times the density" },
        { "kind": "center_of_mass", "fields": {
            "body": "named reference to one body", "axis": "\"x\", \"y\" or \"z\"",
            "unit": "length unit", "at_least": "number", "at_most": "number" },
          "note": "one coordinate of the centre of mass, at uniform density" },
        { "kind": "min_thickness", "fields": {
            "body": "named reference to one body", "at_least": "number",
            "unit": "length unit" },
          "note": "the thinnest wall, measured straight through the material between \
                   surfaces that face opposite ways; where surfaces meet at an angle the \
                   material tapers and is not counted. Sampled: the evidence gives the \
                   spacing, and where the thinnest place is" },
        { "kind": "overhang", "fields": {
            "body": "named reference to one body", "up": "\"x\", \"y\" or \"z\": the axis \
            that points up while the part is made", "flipped": "optional true: the part is made the other way up",
            "beyond_deg": "number, 0 up to 90",
            "bridges_up_to": "optional length: overhang held up on two opposite sides no further \
            apart than this is a bridge and is not counted",
            "area_at_most": "number", "unit": "length unit; the area is in it squared" },
          "note": "the area that faces downward leaning more than beyond_deg from upright \
                   (0 is an upright wall, 90 a flat ceiling), which a printer building in \
                   layers cannot make without support. What rests on the bed is not counted. \
                   The evidence says where the largest such place is" },
        { "kind": "face_distance", "fields": {
            "from": "reference to one flat face: {feature, role, select, expect}",
            "to": "reference to one flat face", "unit": "length unit",
            "at_least": "number", "at_most": "number" },
          "note": "the gap between two flat, parallel faces; needs a backend with face \
                   history. Faces that are not flat or not parallel are refused" },
    ])
}

/// What `assemble` takes.
fn assembly() -> Value {
    json!({
        "fields": {
            "schema_version": SCHEMA_VERSION, "name": "string",
            "unit": "length unit of every move and of the report",
            "parts": [{
                "name": "unique in the assembly", "document": "string",
                "revision": "optional; the head when left out",
                "turns": [{ "about": "\"x\", \"y\" or \"z\"", "degrees": "number" }],
                "move": "[x, y, z], applied after the turns",
            }],
            "checks": "any of the checks below",
        },
        "checks": [
            { "kind": "interference", "fields": {
                "between": "optional: two part names. Every pair when left out",
                "depth_at_most": "number", "depth_at_least": "number",
                "within": "optional box {min: [x, y, z], max: [x, y, z]}: only overlap in it counts",
                "ignoring": "optional boxes: overlap in them is counted apart and does not fail",
                "touching_within": "optional: a point inside by no more than this is touching; \
                the report's own figure when left out",
                "unit": "length unit, of the depths and the boxes" },
              "note": "how deep the surface of one part is inside another. With no bound \
                       the depth must be 0; depth_at_least asks that they do overlap, as a \
                       latch must when pulled. Parts that only touch do not interfere" },
            { "kind": "clearance", "fields": {
                "between": "two part names", "unit": "length unit",
                "at_least": "number", "at_most": "number" },
              "note": "the least distance between two parts' surfaces; at_most 0 says \
                       they touch. Parts that overlap fail" },
        ],
        "note": "each part is rebuilt from its committed revision, turned about the \
                 assembly's axes in the order given and then moved. Nothing is stored",
    })
}

fn schema() -> Value {
    let mut limits = limits::advertised();
    limits["default_timeout_ms"] = json!(TIMEOUT_MS_DEFAULT);
    let supported = engine::supported();
    json!({
        "schema_version": SCHEMA_VERSION,
        "commands": [
            "schema", "backends", "create", "init", "inspect", "dry-run", "commit", "export",
            "release",
            "history", "assemble", "view", "drawing", "picked", "mcp", "serve",
        ],
        "operations": operations(),
        "checks": checks(),
        "assembly": assembly(),
        "units": supported["units"],
        "export_formats": supported["export_formats"],
        "failure_codes": supported["failure_codes"],
        "limits": limits,
        "vocabulary": doc::vocabulary(),
        "transaction": {
            "used_by": "dry-run (a file, or - for stdin); the MCP tool dry_run",
            "fields": {
                "schema_version": SCHEMA_VERSION,
                "document": "document name",
                "base_revision": "the revision inspect reports, such as r1; a stale one is refused",
                "operations": "list of operations, applied in order; may be empty",
                "checks": "optional list of checks; all must pass for the candidate to commit",
            },
            "result": "a report with candidate_digest, measurements and checks_passed",
        },
        "commit": {
            "candidate": "candidate_digest from a dry-run",
            "base": "the base_revision that dry-run used",
            "key": "any string you choose: repeating a commit with the same key returns the \
                    original receipt, so a retry can never commit twice",
        },
        "authoring": "create an empty document, then dry-run and commit transactions whose \
                      operations add parameters, features, names and outputs",
    })
}

/// An empty document: where a design starts.
fn create(session: &Session, args: &mut Args) -> Res<Value> {
    let unit = args.opt("--unit")?.unwrap_or_else(|| "mm".into());
    let name = args.positional("document name")?;
    args.done()?;
    let supported = ringwright_core::units::LENGTH_UNITS;
    if !supported.contains(&unit.as_str()) {
        return Err(Failure::new(
            FailureCode::UnitMismatch,
            format!("{unit:?} is not a length unit"),
        )
        .with(json!({ "unit": unit, "supported": supported })));
    }
    let rec = session.store.init(&Document::empty(&name, &unit), 1)?;
    Ok(json!({ "document": name, "revision": rec.id, "unit": unit, "store": session.store_dir }))
}

fn init(session: &Session, args: &mut Args) -> Res<Value> {
    let number = args.number("--revision", 1)?;
    let name = args.positional("fixture name")?;
    args.done()?;
    let doc = fixtures::by_name(&name).ok_or_else(|| {
        malformed(format!("unknown fixture {name:?}; available: {}", fixtures::NAMES.join(", ")))
    })?;
    let rec = session.store.init(&doc, number)?;
    Ok(json!({
        "document": doc.name, "revision": rec.id,
        "document_digest": rec.document_digest, "store": session.store_dir,
    }))
}

/// Reads a transaction from `input` when the adapter already holds it, and
/// otherwise from a file or stdin. More than the limit is refused.
fn read_transaction(src: &str, input: Option<&str>) -> Res<Transaction> {
    read_request("transaction", src, input)
}

/// Reads one request of the kind `what` names: a transaction or an assembly.
fn read_request<T: serde::de::DeserializeOwned>(
    what: &str,
    src: &str,
    input: Option<&str>,
) -> Res<T> {
    let cap = u64::try_from(TRANSACTION_BYTES_MAX).unwrap_or(u64::MAX).saturating_add(1);
    let mut text = String::new();
    let read = match input {
        Some(held) => {
            text.push_str(held);
            Ok(held.len())
        }
        None if src == "-" => std::io::stdin().take(cap).read_to_string(&mut text),
        None => std::fs::File::open(src).and_then(|f| f.take(cap).read_to_string(&mut text)),
    };
    read.map_err(|e| malformed(format!("cannot read {what} from {src}: {e}")))?;
    limits::check(&format!("{what} bytes"), text.len(), TRANSACTION_BYTES_MAX)?;
    // The error names the field it is about, not only a line and a column.
    let mut source = serde_json::Deserializer::from_str(&text);
    serde_path_to_error::deserialize(&mut source).map_err(|e| {
        let at = e.path().to_string();
        malformed(format!("{what} does not match schema: at {at}: {}", e.inner()))
            .with(json!({ "path": at }))
    })
}

/// Evaluates a transaction as a candidate. The status is 3 when a check fails.
fn dry_run(engine: &Engine, args: &mut Args, input: Option<&str>) -> Res<(Value, i32)> {
    let brief = args.flag("--brief");
    let src = args.positional("transaction file")?;
    args.done()?;
    let report = engine.dry_run(&read_transaction(&src, input)?)?;
    let code = if report.checks_passed { 0 } else { 3 };
    let mut report = to_json(report)?;
    if brief {
        // The face list is most of a report; a count stands in for it.
        let faces = report["measurements"]["faces"].as_array().map(Vec::len);
        report["measurements"]["faces"] = json!({ "count": faces });
    }
    Ok((report, code))
}

/// Writes the scene of a revision or a candidate and shows it: in a window
/// that follows the document, or as a picture when `--image` names a file.
/// The scene is written first, so a window already open reloads it.
fn view(engine: &Engine, args: &mut Args) -> Res<Value> {
    let doc = args.required("--document")?;
    let (revision, candidate) = (args.opt("--revision")?, args.opt("--candidate")?);
    let (image, look) = (args.opt("--image")?, args.opt("--look")?);
    args.done()?;
    const LOOKS: [&str; 4] = ["iso", "front", "top", "right"];
    if let Some(unknown) = look.as_deref().filter(|l| !LOOKS.contains(l)) {
        return Err(malformed(format!("--look {unknown:?} is not one of {}", LOOKS.join(", "))));
    }
    let shown = engine.view(&doc, revision.as_deref(), candidate.as_deref())?;
    let scene = std::path::PathBuf::from(&shown.scene);
    let mut out = to_json(&shown)?;
    if shown.empty && image.is_none() {
        out["window"] = json!("not opened: the document has no body yet");
        return Ok(out);
    }
    let how = match &image {
        Some(file) => viewer::picture(&scene, file, look.as_deref())?,
        None => viewer::window(&scene, look.as_deref())?,
    };
    for (key, value) in how.as_object().into_iter().flatten() {
        out[key] = value.clone();
    }
    Ok(out)
}

/// Writes a drawing sheet of a revision or a candidate.
fn drawing(engine: &Engine, args: &mut Args) -> Res<Value> {
    let document = args.required("--document")?;
    let out = args.required("--out")?;
    let (revision, candidate) = (args.opt("--revision")?, args.opt("--candidate")?);
    let views = args.opt("--views")?.map_or_else(
        || ringwright_core::drawing::DEFAULT_VIEWS.iter().map(|v| v.to_string()).collect(),
        |v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
    );
    let sheet = args.opt("--sheet")?.unwrap_or_else(|| "A3".into());
    let scale =
        args.opt("--scale")?.map(|s| ringwright_core::drawing::parse_scale(&s)).transpose()?;
    let hidden = !args.flag("--no-hidden");
    args.done()?;
    let req = ringwright_core::drawing::DrawingRequest {
        document,
        revision,
        candidate,
        views,
        sheet,
        scale,
        hidden,
        out,
    };
    to_json(engine.drawing(&req)?)
}

/// Puts parts together and checks them. The status is 3 when a check fails.
fn assemble(session: &Session, args: &mut Args, input: Option<&str>) -> Res<(Value, i32)> {
    let (scene, image, look) = (args.opt("--scene")?, args.opt("--image")?, args.opt("--look")?);
    let show = args.flag("--show");
    let src = args.positional("assembly file")?;
    args.done()?;
    let assembly: Assembly = read_request("assembly", &src, input)?;
    let report = session.engine().assemble(&assembly)?;
    let code = if report.checks_passed { 0 } else { 3 };
    let mut out = to_json(&report)?;
    if scene.is_none() && image.is_none() && !show {
        return Ok((out, code));
    }
    // A scene nobody named a place for is kept in the store, beside the documents.
    let path = match scene {
        Some(named) => std::path::PathBuf::from(named),
        None => std::path::Path::new(&session.store_dir).join("assembly.rwv"),
    };
    let bytes = ringwright_core::view::encode(&report.scene).map_err(Failure::internal)?;
    ringwright_core::store::write_atomic(&path, &bytes)?;
    out["scene"] = json!(path.display().to_string());
    let drawn = match &image {
        Some(file) => Some(viewer::picture(&path, file, look.as_deref())?),
        None if show => Some(viewer::window(&path, look.as_deref())?),
        None => None,
    };
    for (key, value) in drawn.iter().filter_map(Value::as_object).flatten() {
        out[key] = value.clone();
    }
    Ok((out, code))
}

/// Imports a foreign STEP file and reports what survives.
fn probe_step(session: &Session, args: &mut Args) -> Res<Value> {
    let export_to = args.opt("--export-to")?;
    let path = args.positional("STEP file")?;
    args.done()?;
    let cap = u64::try_from(limits::STEP_BYTES_MAX).unwrap_or(u64::MAX).saturating_add(1);
    let mut text = String::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(cap).read_to_string(&mut text))
        .map_err(|e| malformed(format!("cannot read {path}: {e}")))?;
    if let Some(to) = export_to {
        let exported = ringwright_core::probe::reexport(&session.worker, &text)?;
        std::fs::write(&to, exported).map_err(|e| malformed(format!("cannot write {to}: {e}")))?;
    }
    ringwright_core::probe::probe_step(&session.worker, &text)
}

/// Runs one command for either adapter. `input` is the transaction when the
/// adapter already holds it. Returns the result and the exit status.
pub(crate) fn execute(
    session: &Session,
    command: &str,
    args: &mut Args,
    input: Option<&str>,
) -> Res<(Value, i32)> {
    let engine = session.engine();
    let result = match command {
        "schema" => {
            args.done()?;
            schema()
        }
        "backends" => {
            args.done()?;
            let infos: Vec<BackendInfo> = ringwright_geom::backends()
                .iter()
                .map(|b| ringwright_geom::info(b))
                .collect::<Res<_>>()?;
            json!({ "backends": infos, "selected": session.worker.process.backend })
        }
        "create" => create(session, args)?,
        "init" => init(session, args)?,
        "inspect" => {
            let doc = args.positional("document")?;
            args.done()?;
            engine.inspect(&doc)?
        }
        "dry-run" => return dry_run(&engine, args, input),
        "assemble" => return assemble(session, args, input),
        "commit" => {
            let (doc, cand) = (args.required("--document")?, args.required("--candidate")?);
            let (base, key) = (args.required("--base")?, args.required("--key")?);
            args.done()?;
            to_json(engine.commit(&doc, &cand, &base, &key)?)?
        }
        "export" => {
            let (doc, rev) = (args.required("--document")?, args.required("--revision")?);
            let format = args.opt("--format")?.unwrap_or_else(|| "step".into());
            args.done()?;
            to_json(engine.export(&doc, &rev, &format, &Map::new())?)?
        }
        "release" => {
            let (doc, rev) = (args.required("--document")?, args.required("--revision")?);
            let approver = args.required("--approver")?;
            args.done()?;
            to_json(engine.release(&doc, &rev, &approver)?)?
        }
        "probe-step" => probe_step(session, args)?,
        "history" => {
            let doc = args.positional("document")?;
            args.done()?;
            engine.history(&doc)?
        }
        "view" => view(&engine, args)?,
        "drawing" => drawing(&engine, args)?,
        "picked" => {
            let doc = args.positional("document")?;
            args.done()?;
            viewer::picked(&session.store.view_path(&doc)?)?
        }
        other => return Err(malformed(format!("unknown command {other:?}"))),
    };
    Ok((result, 0))
}

/// An assertion that fails is a bug in Ringwright. The caller still gets one
/// JSON document, with the location, and a distinct exit status.
fn report_invariant_violations() {
    std::panic::set_hook(Box::new(|info| {
        let location = info.location().map(|l| format!("{}:{}", l.file(), l.line()));
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic".into());
        let failure =
            Failure::new(FailureCode::Internal, format!("internal invariant violated: {message}"))
                .with(json!({ "location": location }));
        println!("{}", json!({ "ok": false, "failure": failure }));
        std::process::exit(EXIT_INVARIANT);
    }));
}

/// Runs `serve`, or hands a command to a server. `None` when this process is to do the work.
#[cfg(unix)]
fn served(
    settings: &Settings,
    server: Option<&str>,
    command: &str,
    args: &mut Args,
) -> Option<Res<(Value, i32)>> {
    match (command, server) {
        ("serve", _) => Some(server::serve(settings, args)),
        ("mcp", _) | (_, None) => None,
        (_, Some(socket)) => Some(server::forward(socket, settings, command, args)),
    }
}

#[cfg(not(unix))]
fn served(
    _: &Settings,
    server: Option<&str>,
    command: &str,
    _: &mut Args,
) -> Option<Res<(Value, i32)>> {
    (command == "serve" || server.is_some()).then(|| {
        Err(Failure::new(FailureCode::UnsupportedOperation, "serving needs a Unix socket"))
    })
}

/// Everything after the worker's own entry: settle the settings, then serve,
/// hand over, or do the work here.
fn run(argv: Vec<String>) -> Res<(Value, i32)> {
    let mut args = Args { rest: argv };
    let settings = Settings::from(&mut args)?;
    let server = args.opt("--server")?.or_else(|| std::env::var("RINGWRIGHT_SERVER").ok());
    let command = args.positional("command")?;
    if let Some(outcome) = served(&settings, server.as_deref(), &command, &mut args) {
        return outcome;
    }
    // Here an assertion that fails is this process's last word; a server answers for its jobs itself.
    report_invariant_violations();
    let session = Session::alone(settings);
    if command == "mcp" {
        args.done()?;
        std::process::exit(mcp::serve(&session));
    }
    execute(&session, &command, &mut args, None)
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some("__worker") {
        let backend = argv.get(1).map(String::as_str).unwrap_or("");
        std::process::exit(worker::worker_main(backend));
    }
    if argv.is_empty() || argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return;
    }
    let (out, code) = match run(argv) {
        Ok((v, code)) => (json!({ "ok": true, "result": v }), code),
        Err(f) => (json!({ "ok": false, "failure": f }), 1),
    };
    // A `Value` always prints; `{:#}` is its pretty form. A reader that has gone away is
    // not a reason to die: a server's last word is often said to no one.
    use std::io::Write;
    if writeln!(std::io::stdout(), "{out:#}").is_err() {
        std::process::exit(code.max(1));
    }
    std::process::exit(code);
}
