//! What many jobs share when one process serves them: a bound on how many
//! geometry workers run at once, and a cache of what they built.
//!
//! A build is named by the digest of its request: the plan, the tolerances
//! and the backend. The same request gives the same reply, so a part checked
//! fifty ways is built once, and fifty jobs that ask for it at the same
//! moment wait for the one build that is already under way. Failures are not
//! kept: a job that failed for want of time may succeed when asked again.

use crate::worker::ProcessWorker;
use ringwright_core::digest;
use ringwright_core::geom_api::{BackendInfo, GeomRequest, GeomResponse, GeometryWorker};
use ringwright_core::schema::{Failure, Res};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

/// Most replies the cache keeps, whatever their size.
pub const CACHE_ENTRIES_MAX: usize = 4096;

/// Counts a caller can ask for.
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct PoolStats {
    /// Workers running now, and the most that may.
    pub running: usize,
    pub jobs: usize,
    /// Builds waiting for a worker.
    pub waiting: usize,
    /// Builds a worker was started for.
    pub built: u64,
    /// Requests answered from the cache.
    pub cache_hits: u64,
    /// Requests that waited for a build another job had already started.
    pub joined: u64,
    pub cache_entries: usize,
    pub cache_bytes: usize,
    pub cache_bytes_max: usize,
}

enum Entry {
    /// A worker is building it; others wait.
    Building,
    Ready {
        reply: Arc<GeomResponse>,
        bytes: usize,
        used: u64,
    },
}

#[derive(Default)]
struct State {
    stats: PoolStats,
    entries: HashMap<String, Entry>,
    /// Counts uses, so the reply used longest ago is the first to go.
    clock: u64,
}

/// The shared bound and cache. One per serving process.
pub struct Pool {
    state: Mutex<State>,
    /// Signalled when a worker finishes or a build is done or given up.
    changed: Condvar,
}

/// About how many bytes a reply holds: its mesh, its edges and its exchange file.
fn weight(reply: &GeomResponse) -> usize {
    let edges: usize = reply.edges.iter().map(|e| e.points.len() * 24).sum();
    let step = reply.step.as_ref().map_or(0, String::len);
    let faces = reply.face_provenance.as_ref().map_or(0, |f| f.len() * 256);
    reply.mesh.positions.len() * 24 + reply.mesh.triangles.len() * 12 + edges + step + faces + 1024
}

impl Pool {
    pub fn new(jobs: usize, cache_bytes_max: usize) -> Pool {
        let stats = PoolStats { jobs: jobs.max(1), cache_bytes_max, ..PoolStats::default() };
        Pool { state: Mutex::new(State { stats, ..State::default() }), changed: Condvar::new() }
    }

    /// The state, even if a job panicked while holding it: the counts stay usable.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn wait<'a>(&self, held: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed.wait(held).unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn stats(&self) -> PoolStats {
        self.lock().stats
    }

    /// The reply for `key` if it is kept. If another job is building it, waits
    /// for that. Otherwise marks it as being built by the caller, who must
    /// then call `built` or `gave_up`.
    fn claim(&self, key: &str) -> Option<Arc<GeomResponse>> {
        let mut s = self.lock();
        let mut joined = false;
        loop {
            s.clock += 1;
            let now = s.clock;
            match s.entries.get_mut(key) {
                Some(Entry::Ready { reply, used, .. }) => {
                    *used = now;
                    let reply = Arc::clone(reply);
                    if joined {
                        s.stats.joined += 1;
                    } else {
                        s.stats.cache_hits += 1;
                    }
                    return Some(reply);
                }
                Some(Entry::Building) => {
                    joined = true;
                    s = self.wait(s);
                }
                None => {
                    s.entries.insert(key.to_string(), Entry::Building);
                    return None;
                }
            }
        }
    }

    /// Keeps a finished build, dropping the replies used longest ago to make room.
    fn built(&self, key: &str, reply: &Arc<GeomResponse>) {
        let bytes = weight(reply);
        let mut s = self.lock();
        s.clock += 1;
        let used = s.clock;
        if bytes > s.stats.cache_bytes_max {
            s.entries.remove(key); // too big to keep at all
        } else {
            s.entries
                .insert(key.to_string(), Entry::Ready { reply: Arc::clone(reply), bytes, used });
            s.stats.cache_bytes += bytes;
            s.stats.cache_entries += 1;
        }
        // Each pass drops one reply, so this ends within the number kept.
        for _ in 0..=CACHE_ENTRIES_MAX {
            let over = s.stats.cache_bytes > s.stats.cache_bytes_max
                || s.stats.cache_entries > CACHE_ENTRIES_MAX;
            let oldest = s
                .entries
                .iter()
                .filter_map(|(k, e)| match e {
                    Entry::Ready { used, bytes, .. } => Some((*used, k.clone(), *bytes)),
                    Entry::Building => None,
                })
                .min();
            let Some((_, gone, freed)) = oldest.filter(|_| over) else { break };
            s.entries.remove(&gone);
            s.stats.cache_bytes -= freed;
            s.stats.cache_entries -= 1;
        }
        drop(s);
        self.changed.notify_all();
    }

    fn gave_up(&self, key: &str) {
        self.lock().entries.remove(key);
        self.changed.notify_all();
    }

    /// Runs `work` when a worker is free.
    fn with_worker<T>(&self, work: impl FnOnce() -> T) -> T {
        let mut s = self.lock();
        s.stats.waiting += 1;
        while s.stats.running >= s.stats.jobs {
            s = self.wait(s);
        }
        s.stats.waiting -= 1;
        s.stats.running += 1;
        s.stats.built += 1;
        drop(s);
        let out = work();
        self.lock().stats.running -= 1;
        self.changed.notify_all();
        out
    }
}

