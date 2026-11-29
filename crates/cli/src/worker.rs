//! The process boundary around a geometry kernel.
//!
//! A kernel runs in a child process (`ringwright __worker <backend>`) with a
//! wall-clock budget, so a native crash or a hang costs one job and never the
//! document engine. Nothing the child sends back is trusted: its reply is
//! size-bounded here and validated by the engine.

use ringwright_core::geom_api::{
    BackendInfo, GeomRequest, GeomResponse, GeometryWorker, WorkerResources,
};
use ringwright_core::limits::{self, WORKER_REPLY_BYTES_MAX};
use ringwright_core::schema::{Failure, FailureCode, Res};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Native kernels print to stdout; the reply is whatever follows the last marker.
const REPLY_MARKER: &[u8] = b"\n@@ringwright-worker-reply@@\n";
/// How often the parent looks at a running worker.
const POLL_INTERVAL: Duration = Duration::from_millis(2);
/// Lines of the worker's stderr kept in a crash report.
const STDERR_TAIL_LINES: usize = 5;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WorkerReply {
    Ok(Box<GeomResponse>),
    Err(Failure),
}

/// Runs the geometry backend in a child process with a wall-clock budget.
pub struct ProcessWorker {
    pub backend: String,
    pub timeout: Duration,
}

/// The three threads that move bytes to and from a worker.
struct Pipes {
    request: JoinHandle<std::io::Result<()>>,
    stdout: JoinHandle<std::io::Result<Vec<u8>>>,
    stderr: JoinHandle<String>,
}

fn pipes(child: &mut Child, request: Vec<u8>) -> Res<Pipes> {
    let unpiped = |what: &str| Failure::internal(format!("worker {what} was not piped"));
    let mut stdin = child.stdin.take().ok_or_else(|| unpiped("stdin"))?;
    let stdout = child.stdout.take().ok_or_else(|| unpiped("stdout"))?;
    let mut stderr = child.stderr.take().ok_or_else(|| unpiped("stderr"))?;
    let cap = u64::try_from(WORKER_REPLY_BYTES_MAX).unwrap_or(u64::MAX).saturating_add(1);
    Ok(Pipes {
        // Dropping stdin at the end of the closure is the worker's end of input.
        request: std::thread::spawn(move || stdin.write_all(&request)),
        stdout: std::thread::spawn(move || {
            let mut bytes = Vec::new();
            stdout.take(cap).read_to_end(&mut bytes).map(|_| bytes)
        }),
        stderr: std::thread::spawn(move || {
            let mut text = String::new();
            // Diagnostics only: unreadable stderr is reported as empty.
            match stderr.read_to_string(&mut text) {
                Ok(_) => text,
                Err(e) => format!("(stderr unreadable: {e})"),
            }
        }),
    })
}

impl ProcessWorker {
    /// Waits for the worker, killing it when the budget runs out. The loop
    /// runs at most `timeout / POLL_INTERVAL` + 1 times.
    fn wait(&self, child: &mut Child) -> Res<ExitStatus> {
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait().map_err(Failure::internal)? {
                return Ok(status);
            }
            if start.elapsed() > self.timeout {
                break;
            }
            std::thread::sleep(POLL_INTERVAL);
        }
        // A worker that cannot be killed or reaped is still reported as a
        // timeout; the failed step is named in the details.
        let cleanup: Vec<String> = [child.kill().err(), child.wait().err()]
            .into_iter()
            .flatten()
            .map(|e| e.to_string())
            .collect();
        let timeout_ms = u64::try_from(self.timeout.as_millis()).unwrap_or(u64::MAX);
        Err(Failure::new(
            FailureCode::Timeout,
            format!("geometry worker exceeded its {timeout_ms} ms budget and was killed"),
        )
        .with(
            json!({ "backend": self.backend, "timeout_ms": timeout_ms, "cleanup_errors": cleanup }),
        ))
    }

    fn crashed(&self, status: ExitStatus, stderr: &str, request_error: Option<String>) -> Failure {
        let lines: Vec<&str> = stderr.lines().collect();
        let tail =
            lines.get(lines.len().saturating_sub(STDERR_TAIL_LINES)..).unwrap_or(&[]).join("\n");
        Failure::new(FailureCode::WorkerCrashed, format!("geometry worker died: {status}")).with(
            json!({
                "backend": self.backend, "status": status.to_string(), "stderr": tail,
                "request_error": request_error,
            }),
        )
    }
}

