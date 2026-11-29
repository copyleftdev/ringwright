//! One process that runs many jobs: `ringwright serve`, and the client side
//! that hands a command to it.
//!
//! A command run with `RINGWRIGHT_SERVER` set (or `--server PATH`) does no
//! work itself. It sends what it was asked to the serving process over a
//! Unix socket and prints the reply, so a caller changes nothing but its
//! environment. The server runs each job on its own thread, against the
//! store that job names, and all jobs share one pool: no more geometry
//! workers run than it allows, and what one job built the next is given.
//!
//! One connection carries one request and one reply, each a JSON document.

use crate::pool::{JobWorker, Pool, PoolStats};
use crate::worker::ProcessWorker;
use crate::{execute, Args, Session, Settings};
use ringwright_core::limits::TRANSACTION_BYTES_MAX;
use ringwright_core::schema::{Failure, FailureCode, Res};
use ringwright_core::store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Most jobs in hand at once, running or waiting for a worker.
pub const CONNECTIONS_MAX: usize = 1024;
/// Largest reply a client reads.
const REPLY_BYTES_MAX: u64 = 1 << 30;
/// Memory the cache of builds may hold unless told otherwise.
const CACHE_MB_DEFAULT: u64 = 1024;
/// How long a stopping server waits for the jobs in hand.
const DRAIN: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_millis(20);
/// Options whose value is a file the server must find where the client meant.
const PATH_OPTIONS: [&str; 4] = ["--image", "--scene", "--export-to", "--out"];
/// Options that take a value, so their value is not mistaken for a command's file.
const VALUE_OPTIONS: [&str; 12] = [
    "--look",
    "--views",
    "--sheet",
    "--scale",
    "--document",
    "--revision",
    "--candidate",
    "--base",
    "--key",
    "--format",
    "--approver",
    "--unit",
];

/// One job, as a client sends it.
#[derive(Debug, Serialize, Deserialize)]
struct Job {
    store: String,
    backend: String,
    timeout_ms: u64,
    command: String,
    args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input: Option<String>,
    /// The caller's `$RINGWRIGHT_VIEWER`, which says where its pictures are drawn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    viewer: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Request {
    Job(Job),
    /// `stats` or `stop`.
    Control(String),
}

/// What the serving process keeps for its whole life.
struct Serving {
    pool: Arc<Pool>,
    in_hand: AtomicUsize,
    done: AtomicU64,
    stopping: AtomicBool,
    socket: PathBuf,
}

fn unreachable_server(socket: &Path, why: &dyn std::fmt::Display) -> Failure {
    Failure::new(
        FailureCode::UnsupportedOperation,
        format!("no ringwright server answers at {}: {why}", socket.display()),
    )
    .with(json!({
        "socket": socket.display().to_string(),
        "hint": "start one with `ringwright serve`, or unset RINGWRIGHT_SERVER to run here",
    }))
}

/// Sends one request and reads its reply.
fn ask(socket: &Path, request: &Request) -> Res<Value> {
    let mut stream = UnixStream::connect(socket).map_err(|e| unreachable_server(socket, &e))?;
    let body = serde_json::to_vec(request).map_err(Failure::internal)?;
    stream.write_all(&body).map_err(|e| unreachable_server(socket, &e))?;
    stream.shutdown(std::net::Shutdown::Write).map_err(Failure::internal)?;
    let mut reply = Vec::new();
    stream.take(REPLY_BYTES_MAX).read_to_end(&mut reply).map_err(Failure::internal)?;
    serde_json::from_slice(&reply)
        .map_err(|e| Failure::internal(format!("the server's reply could not be read: {e}")))
}

fn absolute(path: &str) -> Res<String> {
    let made = std::path::absolute(path).map_err(Failure::internal)?;
    Ok(made.display().to_string())
}

/// The first argument that is a file a command reads, not an option or an option's value.
fn file_argument(args: &[String]) -> Option<usize> {
    let mut skip = false;
    for (i, a) in args.iter().enumerate() {
        if skip {
            skip = false;
        } else if VALUE_OPTIONS.contains(&a.as_str()) || PATH_OPTIONS.contains(&a.as_str()) {
            skip = true;
        } else if !a.starts_with("--") {
            return Some(i);
        }
    }
    None
}

