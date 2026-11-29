//! Starts `ringwright-view` on a document's scene file: as a window that
//! stays open and follows the file, or to draw one picture and exit.

use ringwright_core::schema::{Failure, FailureCode, Res};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const PROGRAM: &str = "ringwright-view";
/// Longest a picture may take before the viewer is stopped.
const PICTURE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a new window is watched for an early exit, which means it failed.
const WINDOW_SETTLE: Duration = Duration::from_millis(400);
const POLL: Duration = Duration::from_millis(10);
/// Largest record of a pick that is read.
const PICK_BYTES_MAX: u64 = 16 * 1024;
/// Most of the viewer's own words quoted in a failure.
const LOG_BYTES_MAX: usize = 2000;

thread_local! {
    /// The viewer the caller of the job on this thread named, when a server runs it:
    /// the caller's `$RINGWRIGHT_VIEWER`, not the server's.
    static NAMED: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Names the viewer for jobs run on this thread from here on.
pub fn name_for_this_job(viewer: Option<String>) {
    NAMED.with(|named| *named.borrow_mut() = viewer.map(PathBuf::from));
}

/// The viewer: the one named for this job, else `$RINGWRIGHT_VIEWER`, else the
/// one installed beside this program, else whichever is on the path.
fn program() -> PathBuf {
    if let Some(named) = NAMED.with(|named| named.borrow().clone()) {
        return named;
    }
    if let Some(named) = std::env::var_os("RINGWRIGHT_VIEWER") {
        return PathBuf::from(named);
    }
    let beside = std::env::current_exe().ok().and_then(|exe| {
        Some(exe.parent()?.join(PROGRAM).with_extension(std::env::consts::EXE_EXTENSION))
    });
    beside.filter(|p| p.exists()).unwrap_or_else(|| PathBuf::from(PROGRAM))
}

fn unavailable(message: String, log: &Path) -> Failure {
    let said = std::fs::read(log).unwrap_or_default();
    let tail = said.len().saturating_sub(LOG_BYTES_MAX);
    Failure::new(FailureCode::UnsupportedOperation, message).with(json!({
        "viewer": program().display().to_string(),
        "viewer_said": String::from_utf8_lossy(&said[tail..]).trim(),
        "hint": "build it with `cargo build --release -p ringwright-view`, \
                 or set RINGWRIGHT_VIEWER to where it is",
    }))
}

/// Starts the viewer with its words going to `log` and nothing else shared:
/// under MCP this program's standard output is the protocol.
fn start(scene: &Path, look: Option<&str>, extra: &[&str], log: &Path) -> Res<Child> {
    let sink = std::fs::File::create(log).map_err(Failure::internal)?;
    let mut command = Command::new(program());
    command.arg(scene).args(extra);
    if let Some(look) = look {
        command.args(["--look", look]);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(sink)
        .spawn()
        .map_err(|e| unavailable(format!("the viewer could not be started: {e}"), log))
}

/// Waits for the viewer to exit, for at most `limit`.
fn wait(child: &mut Child, limit: Duration) -> Res<Option<ExitStatus>> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(Failure::internal)? {
            return Ok(Some(status));
        }
        if started.elapsed() >= limit {
            return Ok(None);
        }
        std::thread::sleep(POLL);
    }
}

/// Draws the scene to a PNG file.
pub fn picture(scene: &Path, image: &str, look: Option<&str>) -> Res<Value> {
    let log = scene.with_extension("picture.log");
    let mut child = start(scene, look, &["--image", image], &log)?;
    match wait(&mut child, PICTURE_TIMEOUT)? {
        Some(status) if status.success() => Ok(json!({ "image": image })),
        Some(_) => Err(unavailable("the viewer could not draw the picture".into(), &log)),
        None => {
            // It is stopped either way; a failed kill means it already exited.
            drop(child.kill());
            drop(child.wait());
            let ms = PICTURE_TIMEOUT.as_millis();
            Err(Failure::new(FailureCode::Timeout, format!("no picture after {ms} ms")))
        }
    }
}

/// Whether the process recorded in `pid_file` is a viewer still showing
/// `scene`. Where there is no `/proc` to ask, the answer is no, and a second
/// window opens.
fn watching(pid_file: &Path, scene: &Path) -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(pid_file).ok()?.trim().parse().ok()?;
    let command = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let command = String::from_utf8_lossy(&command);
    let ours = command.contains(PROGRAM) && command.contains(&*scene.to_string_lossy());
    ours.then_some(pid)
}

/// Opens a window on the scene, unless one is already following it.
pub fn window(scene: &Path, look: Option<&str>) -> Res<Value> {
    let pid_file = scene.with_extension("pid");
    if let Some(pid) = watching(&pid_file, scene) {
        return Ok(json!({ "window": "already open; it has reloaded the scene", "pid": pid }));
    }
    let log = scene.with_extension("window.log");
    let mut child = start(scene, look, &[], &log)?;
    if wait(&mut child, WINDOW_SETTLE)?.is_some() {
        return Err(unavailable("the viewer closed as soon as it opened".into(), &log));
    }
    let pid = child.id();
    std::fs::write(&pid_file, pid.to_string()).map_err(Failure::internal)?;
    // A server that outlives the window collects it when it closes.
    std::thread::spawn(move || drop(child.wait()));
    Ok(json!({ "window": "opened", "pid": pid }))
}

/// The face last clicked in the viewer open on `scene`, as the viewer
/// recorded it beside the scene file. The record goes when the click is on
/// nothing, and when the scene changes, since a new body has new faces.
pub fn picked(scene: &Path) -> Res<Value> {
    let record = scene.with_extension("pick.json");
    let mut text = String::new();
    match std::fs::File::open(&record) {
        Ok(file) => {
            file.take(PICK_BYTES_MAX).read_to_string(&mut text).map_err(Failure::internal)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(json!({
                "picked": null,
                "hint": "open the document with `view` and click a face in the window",
            }));
        }
        Err(e) => return Err(Failure::internal(e)),
    }
    let pick: Value = serde_json::from_str(&text)
        .map_err(|e| Failure::internal(format!("{} does not parse: {e}", record.display())))?;
    let face = &pick["face"];
    if face.is_null() {
        let why = "this face has no name a feature can refer to it by";
        return Ok(json!({ "picked": pick, "usage": why }));
    }
    // The same face in the other form a document refers to faces by.
    let select = match (&face["nearest"], &face["index"]) {
        (Value::Null, Value::Null) => json!("all"),
        (Value::Null, index) => json!({ "index": index }),
        (point, _) => json!({ "nearest": point }),
    };
    let reference = json!({
        "feature": face["feature"], "role": face["role"], "select": select, "expect": 1,
    });
    let usage = "give `picked.face` where a feature takes faces by name (a fillet's or \
                 chamfer's `edges`, a shell's `open`), and `reference` where one takes a \
                 reference (a sketch's `on`, an annotation's `face`)";
    Ok(json!({ "picked": pick, "reference": reference, "usage": usage }))
}