/// The reply after the last marker in a worker's stdout.
fn decode(stdout: &[u8]) -> Res<GeomResponse> {
    limits::check("worker reply bytes", stdout.len(), WORKER_REPLY_BYTES_MAX)?;
    let unreadable = |why: String| {
        Failure::new(
            FailureCode::WorkerCrashed,
            format!("geometry worker returned an unreadable reply: {why}"),
        )
    };
    let at = stdout
        .windows(REPLY_MARKER.len())
        .rposition(|w| w == REPLY_MARKER)
        .ok_or_else(|| unreadable("no reply marker".into()))?;
    let reply = stdout.get(at + REPLY_MARKER.len()..).unwrap_or(&[]);
    match serde_json::from_slice::<WorkerReply>(reply) {
        Ok(WorkerReply::Ok(r)) => Ok(*r),
        Ok(WorkerReply::Err(f)) => Err(f),
        Err(e) => Err(unreadable(e.to_string())),
    }
}

impl GeometryWorker for ProcessWorker {
    fn info(&self) -> Res<BackendInfo> {
        ringwright_geom::info(&self.backend)
    }

    fn run(&self, request: &GeomRequest) -> Res<GeomResponse> {
        self.info()?;
        let body = serde_json::to_vec(request).map_err(Failure::internal)?;
        let exe = std::env::current_exe().map_err(Failure::internal)?;
        let mut child = Command::new(exe)
            .args(["__worker", &self.backend])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(Failure::internal)?;
        let pipes = pipes(&mut child, body)?;
        let status = self.wait(&mut child)?;

        let lost =
            |what: &str| Failure::internal(format!("the thread handling worker {what} panicked"));
        let request_error =
            pipes.request.join().map_err(|_| lost("stdin"))?.err().map(|e| e.to_string());
        let stderr = pipes.stderr.join().map_err(|_| lost("stderr"))?;
        let stdout = pipes.stdout.join().map_err(|_| lost("stdout"))?;
        if !status.success() {
            return Err(self.crashed(status, &stderr, request_error));
        }
        decode(&stdout.map_err(Failure::internal)?)
    }
}

/// Peak memory and thread count of this process, from `/proc/self/status`.
/// `None` where the platform has no such file.
fn own_resources() -> Option<WorkerResources> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let field = |name: &str| -> Option<u64> {
        let line = status.lines().find(|l| l.starts_with(name))?;
        line.split_whitespace().nth(1)?.parse().ok()
    };
    Some(WorkerResources {
        peak_rss_kib: field("VmHWM:")?,
        threads: u32::try_from(field("Threads:")?).ok()?,
    })
}

/// The body of `ringwright __worker <backend>`: one request on stdin, one
/// framed reply on stdout. Returns the exit status.
pub fn worker_main(backend: &str) -> i32 {
    let mut input = String::new();
    let request =
        std::io::stdin().read_to_string(&mut input).map_err(Failure::internal).and_then(|_| {
            serde_json::from_str::<GeomRequest>(&input)
                .map_err(|e| Failure::new(FailureCode::MalformedRequest, e.to_string()))
        });
    let reply = match request.and_then(|req| ringwright_geom::run(backend, &req)) {
        Ok(mut r) => {
            r.resources = own_resources();
            WorkerReply::Ok(Box::new(r))
        }
        Err(f) => WorkerReply::Err(f),
    };
    let mut stdout = std::io::stdout();
    let sent = serde_json::to_vec(&reply)
        .map_err(std::io::Error::other)
        .and_then(|out| stdout.write_all(REPLY_MARKER).and_then(|()| stdout.write_all(&out)))
        .and_then(|()| stdout.flush());
    // A reply that did not reach the parent is a crash, not a success.
    match sent {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("ringwright worker could not send its reply: {e}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_takes_the_reply_after_the_last_marker() {
        let failure = WorkerReply::Err(Failure::new(FailureCode::InvalidGeometry, "x"));
        let mut out = b"kernel chatter".to_vec();
        out.extend_from_slice(REPLY_MARKER);
        out.extend_from_slice(b"not the reply");
        out.extend_from_slice(REPLY_MARKER);
        out.extend_from_slice(&serde_json::to_vec(&failure).unwrap());
        assert_eq!(decode(&out).unwrap_err().code, FailureCode::InvalidGeometry);
    }

    #[test]
    fn output_without_a_reply_is_a_crash() {
        for bad in [&b""[..], b"chatter only", b"\n@@ringwright-worker-reply@@\n{not json"] {
            assert_eq!(decode(bad).unwrap_err().code, FailureCode::WorkerCrashed);
        }
    }
}