/// Makes a command's arguments mean the same in the server's working
/// directory as in the client's: files it writes are named in full, and a
/// transaction or assembly it reads is read here and sent along.
fn portable(command: &str, args: &mut [String]) -> Res<Option<String>> {
    for i in 0..args.len() {
        if PATH_OPTIONS.contains(&args[i].as_str()) && i + 1 < args.len() {
            args[i + 1] = absolute(&args[i + 1])?;
        }
    }
    let Some(at) = file_argument(args) else { return Ok(None) };
    match command {
        "dry-run" | "assemble" => {
            let cap = u64::try_from(TRANSACTION_BYTES_MAX).unwrap_or(u64::MAX).saturating_add(1);
            let mut text = String::new();
            let read = match args[at].as_str() {
                "-" => std::io::stdin().take(cap).read_to_string(&mut text),
                file => {
                    std::fs::File::open(file).and_then(|f| f.take(cap).read_to_string(&mut text))
                }
            };
            read.map_err(|e| {
                Failure::new(
                    FailureCode::MalformedRequest,
                    format!("cannot read {command} input from {}: {e}", args[at]),
                )
            })?;
            args[at] = "-".into();
            Ok(Some(text))
        }
        "probe-step" => {
            args[at] = absolute(&args[at])?;
            Ok(None)
        }
        _ => Ok(None),
    }
}

/// Hands a command to the server and returns what it said, with the exit status.
pub fn forward(
    socket: &str,
    settings: &Settings,
    command: &str,
    args: &mut Args,
) -> Res<(Value, i32)> {
    let input = portable(command, &mut args.rest)?;
    let job = Job {
        store: absolute(&settings.store_dir)?,
        backend: settings.backend.clone(),
        timeout_ms: settings.timeout_ms,
        command: command.to_string(),
        args: std::mem::take(&mut args.rest),
        input,
        viewer: std::env::var("RINGWRIGHT_VIEWER").ok(),
    };
    let reply = ask(Path::new(socket), &Request::Job(job))?;
    let code = reply["code"].as_i64().and_then(|c| i32::try_from(c).ok()).unwrap_or(1);
    if reply["ok"] == true {
        return Ok((reply["result"].clone(), code));
    }
    Err(serde_json::from_value(reply["failure"].clone())
        .unwrap_or_else(|_| Failure::internal("the server's failure could not be read")))
}

/// Runs one job as the command it names, against the store it names.
fn run(serving: &Serving, job: Job) -> Value {
    if matches!(job.command.as_str(), "serve" | "mcp" | "__worker") {
        let refused = Failure::new(
            FailureCode::UnsupportedOperation,
            format!("{} is not a job a server runs", job.command),
        );
        return json!({ "ok": false, "failure": refused, "code": 1 });
    }
    let session = Session {
        store: Store::new(&job.store),
        store_dir: job.store,
        worker: JobWorker {
            process: ProcessWorker {
                backend: job.backend,
                timeout: Duration::from_millis(job.timeout_ms),
            },
            pool: Some(Arc::clone(&serving.pool)),
        },
    };
    let mut args = Args { rest: job.args };
    crate::viewer::name_for_this_job(job.viewer);
    // A job that trips an assertion costs that job, with the location, and never the server.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        execute(&session, &job.command, &mut args, job.input.as_deref())
    }));
    match outcome {
        Ok(Ok((result, code))) => json!({ "ok": true, "result": result, "code": code }),
        Ok(Err(failure)) => json!({ "ok": false, "failure": failure, "code": 1 }),
        Err(_) => json!({
            "ok": false, "code": crate::EXIT_INVARIANT,
            "failure": Failure::new(FailureCode::Internal, "internal invariant violated in a job"),
        }),
    }
}

#[derive(Serialize)]
struct Stats {
    socket: String,
    jobs_in_hand: usize,
    jobs_done: u64,
    #[serde(flatten)]
    pool: PoolStats,
}

fn stats(serving: &Serving) -> Stats {
    Stats {
        socket: serving.socket.display().to_string(),
        jobs_in_hand: serving.in_hand.load(Ordering::SeqCst),
        jobs_done: serving.done.load(Ordering::SeqCst),
        pool: serving.pool.stats(),
    }
}

/// Reads one request from a connection, answers it, and closes.
fn answer(serving: &Serving, mut stream: UnixStream) {
    let cap = u64::try_from(TRANSACTION_BYTES_MAX).unwrap_or(u64::MAX).saturating_mul(2);
    let mut body = Vec::new();
    let reply = match (&mut stream).take(cap).read_to_end(&mut body) {
        Err(e) => json!({ "ok": false, "code": 1, "failure": Failure::internal(e) }),
        Ok(_) => match serde_json::from_slice::<Request>(&body) {
            Err(e) => json!({ "ok": false, "code": 1, "failure": Failure::new(
                FailureCode::MalformedRequest, format!("not a request a server knows: {e}")) }),
            Ok(Request::Control(what)) if what == "stats" => {
                json!({ "ok": true, "code": 0, "result": stats(serving) })
            }
            Ok(Request::Control(what)) if what == "stop" => {
                serving.stopping.store(true, Ordering::SeqCst);
                json!({ "ok": true, "code": 0, "result": { "stopping": true } })
            }
            Ok(Request::Control(what)) => json!({ "ok": false, "code": 1, "failure": Failure::new(
                FailureCode::MalformedRequest, format!("unknown control {what:?}")) }),
            Ok(Request::Job(job)) => run(serving, job),
        },
    };
    // A client that has gone away is its own loss; there is no one to tell.
    if let Err(e) = stream.write_all(reply.to_string().as_bytes()) {
        eprintln!("ringwright serve: a reply was not delivered: {e}");
    }
    serving.done.fetch_add(1, Ordering::SeqCst);
}

