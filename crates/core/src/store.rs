//! Revision and artifact store on the local filesystem.
//!
//! Revisions are immutable files. The head pointer advances by an atomic
//! rename performed under an exclusive per-document lock.

use crate::digest::{digest_of, sha256_hex};
use crate::doc::Document;
use crate::limits;
use crate::schema::{CommitReceipt, Failure, FailureCode, Generator, Operation, Res, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevisionRecord {
    pub id: String,
    pub number: u64,
    pub parent: Option<String>,
    pub document: Document,
    pub document_digest: String,
    pub candidate_digest: Option<String>,
    pub idempotency_key: Option<String>,
    pub request_digest: Option<String>,
    pub generator: Option<Generator>,
    pub committed_at: String,
    /// The operations that turned the parent into this revision.
    #[serde(default)]
    pub operations: Vec<Operation>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReleasedOutput {
    pub output: String,
    pub kind: String,
    pub file: String,
    pub bytes: usize,
    pub output_digest: String,
    pub validated_by: String,
}

/// The approved manifest of one revision: every declared output, bound to
/// the source revision and the generator that made it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseRecord {
    pub document: String,
    pub revision: String,
    pub document_digest: String,
    pub approver: String,
    pub released_at: String,
    pub generator: Generator,
    pub outputs: Vec<ReleasedOutput>,
    /// Digest over the source revision, the generator and the outputs.
    pub manifest_digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateRecord {
    pub digest: String,
    pub base_revision: String,
    pub base_document_digest: String,
    pub document: Document,
    pub transaction: Transaction,
    pub checks_passed: bool,
    pub generator: Generator,
    pub report: Value,
}

#[derive(Serialize, Deserialize)]
struct KeyRecord {
    revision: String,
    request_digest: String,
}

pub struct Store {
    root: PathBuf,
}

fn io(what: &str, path: &Path, e: std::io::Error) -> Failure {
    Failure::internal(format!("{what} {}: {e}", path.display()))
}

fn safe(kind: &str, s: &str) -> Res<()> {
    let ok = !s.is_empty()
        && !s.starts_with('.')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if ok {
        Ok(())
    } else {
        Err(Failure::new(FailureCode::MalformedRequest, format!("invalid {kind} {s:?}")))
    }
}

/// Writes a file so that readers see either the old content or the new,
/// and so that the new content survives a crash once this returns: the data
/// is synced before the rename and the directory entry after it.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Res<()> {
    // One process may write the same file from several threads at once, so the name
    // of the file being written is this write's alone, not only this process's.
    static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let write = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{write}", std::process::id()));
    let mut f = File::create(&tmp).map_err(|e| io("create", &tmp, e))?;
    f.write_all(bytes).map_err(|e| io("write", &tmp, e))?;
    f.sync_all().map_err(|e| io("sync", &tmp, e))?;
    fs::rename(&tmp, path).map_err(|e| io("rename", path, e))?;
    // A bare file name has an empty parent, which names no directory: it is the current one.
    let dir = match path.parent() {
        Some(parent) if parent.as_os_str().is_empty() => Path::new("."),
        Some(parent) => parent,
        None => return Err(Failure::internal(format!("{} has no parent", path.display()))),
    };
    File::open(dir).and_then(|d| d.sync_all()).map_err(|e| io("sync", dir, e))
}

/// Reads at most `max` bytes of a file as UTF-8; a longer file is a failure.
fn read_bounded(path: &Path, max: usize) -> Res<String> {
    let file = File::open(path).map_err(|e| io("open", path, e))?;
    let mut text = String::new();
    let cap = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    file.take(cap).read_to_string(&mut text).map_err(|e| io("read", path, e))?;
    limits::check(&format!("bytes in {}", path.display()), text.len(), max)?;
    Ok(text)
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Res<T> {
    let text = read_bounded(path, limits::DOCUMENT_BYTES_MAX)?;
    serde_json::from_str(&text)
        .map_err(|e| corrupt(format!("{} does not parse: {e}", path.display())))
}

fn pretty<T: Serialize>(v: &T) -> Res<Vec<u8>> {
    let mut s = serde_json::to_string_pretty(v).map_err(Failure::internal)?;
    s.push('\n');
    Ok(s.into_bytes())
}

/// What the store holds does not match what was written.
fn corrupt(what: String) -> Failure {
    Failure::new(FailureCode::StoreCorrupt, format!("store is corrupt: {what}"))
}

/// UTC time stamp, second resolution.
pub fn now_utc() -> String {
    // A clock before 1970 or beyond i64 seconds is reported as the epoch.
    let since_epoch =
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let secs = i64::try_from(since_epoch).unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn number_of(rev: &str) -> Res<u64> {
    rev.strip_prefix('r').and_then(|n| n.parse().ok()).ok_or_else(|| {
        Failure::new(FailureCode::UnknownRevision, format!("{rev:?} is not a revision id"))
    })
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Store { root: root.into() }
    }

    fn dir(&self, doc: &str) -> Res<PathBuf> {
        safe("document name", doc)?;
        let d = self.root.join(doc);
        if d.join("HEAD").exists() {
            Ok(d)
        } else {
            Err(Failure::new(
                FailureCode::UnknownDocument,
                format!("no document {doc:?} in {}", self.root.display()),
            )
            .with(json!({ "document": doc })))
        }
    }

    fn lock(&self, dir: &Path) -> Res<File> {
        let p = dir.join("lock");
        let f = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&p)
            .map_err(|e| io("open", &p, e))?;
        f.lock().map_err(|e| io("lock", &p, e))?;
        Ok(f)
    }

    /// Creates a document with its first revision.
    pub fn init(&self, document: &Document, number: u64) -> Res<RevisionRecord> {
        safe("document name", &document.name)?;
        document.validate()?;
        let dir = self.root.join(&document.name);
        if dir.join("HEAD").exists() {
            return Err(Failure::new(
                FailureCode::MalformedRequest,
                format!("document {:?} already exists", document.name),
            ));
        }
        for sub in ["revisions", "candidates", "keys", "artifacts", "releases"] {
            fs::create_dir_all(dir.join(sub)).map_err(|e| io("create", &dir, e))?;
        }
        let rec = RevisionRecord {
            id: format!("r{number}"),
            number,
            parent: None,
            document: document.clone(),
            document_digest: digest_of(document)?,
            candidate_digest: None,
            idempotency_key: None,
            request_digest: None,
            generator: None,
            committed_at: now_utc(),
            operations: vec![],
        };
        write_atomic(&dir.join("revisions").join(format!("{}.json", rec.id)), &pretty(&rec)?)?;
        write_atomic(&dir.join("HEAD"), rec.id.as_bytes())?;
        Ok(rec)
    }

    pub fn head(&self, doc: &str) -> Res<String> {
        let p = self.dir(doc)?.join("HEAD");
        let head = read_bounded(&p, limits::NAME_BYTES_MAX)?.trim().to_string();
        number_of(&head)
            .map_err(|_| corrupt(format!("HEAD of {doc:?} is {head:?}, not a revision id")))?;
        Ok(head)
    }

    pub fn revision(&self, doc: &str, id: &str) -> Res<RevisionRecord> {
        let dir = self.dir(doc)?;
        let unknown = || {
            Failure::new(
                FailureCode::UnknownRevision,
                format!("document {doc:?} has no revision {id:?}"),
            )
            .with(json!({ "revision": id }))
        };
        safe("revision id", id).map_err(|_| unknown())?;
        if number_of(id)? > number_of(&self.head(doc)?)? {
            return Err(unknown());
        }
        let p = dir.join("revisions").join(format!("{id}.json"));
        if !p.exists() {
            return Err(unknown());
        }
        let rec: RevisionRecord = read_json(&p)?;
        // What comes back must be what was committed under this id.
        if rec.id != id || digest_of(&rec.document)? != rec.document_digest {
            return Err(corrupt(format!(
                "revision {id} of {doc:?} does not match its recorded digest"
            ))
            .with(
                json!({ "document": doc, "revision": id, "recorded_digest": rec.document_digest }),
            ));
        }
        Ok(rec)
    }

    pub fn candidate_dir(&self, doc: &str, digest: &str) -> Res<PathBuf> {
        safe("candidate digest", digest)?;
        Ok(self.dir(doc)?.join("candidates").join(digest))
    }

    pub fn save_candidate(
        &self,
        doc: &str,
        rec: &CandidateRecord,
        files: &[(&str, Vec<u8>)],
    ) -> Res<PathBuf> {
        let dir = self.candidate_dir(doc, &rec.digest)?;
        fs::create_dir_all(&dir).map_err(|e| io("create", &dir, e))?;
        for (name, bytes) in files {
            write_atomic(&dir.join(name), bytes)?;
        }
        write_atomic(&dir.join("candidate.json"), &pretty(rec)?)?;
        Ok(dir)
    }

    pub fn candidate(&self, doc: &str, digest: &str) -> Res<CandidateRecord> {
        let p = self.candidate_dir(doc, digest)?.join("candidate.json");
        if !p.exists() {
            return Err(Failure::new(
                FailureCode::CandidateNotFound,
                format!("no candidate {digest:?} for document {doc:?}"),
            )
            .with(json!({ "candidate_digest": digest })));
        }
        let rec: CandidateRecord = read_json(&p)?;
        if rec.digest != digest {
            return Err(corrupt(format!(
                "candidate {digest} of {doc:?} is stored under the wrong digest"
            )));
        }
        Ok(rec)
    }

    /// The receipt of an earlier commit made with this key, if there is one.
    /// A key record only counts once the revision it names is reachable from
    /// the head: a commit that crashed before its commit point left no trace.
    fn replay(
        &self,
        doc: &str,
        key: &str,
        key_path: &Path,
        head: &str,
        request_digest: &str,
    ) -> Res<Option<CommitReceipt>> {
        if !key_path.exists() {
            return Ok(None);
        }
        let k: KeyRecord = read_json(key_path)?;
        if number_of(&k.revision)? > number_of(head)? {
            return Ok(None);
        }
        let rev = self.revision(doc, &k.revision)?;
        if rev.idempotency_key.as_deref() != Some(key) {
            return Ok(None);
        }
        if k.request_digest != request_digest {
            return Err(Failure::new(
                FailureCode::IdempotencyConflict,
                format!("idempotency key {key:?} was already used for a different commit"),
            )
            .with(json!({
                "idempotency_key": key, "original_revision": rev.id,
                "original_candidate": rev.candidate_digest,
            })));
        }
        Ok(Some(receipt(doc, &rev)))
    }

    /// The candidate, if it may be committed on top of `head`.
    fn admit(
        &self,
        doc: &str,
        candidate_digest: &str,
        expected_base: &str,
        head: &str,
    ) -> Res<CandidateRecord> {
        let cand = self.candidate(doc, candidate_digest)?;
        if cand.base_revision != expected_base {
            return Err(Failure::new(
                FailureCode::MalformedRequest,
                format!(
                    "candidate was evaluated against {}, not {expected_base}",
                    cand.base_revision
                ),
            )
            .with(
                json!({ "candidate_base": cand.base_revision, "expected_base": expected_base }),
            ));
        }
        if head != expected_base {
            return Err(Failure::new(
                FailureCode::StaleRevision,
                format!("document {doc:?} is at {head}, not {expected_base}"),
            )
            .with(json!({ "head": head, "expected_base": expected_base })));
        }
        if !cand.checks_passed {
            return Err(Failure::new(
                FailureCode::CheckFailed,
                "candidate has failing checks and cannot be committed",
            )
            .with(json!({
                "candidate_digest": candidate_digest, "checks": cand.report.get("checks"),
            })));
        }
        Ok(cand)
    }

    /// Advances the head to a dry-run candidate, atomically.
    pub fn commit(
        &self,
        doc: &str,
        candidate_digest: &str,
        expected_base: &str,
        key: &str,
    ) -> Res<CommitReceipt> {
        if key.is_empty() {
            return Err(Failure::new(
                FailureCode::MalformedRequest,
                "idempotency key must not be empty",
            ));
        }
        let dir = self.dir(doc)?;
        // Held until this function returns; every reader of HEAD below is serialized.
        let _lock = self.lock(&dir)?;
        let head = self.head(doc)?;
        let request_digest =
            digest_of(&json!({ "candidate": candidate_digest, "expected_base": expected_base }))?;
        let key_path = dir.join("keys").join(format!("{}.json", sha256_hex(key.as_bytes())));
        if let Some(original) = self.replay(doc, key, &key_path, &head, &request_digest)? {
            return Ok(original);
        }
        let cand = self.admit(doc, candidate_digest, expected_base, &head)?;

        let number = number_of(&head)?
            .checked_add(1)
            .ok_or_else(|| Failure::internal("revision number overflow"))?;
        let rec = RevisionRecord {
            id: format!("r{number}"),
            number,
            parent: Some(head.clone()),
            document_digest: digest_of(&cand.document)?,
            document: cand.document,
            candidate_digest: Some(candidate_digest.to_string()),
            idempotency_key: Some(key.to_string()),
            request_digest: Some(request_digest.clone()),
            generator: Some(cand.generator),
            committed_at: now_utc(),
            operations: cand.transaction.operations,
        };
        let revision_path = dir.join("revisions").join(format!("{}.json", rec.id));
        assert!(
            !revision_path.exists() || number > number_of(&head)?,
            "revisions are never rewritten below the head"
        );
        write_atomic(&revision_path, &pretty(&rec)?)?;
        write_atomic(&key_path, &pretty(&KeyRecord { revision: rec.id.clone(), request_digest })?)?;
        // The commit point.
        write_atomic(&dir.join("HEAD"), rec.id.as_bytes())?;
        assert_eq!(self.head(doc)?, rec.id, "the head is the revision just committed");
        Ok(receipt(doc, &rec))
    }

    fn artifact_dir(&self, doc: &str, revision: &str, label: &str) -> Res<PathBuf> {
        safe("revision id", revision)?;
        safe("artifact label", label)?;
        Ok(self.dir(doc)?.join("artifacts").join(revision).join(label))
    }

    /// Keeps a file that failed validation where it can be looked at and never
    /// mistaken for a published one: under `refused`, not `artifacts`.
    pub fn keep_refused(
        &self,
        doc: &str,
        at: (&str, &str),
        file: &str,
        bytes: &[u8],
    ) -> Res<PathBuf> {
        let (revision, label) = at;
        safe("revision id", revision)?;
        safe("artifact label", label)?;
        let dir = self.dir(doc)?.join("refused").join(revision).join(label);
        fs::create_dir_all(&dir).map_err(|e| io("create", &dir, e))?;
        let path = dir.join(file);
        write_atomic(&path, bytes)?;
        Ok(path)
    }

    /// Where a document's viewer scene is written.
    pub fn view_path(&self, doc: &str) -> Res<PathBuf> {
        let dir = self.dir(doc)?.join("view");
        fs::create_dir_all(&dir).map_err(|e| io("create", &dir, e))?;
        Ok(dir.join("scene.rwv"))
    }

    /// A published artifact's manifest, if the artifact was completely written.
    pub fn artifact_manifest(&self, doc: &str, revision: &str, label: &str) -> Res<Option<Value>> {
        let p = self.artifact_dir(doc, revision, label)?.join("manifest.json");
        if p.exists() {
            read_json(&p).map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn artifact_path(
        &self,
        doc: &str,
        revision: &str,
        label: &str,
        file: &str,
    ) -> Res<PathBuf> {
        Ok(self.artifact_dir(doc, revision, label)?.join(file))
    }

    /// The bytes of a published artifact file.
    pub fn read_artifact(&self, path: &Path) -> Res<Vec<u8>> {
        if !path.starts_with(&self.root) {
            return Err(Failure::internal(format!("{} is outside the store", path.display())));
        }
        let cap = u64::try_from(limits::STEP_BYTES_MAX).unwrap_or(u64::MAX).saturating_add(1);
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|f| f.take(cap).read_to_end(&mut bytes))
            .map_err(|e| io("read", path, e))?;
        limits::check("artifact bytes", bytes.len(), limits::STEP_BYTES_MAX)?;
        Ok(bytes)
    }

    fn release_path(&self, doc: &str, revision: &str) -> Res<PathBuf> {
        safe("revision id", revision)?;
        Ok(self.dir(doc)?.join("releases").join(format!("{revision}.json")))
    }

    /// The release record of a revision, if it was released.
    pub fn release(&self, doc: &str, revision: &str) -> Res<Option<ReleaseRecord>> {
        let p = self.release_path(doc, revision)?;
        if !p.exists() {
            return Ok(None);
        }
        let rec: ReleaseRecord = read_json(&p)?;
        if rec.revision != revision || rec.document != doc {
            return Err(corrupt(format!(
                "release record of {doc:?} {revision} names another revision"
            )));
        }
        Ok(Some(rec))
    }

    /// Records a release in one atomic write. Releasing the same manifest
    /// again returns the original record; a different manifest for a revision
    /// that is already released is a conflict, never an overwrite.
    pub fn record_release(&self, rec: ReleaseRecord) -> Res<ReleaseRecord> {
        let dir = self.dir(&rec.document)?;
        let _lock = self.lock(&dir)?;
        if let Some(existing) = self.release(&rec.document, &rec.revision)? {
            if existing.manifest_digest == rec.manifest_digest {
                return Ok(existing);
            }
            return Err(Failure::new(
                FailureCode::ReleaseConflict,
                format!(
                    "{} {} is already released with a different manifest",
                    rec.document, rec.revision
                ),
            )
            .with(json!({
                "released_at": existing.released_at, "approver": existing.approver,
                "released_manifest": existing.manifest_digest,
                "offered_manifest": rec.manifest_digest,
                "released_generator": existing.generator,
            })));
        }
        let path = self.release_path(&rec.document, &rec.revision)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| io("create", parent, e))?;
        }
        write_atomic(&path, &pretty(&rec)?)?;
        Ok(rec)
    }

    /// Publishes an artifact. The manifest is written last: an artifact without a
    /// manifest was interrupted and does not count as published.
    pub fn publish_artifact(
        &self,
        doc: &str,
        revision: &str,
        label: &str,
        file: &str,
        bytes: &[u8],
        manifest: &Value,
    ) -> Res<PathBuf> {
        let dir = self.artifact_dir(doc, revision, label)?;
        fs::create_dir_all(&dir).map_err(|e| io("create", &dir, e))?;
        let path = dir.join(file);
        write_atomic(&path, bytes)?;
        write_atomic(&dir.join("manifest.json"), &pretty(manifest)?)?;
        Ok(path)
    }
}

fn receipt(doc: &str, rev: &RevisionRecord) -> CommitReceipt {
    CommitReceipt {
        document: doc.to_string(),
        revision: rev.id.clone(),
        parent: rev.parent.clone().unwrap_or_default(),
        candidate_digest: rev.candidate_digest.clone().unwrap_or_default(),
        document_digest: rev.document_digest.clone(),
        idempotency_key: rev.idempotency_key.clone().unwrap_or_default(),
        committed_at: rev.committed_at.clone(),
    }
}