/// A geometry worker for one job: its own backend and time limit, and the
/// pool it shares with every other job, when there is one.
pub struct JobWorker {
    pub process: ProcessWorker,
    pub pool: Option<Arc<Pool>>,
}

impl GeometryWorker for JobWorker {
    fn info(&self) -> Res<BackendInfo> {
        self.process.info()
    }

    fn run(&self, request: &GeomRequest) -> Res<GeomResponse> {
        let Some(pool) = &self.pool else {
            return self.process.run(request);
        };
        let key = digest::digest_of(&(&self.process.backend, request))?;
        if let Some(kept) = pool.claim(&key) {
            return Ok((*kept).clone());
        }
        // From here the build is this job's to finish or to give up, even if it panics.
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pool.with_worker(|| self.process.run(request))
        }));
        match done {
            Ok(Ok(reply)) => {
                let reply = Arc::new(reply);
                pool.built(&key, &reply);
                Ok((*reply).clone())
            }
            Ok(Err(failure)) => {
                pool.gave_up(&key);
                Err(failure)
            }
            Err(_) => {
                pool.gave_up(&key);
                Err(Failure::internal("a geometry job panicked"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ringwright_core::geom_api::Mesh;

    fn reply(vertices: usize) -> Arc<GeomResponse> {
        let mut r: GeomResponse = serde_json::from_value(serde_json::json!({
            "backend": { "name": "t", "version": "0", "supported_ops": [], "supported_features": [],
                         "capabilities": [] },
            "solids": 1, "kernel_valid": true, "faces": 0, "edges": [],
            "mesh": { "positions": [], "triangles": [] }, "diagnostics": [],
        }))
        .unwrap();
        r.mesh = Mesh { positions: vec![[0.0; 3]; vertices], triangles: vec![] };
        Arc::new(r)
    }

    #[test]
    fn a_build_is_kept_and_then_answered_from_the_cache() {
        let pool = Pool::new(2, 1 << 20);
        assert!(pool.claim("a").is_none(), "nothing kept yet: the caller builds");
        pool.built("a", &reply(10));
        assert_eq!(pool.claim("a").unwrap().mesh.positions.len(), 10);
        let s = pool.stats();
        assert_eq!((s.cache_hits, s.cache_entries), (1, 1));
        // A build given up is asked for again, not waited for.
        assert!(pool.claim("b").is_none());
        pool.gave_up("b");
        assert!(pool.claim("b").is_none());
    }

    #[test]
    fn the_reply_used_longest_ago_goes_first_when_the_cache_is_full() {
        let each = weight(&reply(1000));
        let pool = Pool::new(1, each * 2 + each / 2);
        for key in ["a", "b"] {
            assert!(pool.claim(key).is_none());
            pool.built(key, &reply(1000));
        }
        assert!(pool.claim("a").is_some(), "a is used again, so b is now the older");
        assert!(pool.claim("c").is_none());
        pool.built("c", &reply(1000));
        assert!(pool.claim("a").is_some() && pool.claim("c").is_some());
        assert!(pool.claim("b").is_none(), "b was dropped to make room");
        assert_eq!(pool.stats().cache_bytes, each * 2);
    }

    #[test]
    fn jobs_that_ask_at_once_wait_for_one_build_and_no_more_run_than_allowed() {
        let pool = Arc::new(Pool::new(2, 1 << 20));
        let most = Arc::new(Mutex::new(0usize));
        let threads: Vec<_> = (0..12)
            .map(|i| {
                let (pool, most) = (Arc::clone(&pool), Arc::clone(&most));
                std::thread::spawn(move || {
                    let key = format!("part{}", i % 3);
                    if pool.claim(&key).is_some() {
                        return;
                    }
                    pool.with_worker(|| {
                        let now = pool.stats().running;
                        let mut seen = most.lock().unwrap();
                        *seen = (*seen).max(now);
                        drop(seen);
                        std::thread::sleep(std::time::Duration::from_millis(30));
                    });
                    pool.built(&key, &reply(1));
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let s = pool.stats();
        assert_eq!(s.built, 3, "three different parts, each built once: {s:?}");
        assert_eq!(s.cache_hits + s.joined, 9, "{s:?}");
        assert!(*most.lock().unwrap() <= 2 && s.running == 0, "{s:?}");
    }
}