/// Binds the socket, clearing one left behind by a server that is gone.
fn bind(socket: &Path) -> Res<UnixListener> {
    if socket.exists() {
        if UnixStream::connect(socket).is_ok() {
            return Err(Failure::new(
                FailureCode::AlreadyExists,
                format!("a ringwright server is already answering at {}", socket.display()),
            ));
        }
        std::fs::remove_file(socket).map_err(Failure::internal)?;
    }
    if let Some(dir) = socket.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(Failure::internal)?;
    }
    UnixListener::bind(socket).map_err(|e| {
        Failure::new(
            FailureCode::InvalidValue,
            format!("cannot serve at {}: {e}", socket.display()),
        )
    })
}

/// Accepts connections until told to stop, a thread to each.
fn accept(serving: &Arc<Serving>, listener: &UnixListener) {
    for stream in listener.incoming() {
        if serving.stopping.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else { continue };
        if serving.in_hand.fetch_add(1, Ordering::SeqCst) >= CONNECTIONS_MAX {
            serving.in_hand.fetch_sub(1, Ordering::SeqCst);
            let full =
                Failure::new(FailureCode::LimitExceeded, "the server has too many jobs in hand");
            let mut stream = stream;
            // Refused either way; a client that is gone is not told.
            if let Err(e) = stream.write_all(
                json!({ "ok": false, "code": 1, "failure": full }).to_string().as_bytes(),
            ) {
                eprintln!("ringwright serve: a refusal was not delivered: {e}");
            }
            continue;
        }
        let serving = Arc::clone(serving);
        std::thread::spawn(move || {
            answer(&serving, stream);
            serving.in_hand.fetch_sub(1, Ordering::SeqCst);
            if serving.stopping.load(Ordering::SeqCst) {
                // Wake the acceptor, which is waiting for a connection that may never come.
                drop(UnixStream::connect(&serving.socket));
            }
        });
    }
}

/// Where a server listens: `--socket`, else `$RINGWRIGHT_SERVER`, else beside the store.
fn socket_of(args: &mut Args, settings: &Settings) -> Res<PathBuf> {
    let named = args.opt("--socket")?.or_else(|| std::env::var("RINGWRIGHT_SERVER").ok());
    Ok(PathBuf::from(named.unwrap_or_else(|| format!("{}/serve.sock", settings.store_dir))))
}

/// `ringwright serve`: serves until stopped. With `--stats` or `--stop` it
/// asks a running server instead. Returns the result to print and the status.
pub fn serve(settings: &Settings, args: &mut Args) -> Res<(Value, i32)> {
    let (ask_stats, ask_stop) = (args.flag("--stats"), args.flag("--stop"));
    let socket = socket_of(args, settings)?;
    if ask_stats || ask_stop {
        args.done()?;
        let what = if ask_stop { "stop" } else { "stats" };
        return Ok((ask(&socket, &Request::Control(what.into()))?["result"].clone(), 0));
    }
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let jobs = usize::try_from(args.number("--jobs", u64::try_from(cores).unwrap_or(1))?)
        .map_err(Failure::internal)?;
    let cache_mb = args.number("--cache-mb", CACHE_MB_DEFAULT)?;
    args.done()?;
    let cache = usize::try_from(cache_mb.saturating_mul(1 << 20)).unwrap_or(usize::MAX);
    let listener = bind(&socket)?;
    let serving = Arc::new(Serving {
        pool: Arc::new(Pool::new(jobs, cache)),
        in_hand: AtomicUsize::new(0),
        done: AtomicU64::new(0),
        stopping: AtomicBool::new(false),
        socket: socket.clone(),
    });
    // One line, so a caller that started the server knows when to begin.
    println!("{}", json!({ "ok": true, "result": { "serving": stats(&serving) } }));
    accept(&serving, &listener);
    let started = std::time::Instant::now();
    while serving.in_hand.load(Ordering::SeqCst) > 0 && started.elapsed() < DRAIN {
        std::thread::sleep(POLL);
    }
    if let Err(e) = std::fs::remove_file(&socket) {
        eprintln!("ringwright serve: the socket was not removed: {e}");
    }
    Ok((json!({ "stopped": stats(&serving) }), 0))
}
