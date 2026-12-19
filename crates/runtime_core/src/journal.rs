//! Append-only, hash-chained per-turn journal for deterministic replay.
//!
//! Each record seals a SHA-256 over its own fields plus the previous record's
//! hash, so tampering with any record invalidates every later record. The
//! journal is JSONL (one sealed record per line) and never truncates.
//!
//! # Replay portability (design note — not yet implemented)
//!
//! `paths_equivalent` (evidence_paths.rs) bridges absolute/relative paths
//! by stripping the *current* working directory at verify time. A journal
//! written under /root/AthenaFusionX therefore will not verify under
//! /home/don/AthenaFusionX: recorded `[WRITE_OK] /root/...` fails the
//! strip_prefix(cwd) bridge and falls back to raw comparison against the
//! contract's relative path.
//!
//! When a replay tool is built, add `workspace_root: String` to TurnRecord
//! (serde-default to "" for backwards compat with pre-2026-11 records),
//! populate it in `append_global` from `std::env::current_dir()`, and
//! rewrite absolute paths under the recorded root to their relative form
//! in the replay loader before feeding evidence to the verifier.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnRecord {
    pub node_id: String,
    pub turn: u32,
    pub strategy: String,
    pub action_type: String,
    /// SHA-256 of the physical evidence bytes produced this turn.
    pub evidence_hash: String,
    pub evidence_len: usize,
    pub belief_before: f32,
    pub belief_after: f32,
    pub eval_modifier: f32,
    pub unmet_before: Vec<String>,
    pub unmet_after: Vec<String>,
    pub provider: Option<String>,
    pub latency_ms: Option<u64>,
    /// Hash of the previous record; genesis is 64 zeros.
    pub prev_hash: String,
    pub record_hash: String,
}

pub fn hash_bytes(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}

impl TurnRecord {
    fn update_lp_bytes(h: &mut Sha256, bytes: &[u8]) {
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(bytes);
    }

    fn update_lp_opt_str(h: &mut Sha256, opt: &Option<String>) {
        match opt {
            None => h.update([0u8]),
            Some(s) => {
                h.update([1u8]);
                Self::update_lp_bytes(h, s.as_bytes());
            }
        }
    }

    fn update_lp_vec_str(h: &mut Sha256, items: &[String]) {
        h.update((items.len() as u64).to_le_bytes());
        for item in items {
            Self::update_lp_bytes(h, item.as_bytes());
        }
    }

    /// Canonical length-prefixed v2 hash covering every immutable field plus `prev_hash`.
    pub fn compute_v2_hash(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"AFX_TURN_V2\0");
        Self::update_lp_bytes(&mut h, self.node_id.as_bytes());
        h.update(self.turn.to_le_bytes());
        Self::update_lp_bytes(&mut h, self.strategy.as_bytes());
        Self::update_lp_bytes(&mut h, self.action_type.as_bytes());
        Self::update_lp_bytes(&mut h, self.evidence_hash.as_bytes());
        h.update((self.evidence_len as u64).to_le_bytes());
        h.update(self.belief_before.to_le_bytes());
        h.update(self.belief_after.to_le_bytes());
        h.update(self.eval_modifier.to_le_bytes());
        Self::update_lp_vec_str(&mut h, &self.unmet_before);
        Self::update_lp_vec_str(&mut h, &self.unmet_after);
        Self::update_lp_opt_str(&mut h, &self.provider);
        match self.latency_ms {
            None => h.update([0u8]),
            Some(ms) => {
                h.update([1u8]);
                h.update(ms.to_le_bytes());
            }
        }
        Self::update_lp_bytes(&mut h, self.prev_hash.as_bytes());
        format!("{:x}", h.finalize())
    }

    /// Legacy v1 hash retained strictly to validate pre-upgrade journal prefixes.
    fn compute_legacy_v1_hash(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.node_id.as_bytes());
        h.update(self.turn.to_le_bytes());
        h.update(self.strategy.as_bytes());
        h.update(self.action_type.as_bytes());
        h.update(self.evidence_hash.as_bytes());
        h.update(self.belief_before.to_le_bytes());
        h.update(self.belief_after.to_le_bytes());
        h.update(self.eval_modifier.to_le_bytes());
        for u in &self.unmet_before {
            h.update(u.as_bytes());
        }
        h.update(b"|");
        for u in &self.unmet_after {
            h.update(u.as_bytes());
        }
        h.update(self.prev_hash.as_bytes());
        format!("{:x}", h.finalize())
    }

    /// Recompute `record_hash` using canonical v2 encoding over all immutable fields plus `prev_hash`.
    /// Call after populating every other field and before appending.
    pub fn seal(&mut self) {
        self.record_hash = self.compute_v2_hash();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersistState {
    DurablyPersisted,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct JournalHealth {
    pub initialized: bool,
    pub poisoned: bool,
    pub poison_reason: Option<String>,
    pub last_turn: u32,
    pub failure_count: u64,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppendFailPoint {
    WriteAll,
    Flush,
    SyncData,
    SyncParentDir,
}

#[cfg(unix)]
fn sync_dir(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
fn sync_dir(_dir: &std::path::Path) -> std::io::Result<()> {
    Ok(())
}

/// J-13: On Unix, sync the existing parent and every newly created directory
/// so directory entries for a first-created journal survive crash. No-op on
/// non-Unix; does NOT provide cross-process mutual exclusion (no flock).
fn ensure_parent_dir(path: &std::path::Path) -> std::io::Result<()> {
    let Some(parent) = path.parent() else { return Ok(()); };
    if parent.as_os_str().is_empty() || parent.exists() {
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut cur = parent;
    while !cur.as_os_str().is_empty() && !cur.exists() {
        missing.push(cur.to_path_buf());
        match cur.parent() {
            Some(p) => cur = p,
            None => break,
        }
    }
    std::fs::create_dir_all(parent)?;
    let anchor = if cur.as_os_str().is_empty() {
        std::path::Path::new(".")
    } else {
        cur
    };
    sync_dir(anchor)?;
    for dir in missing.into_iter().rev() {
        sync_dir(&dir)?;
    }
    Ok(())
}

fn sync_parent_dir(path: &std::path::Path) -> std::io::Result<()> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => std::path::Path::new("."),
    };
    sync_dir(dir)
}

fn tail_hash_of_bytes(bytes: &[u8]) -> String {
    let start = bytes.len().saturating_sub(256);
    hash_bytes(&bytes[start..])
}

fn read_len_and_tail_hash(path: &std::path::Path) -> std::io::Result<(u64, String)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((0, hash_bytes(&[])));
        }
        Err(e) => return Err(e),
    };
    let len = f.metadata()?.len();
    let start = len.saturating_sub(256);
    f.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    f.read_to_end(&mut tail)?;
    Ok((len, hash_bytes(&tail)))
}

#[cfg(unix)]
struct JournalFileLock {
    _file: std::fs::File,
}

#[cfg(unix)]
impl JournalFileLock {
    fn acquire(journal_path: &std::path::Path) -> std::io::Result<Self> {
        use std::os::unix::io::AsRawFd;
        let mut lock_os = journal_path.as_os_str().to_os_string();
        lock_os.push(".lock");
        let lock_path = std::path::PathBuf::from(lock_os);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .read(true)
            .open(&lock_path)?;
        let fd = file.as_raw_fd();
        loop {
            let rc = unsafe { libc::flock(fd, libc::LOCK_EX) };
            if rc == 0 {
                return Ok(Self { _file: file });
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                return Err(err);
            }
        }
    }
}

#[cfg(not(unix))]
struct JournalFileLock;

#[cfg(not(unix))]
impl JournalFileLock {
    fn acquire(_journal_path: &std::path::Path) -> std::io::Result<Self> {
        Ok(Self)
    }
}

pub struct Journal {
    path: std::path::PathBuf,
    prev_hash: String,
    last_turn: u32,
    last_size: u64,
    last_tail_hash: String,
    poison_reason: Option<String>,
    #[cfg(test)]
    fail_next: Option<AppendFailPoint>,
}

impl Journal {
    pub fn open(path: impl Into<std::path::PathBuf>) -> std::io::Result<Self> {
        let path = path.into();
        let _lock = JournalFileLock::acquire(&path)?;
        let (prev, last_turn, last_size, last_tail_hash) = match std::fs::read_to_string(&path) {
            Ok(body) => {
                let (p, t) = Self::verify_chain_head(&body).map_err(|(idx, msg)| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("journal {} corrupt at line {idx}: {msg}", path.display()),
                    )
                })?;
                (p, t, body.len() as u64, tail_hash_of_bytes(body.as_bytes()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                ("0".repeat(64), 0u32, 0u64, hash_bytes(&[]))
            }
            Err(e) => return Err(e),
        };
        Ok(Self {
            path,
            prev_hash: prev,
            last_turn,
            last_size,
            last_tail_hash,
            poison_reason: None,
            #[cfg(test)]
            fail_next: None,
        })
    }

    fn sync_from_disk_locked(&mut self) -> std::io::Result<()> {
        let (cur_len, cur_tail_hash) = read_len_and_tail_hash(&self.path)?;
        if cur_len == self.last_size && cur_tail_hash == self.last_tail_hash {
            return Ok(());
        }
        match std::fs::read_to_string(&self.path) {
            Ok(body) => match Self::verify_chain_head(&body) {
                Ok((prev, last_turn)) => {
                    self.prev_hash = prev;
                    self.last_turn = last_turn;
                    self.last_size = body.len() as u64;
                    self.last_tail_hash = tail_hash_of_bytes(body.as_bytes());
                    Ok(())
                }
                Err((idx, msg)) => {
                    let err_msg = format!(
                        "journal {} corrupt at line {idx}: {msg}",
                        self.path.display()
                    );
                    self.poison_reason = Some(err_msg.clone());
                    Err(std::io::Error::new(std::io::ErrorKind::InvalidData, err_msg))
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.prev_hash = "0".repeat(64);
                self.last_turn = 0;
                self.last_size = 0;
                self.last_tail_hash = hash_bytes(&[]);
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    pub fn is_poisoned(&self) -> bool {
        self.poison_reason.is_some()
    }

    pub fn poison_reason(&self) -> Option<&str> {
        self.poison_reason.as_deref()
    }

    pub fn last_turn(&self) -> u32 {
        self.last_turn
    }

    #[cfg(test)]
    fn take_failpoint(&mut self, point: AppendFailPoint) -> std::io::Result<()> {
        if self.fail_next == Some(point) {
            self.fail_next = None;
            return Err(std::io::Error::other(format!("injected {point:?} failure")));
        }
        Ok(())
    }

    pub fn append(&mut self, mut rec: TurnRecord) -> std::io::Result<()> {
        use std::io::Write;
        // J-12: refuse appends after an uncertain write/flush/sync until reopened.
        if let Some(reason) = &self.poison_reason {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                format!("journal poisoned until reopened and re-verified: {reason}"),
            ));
        }
        // Acquire cross-process flock (Unix) and refresh tail state if another
        // writer updated the file since our last read/append.
        let _lock = JournalFileLock::acquire(&self.path)?;
        self.sync_from_disk_locked()?;

        // J-11: strict monotonic turn sequence policy.
        // turn == 0 auto-increments from last_turn; nonzero must be strictly > last_turn.
        let next_turn = if rec.turn == 0 {
            self.last_turn.checked_add(1).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "journal turn overflow")
            })?
        } else if rec.turn <= self.last_turn {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "explicit turn {} must be > last_turn {}",
                    rec.turn, self.last_turn
                ),
            ));
        } else {
            rec.turn
        };
        rec.turn = next_turn;
        rec.prev_hash = self.prev_hash.clone();
        rec.seal();
        let mut buf = serde_json::to_string(&rec).map_err(std::io::Error::other)?.into_bytes();
        buf.push(b'\n');

        let (mut f, created) = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.path)
        {
            Ok(f) => (f, true),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let f = std::fs::OpenOptions::new().append(true).open(&self.path)?;
                (f, false)
            }
            Err(e) => return Err(e),
        };

        let write_res = {
            #[cfg(test)]
            {
                self.take_failpoint(AppendFailPoint::WriteAll).and_then(|()| f.write_all(&buf))
            }
            #[cfg(not(test))]
            {
                f.write_all(&buf)
            }
        };
        if let Err(e) = write_res {
            self.poison_reason = Some(format!("write_all failed: {e}"));
            return Err(e);
        }

        let flush_res = {
            #[cfg(test)]
            {
                self.take_failpoint(AppendFailPoint::Flush).and_then(|()| f.flush())
            }
            #[cfg(not(test))]
            {
                f.flush()
            }
        };
        if let Err(e) = flush_res {
            self.poison_reason = Some(format!("flush failed: {e}"));
            return Err(e);
        }

        let sync_res = {
            #[cfg(test)]
            {
                self.take_failpoint(AppendFailPoint::SyncData).and_then(|()| f.sync_data())
            }
            #[cfg(not(test))]
            {
                f.sync_data()
            }
        };
        if let Err(e) = sync_res {
            self.poison_reason = Some(format!("sync_data failed: {e}"));
            return Err(e);
        }

        if created {
            let parent_res = {
                #[cfg(test)]
                {
                    self.take_failpoint(AppendFailPoint::SyncParentDir)
                        .and_then(|()| sync_parent_dir(&self.path))
                }
                #[cfg(not(test))]
                {
                    sync_parent_dir(&self.path)
                }
            };
            if let Err(e) = parent_res {
                self.poison_reason = Some(format!("sync_parent_dir failed: {e}"));
                return Err(e);
            }
        }
        self.prev_hash = rec.record_hash;
        self.last_turn = next_turn;
        if let Ok((len_after, tail_after)) = read_len_and_tail_hash(&self.path) {
            self.last_size = len_after;
            self.last_tail_hash = tail_after;
        }
        Ok(())
    }

    /// Validate full chain and return `(tail_hash, last_turn)`.
    /// Accepts legacy v1 records strictly before the first v2 record (no downgrade).
    /// Enforces strictly increasing `turn` numbers across all records (J-11).
    /// Serialized across processes on Unix via sidecar `flock(LOCK_EX)` and tail refresh.
    fn verify_chain_head(body: &str) -> Result<(String, u32), (usize, String)> {
        let mut prev = "0".repeat(64);
        let mut last_turn = 0u32;
        let mut seen_v2 = false;
        for (i, line) in body.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let rec: TurnRecord = serde_json::from_str(line)
                .map_err(|e| (i, format!("malformed JSON: {e}")))?;
            if rec.turn <= last_turn {
                return Err((
                    i,
                    format!("non-increasing turn {} <= {}", rec.turn, last_turn),
                ));
            }
            if rec.prev_hash != prev {
                return Err((
                    i,
                    format!("prev_hash mismatch (expected {prev}, got {})", rec.prev_hash),
                ));
            }
            let declared = rec.record_hash.clone();
            if declared == rec.compute_v2_hash() {
                seen_v2 = true;
            } else if !seen_v2 && declared == rec.compute_legacy_v1_hash() {
                // Pre-upgrade v1 prefix only.
            } else {
                return Err((i, "record_hash mismatch".to_string()));
            }
            prev = declared;
            last_turn = rec.turn;
        }
        Ok((prev, last_turn))
    }

    /// Verify the chain. Returns the first broken line index, if any.
    pub fn verify_chain(body: &str) -> Option<usize> {
        Self::verify_chain_head(body).err().map(|(idx, _)| idx)
    }
}

// --- process-wide singleton + observable append -------------------------

fn journal_failure_counter() -> &'static std::sync::atomic::AtomicU64 {
    static C: std::sync::OnceLock<std::sync::atomic::AtomicU64> = std::sync::OnceLock::new();
    C.get_or_init(|| std::sync::atomic::AtomicU64::new(0))
}

fn record_journal_failure(context: &str, err: &str) {
    let n = journal_failure_counter().fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    eprintln!("[JOURNAL_ERROR #{n}] {context}: {err}");
}

pub fn journal_failure_count() -> u64 {
    journal_failure_counter().load(std::sync::atomic::Ordering::Relaxed)
}

pub fn global() -> &'static std::sync::Mutex<Option<Journal>> {
    static J: std::sync::OnceLock<std::sync::Mutex<Option<Journal>>> = std::sync::OnceLock::new();
    J.get_or_init(|| std::sync::Mutex::new(None))
}

/// Append one turn record to the process-wide journal, returning any I/O or integrity error.
pub fn try_append_global(rec: TurnRecord) -> std::io::Result<()> {
    let mut g = global().lock().map_err(|_| {
        let e = std::io::Error::other("journal mutex poisoned");
        record_journal_failure("lock", &e.to_string());
        e
    })?;
    let jpath = std::path::Path::new(".nexus_debug/journal.jsonl");
    if g.is_none() {
        if let Err(e) = ensure_parent_dir(jpath) {
            record_journal_failure("ensure_parent_dir(.nexus_debug/journal.jsonl)", &e.to_string());
            return Err(e);
        }
        match Journal::open(jpath) {
            Ok(j) => *g = Some(j),
            Err(e) => {
                record_journal_failure("open(.nexus_debug/journal.jsonl)", &e.to_string());
                return Err(e);
            }
        }
    }
    let j = g.as_mut().expect("journal initialized above");
    if let Err(e) = j.append(rec) {
        record_journal_failure("append(.nexus_debug/journal.jsonl)", &e.to_string());
        return Err(e);
    }
    Ok(())
}

pub fn try_append_global_state(rec: TurnRecord) -> PersistState {
    match try_append_global(rec) {
        Ok(()) => PersistState::DurablyPersisted,
        Err(e) => PersistState::Failed(e.to_string()),
    }
}

/// Reopen and fully re-verify `.nexus_debug/journal.jsonl`, clearing a poisoned handle.
pub fn reopen_global() -> std::io::Result<()> {
    let mut g = global().lock().map_err(|_| {
        let e = std::io::Error::other("journal mutex poisoned");
        record_journal_failure("reopen_lock", &e.to_string());
        e
    })?;
    let jpath = std::path::Path::new(".nexus_debug/journal.jsonl");
    ensure_parent_dir(jpath).map_err(|e| {
        record_journal_failure("reopen_ensure_parent_dir", &e.to_string());
        e
    })?;
    let j = Journal::open(jpath).map_err(|e| {
        record_journal_failure("reopen(.nexus_debug/journal.jsonl)", &e.to_string());
        e
    })?;
    *g = Some(j);
    Ok(())
}

pub fn journal_health() -> JournalHealth {
    let failure_count = journal_failure_count();
    match global().lock() {
        Ok(g) => match g.as_ref() {
            Some(j) => JournalHealth {
                initialized: true,
                poisoned: j.is_poisoned(),
                poison_reason: j.poison_reason().map(|s| s.to_string()),
                last_turn: j.last_turn(),
                failure_count,
            },
            None => JournalHealth {
                initialized: false,
                poisoned: false,
                poison_reason: None,
                last_turn: 0,
                failure_count,
            },
        },
        Err(_) => JournalHealth {
            initialized: false,
            poisoned: true,
            poison_reason: Some("journal mutex poisoned".to_string()),
            last_turn: 0,
            failure_count,
        },
    }
}

pub fn audit_event_record(
    node_id: &str,
    action_type: &str,
    strategy: &str,
    action_key: &str,
    modifier: f32,
    detail: &str,
) -> TurnRecord {
    let excerpt: String = detail.replace('\n', " ").chars().take(240).collect();
    TurnRecord {
        node_id: node_id.to_string(),
        turn: 0,
        strategy: strategy.to_string(),
        action_type: action_type.to_string(),
        evidence_hash: hash_bytes(excerpt.as_bytes()),
        evidence_len: excerpt.len(),
        belief_before: 0.0,
        belief_after: 0.0,
        eval_modifier: modifier,
        unmet_before: vec![format!("detail: {excerpt}")],
        unmet_after: vec![format!("action: {action_key}")],
        provider: None,
        latency_ms: None,
        prev_hash: String::new(),
        record_hash: String::new(),
    }
}

/// Append one turn record to the process-wide journal.
/// Errors are logged loudly to stderr and counted via `journal_failure_count()`.
pub fn append_global(rec: TurnRecord) {
    let _ = try_append_global(rec);
}

/// Build a journal record for a critic-side event (an override or a deterministic
/// gate rejection). `action_type` is the event label, e.g. "critic_override:write_file".
/// The first 200 chars of `detail` ride in `unmet_before` so the audit trail is readable.
pub fn critic_event_record(
    action_type: &str,
    strategy: &str,
    action_key: &str,
    modifier: f32,
    detail: &str,
) -> TurnRecord {
    let excerpt: String = detail.replace('\n', " ").chars().take(200).collect();
    TurnRecord {
        node_id: "critic".to_string(),
        turn: 0,
        strategy: strategy.to_string(),
        action_type: action_type.to_string(),
        evidence_hash: hash_bytes(excerpt.as_bytes()),
        evidence_len: excerpt.len(),
        belief_before: 0.0,
        belief_after: 0.0,
        eval_modifier: modifier,
        unmet_before: vec![format!("detail: {excerpt}")],
        unmet_after: vec![format!("action: {action_key}")],
        provider: None,
        latency_ms: None,
        prev_hash: String::new(),
        record_hash: String::new(),
    }
}

/// Fire-and-forget journal entry for a critic override or gate rejection.
pub fn append_critic_event(
    action_type: &str,
    strategy: &str,
    action_key: &str,
    modifier: f32,
    detail: &str,
) {
    append_global(critic_event_record(action_type, strategy, action_key, modifier, detail));
}

#[cfg(test)]
mod critic_event_tests {
    use super::*;

    #[test]
    fn builds_a_sealable_record_with_truncated_detail() {
        let long = "x".repeat(500);
        let mut r =
            critic_event_record("critic_override:write_file", "write_file:a.md", "k1", -0.4, &long);
        assert_eq!(r.action_type, "critic_override:write_file");
        assert_eq!(r.eval_modifier, -0.4);
        assert_eq!(r.evidence_len, 200);
        assert!(r.unmet_before[0].starts_with("detail: "));
        assert_eq!(r.unmet_after[0], "action: k1");
        r.seal();
        assert_eq!(r.record_hash.len(), 64);
    }

    #[test]
    fn newlines_in_detail_are_flattened() {
        let r = critic_event_record("critic_gate:forbidden_removal", "s", "k", 0.0, "a\nb");
        assert_eq!(r.unmet_before[0], "detail: a b");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(turn: u32, prev: &str) -> TurnRecord {
        TurnRecord {
            node_id: "n1".into(),
            turn,
            strategy: "read_file:x.rs".into(),
            action_type: "read_file".into(),
            evidence_hash: hash_bytes(b"ev"),
            evidence_len: 2,
            belief_before: 0.5,
            belief_after: 0.7,
            eval_modifier: 0.2,
            unmet_before: vec!["ReadMarkerAcquired".into()],
            unmet_after: vec![],
            provider: None,
            latency_ms: None,
            prev_hash: prev.into(),
            record_hash: String::new(),
        }
    }

    #[test]
    fn chain_roundtrips() {
        let mut a = rec(1, &"0".repeat(64));
        a.seal();
        let mut b = rec(2, &a.record_hash);
        b.seal();
        let body = format!(
            "{}\n{}\n",
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert_eq!(Journal::verify_chain(&body), None);
    }

    #[test]
    fn tamper_breaks_chain() {
        let mut a = rec(1, &"0".repeat(64));
        a.seal();
        let body = serde_json::to_string(&a).unwrap().replace("0.7", "0.9");
        assert_eq!(Journal::verify_chain(&body), Some(0));
    }

    #[test]
    fn v2_hash_covers_metadata_fields() {
        let mut a = rec(1, &"0".repeat(64));
        a.provider = Some("nvidia".into());
        a.latency_ms = Some(42);
        a.seal();
        let base = serde_json::to_string(&a).unwrap();
        assert_eq!(Journal::verify_chain(&base), None);

        let mut b = a.clone();
        b.evidence_len += 1;
        assert_eq!(Journal::verify_chain(&serde_json::to_string(&b).unwrap()), Some(0));

        let mut c = a.clone();
        c.provider = Some("other".into());
        assert_eq!(Journal::verify_chain(&serde_json::to_string(&c).unwrap()), Some(0));

        let mut d = a.clone();
        d.latency_ms = Some(43);
        assert_eq!(Journal::verify_chain(&serde_json::to_string(&d).unwrap()), Some(0));
    }

    #[test]
    fn v2_length_prefix_prevents_boundary_collision() {
        let mut a = rec(1, &"0".repeat(64));
        a.unmet_before = vec!["ab".into(), "c".into()];
        a.seal();

        let mut b = rec(1, &"0".repeat(64));
        b.unmet_before = vec!["a".into(), "bc".into()];
        b.seal();

        assert_ne!(a.record_hash, b.record_hash);
    }

    #[test]
    fn open_rejects_malformed_tail() {
        let p = std::env::temp_dir().join(format!(
            "afx_journal_tail_{}_{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut a = rec(1, &"0".repeat(64));
        a.seal();
        let content = format!("{}\n{{truncated\n", serde_json::to_string(&a).unwrap());
        std::fs::write(&p, content).unwrap();
        let res = Journal::open(&p);
        let _ = std::fs::remove_file(&p);
        assert!(res.is_err());
        assert_eq!(res.err().unwrap().kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn v1_prefix_allowed_but_downgrade_after_v2_rejected() {
        let mut a = rec(1, &"0".repeat(64));
        a.record_hash = a.compute_legacy_v1_hash();
        let mut b = rec(2, &a.record_hash);
        b.seal();
        let mut c = rec(3, &b.record_hash);
        c.record_hash = c.compute_legacy_v1_hash();

        let ok_body = format!(
            "{}\n{}\n",
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert_eq!(Journal::verify_chain(&ok_body), None);

        let bad_body = format!(
            "{}{}\n",
            ok_body,
            serde_json::to_string(&c).unwrap()
        );
        assert_eq!(Journal::verify_chain(&bad_body), Some(2));
    }

    #[test]
    fn j11_strict_monotonic_turn_policy() {
        let dir = std::env::temp_dir().join(format!("nexus_j11_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.jsonl");

        let mut j = Journal::open(&path).unwrap();
        j.append(rec(0, "")).unwrap();
        assert_eq!(j.last_turn(), 1);

        // Explicit nonzero turn > last_turn advances internal counter.
        j.append(rec(5, "")).unwrap();
        assert_eq!(j.last_turn(), 5);

        // Equal or smaller explicit turn is rejected without poisoning.
        assert!(j.append(rec(5, "")).is_err());
        assert!(j.append(rec(3, "")).is_err());
        assert!(!j.is_poisoned());

        // Auto-increment continues from 5 -> 6.
        j.append(rec(0, "")).unwrap();
        assert_eq!(j.last_turn(), 6);

        let body = std::fs::read_to_string(&path).unwrap();
        assert_eq!(Journal::verify_chain(&body), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn j12_injected_io_failures_poison_until_reopen() {
        let cases = [
            ("write", AppendFailPoint::WriteAll, false),
            ("flush", AppendFailPoint::Flush, false),
            ("sync_data", AppendFailPoint::SyncData, false),
            ("sync_parent", AppendFailPoint::SyncParentDir, true),
        ];
        for (name, point, fail_on_create) in cases {
            let dir = std::env::temp_dir().join(format!("nexus_j12_{}_{}", std::process::id(), name));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("journal.jsonl");

            let mut j = Journal::open(&path).unwrap();
            if !fail_on_create {
                j.append(rec(0, "")).unwrap();
            }
            j.fail_next = Some(point);

            let first_err = j.append(rec(0, "")).unwrap_err();
            assert_eq!(first_err.kind(), std::io::ErrorKind::Other, "{name}");
            assert!(j.is_poisoned(), "{name} should poison handle");

            // Subsequent append must refuse with BrokenPipe until reopened.
            let second_err = j.append(rec(0, "")).unwrap_err();
            assert_eq!(second_err.kind(), std::io::ErrorKind::BrokenPipe, "{name}");

            let mut reopened = Journal::open(&path).unwrap();
            assert!(!reopened.is_poisoned(), "{name}");
            let expected_next = reopened.last_turn() + 1;
            reopened.append(rec(0, "")).unwrap();
            assert_eq!(reopened.last_turn(), expected_next, "{name}");
            let body = std::fs::read_to_string(&path).unwrap();
            assert_eq!(Journal::verify_chain(&body), None, "{name}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn j13_first_creation_in_nested_subdir_persists_and_verifies() {
        let base = std::env::temp_dir().join(format!("nexus_j13_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let path = base.join("nested").join("sub").join("journal.jsonl");

        ensure_parent_dir(&path).unwrap();
        let mut j = Journal::open(&path).unwrap();
        j.append(rec(0, "")).unwrap();

        let reopened = Journal::open(&path).unwrap();
        assert_eq!(reopened.last_turn(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn j14_multirecord_v1_tamper_v1_to_v2_append_reopen_and_downgrade_rejection() {
        let dir = std::env::temp_dir().join(format!("nexus_j14_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.jsonl");

        let mut r1 = rec(1, &"0".repeat(64));
        r1.record_hash = r1.compute_legacy_v1_hash();
        let mut r2 = rec(2, &r1.record_hash);
        r2.record_hash = r2.compute_legacy_v1_hash();
        let mut r3 = rec(3, &r2.record_hash);
        r3.record_hash = r3.compute_legacy_v1_hash();

        let v1_body = format!(
            "{}\n{}\n{}\n",
            serde_json::to_string(&r1).unwrap(),
            serde_json::to_string(&r2).unwrap(),
            serde_json::to_string(&r3).unwrap(),
        );
        assert_eq!(Journal::verify_chain(&v1_body), None);

        // Tamper each of records 0, 1, 2
        for idx in 0..3 {
            let mut rows = vec![r1.clone(), r2.clone(), r3.clone()];
            rows[idx].strategy = "tampered".to_string();
            let tampered = rows
                .iter()
                .map(|r| serde_json::to_string(r).unwrap())
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(Journal::verify_chain(&tampered), Some(idx));
        }

        // Write V1 prefix, open, append V2, reopen V2, verify
        std::fs::write(&path, &v1_body).unwrap();
        let mut j = Journal::open(&path).unwrap();
        assert_eq!(j.last_turn(), 3);
        j.append(rec(0, "")).unwrap();
        assert_eq!(j.last_turn(), 4);

        let reopened = Journal::open(&path).unwrap();
        assert_eq!(reopened.last_turn(), 4);
        let full_body = std::fs::read_to_string(&path).unwrap();
        assert_eq!(Journal::verify_chain(&full_body), None);

        // Downgrade after V2 must fail
        let last_v2: TurnRecord = serde_json::from_str(full_body.lines().last().unwrap()).unwrap();
        let mut downgrade = rec(5, &last_v2.record_hash);
        downgrade.record_hash = downgrade.compute_legacy_v1_hash();
        let bad_body = format!("{}{}\n", full_body, serde_json::to_string(&downgrade).unwrap());
        assert_eq!(Journal::verify_chain(&bad_body), Some(4));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn flock_serializes_concurrent_independent_handles() {
        let dir = std::env::temp_dir().join(format!("nexus_flock_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.jsonl");

        // Each thread opens its own independent Journal & lock fd (distinct OFD).
        let mut handles = Vec::new();
        for tid in 0..4u32 {
            let p = path.clone();
            handles.push(std::thread::spawn(move || {
                let mut j = Journal::open(&p).unwrap();
                for i in 0..20u32 {
                    let mut r = rec(0, "");
                    r.node_id = format!("t{tid}_{i}");
                    j.append(r).unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let body = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), 80);
        assert_eq!(Journal::verify_chain(&body), None);
        for (idx, line) in lines.iter().enumerate() {
            let parsed: TurnRecord = serde_json::from_str(line).unwrap();
            assert_eq!(parsed.turn, (idx + 1) as u32);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_truncated_tail_rejected_on_open() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("nexus_trunc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.jsonl");

        let mut j = Journal::open(&path).unwrap();
        j.append(rec(0, "")).unwrap();
        drop(j);

        // Simulate crash mid-line on disk.
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(br#"{"node_id":"partial","turn":2,"#).unwrap();
        f.sync_data().unwrap();
        drop(f);

        let err = match Journal::open(&path) {
            Ok(_) => panic!("expected open to reject truncated tail"),
            Err(e) => e,
        };
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod live_journal_check {
    /// Manual check: JOURNAL_PATH=/root/AthenaFusionX/.nexus_debug/journal.jsonl \
    ///   cargo test -p nexus_runtime_core --lib verify_live_journal -- --ignored --nocapture
    #[test]
    #[ignore]
    fn verify_live_journal() {
        let path = std::env::var("JOURNAL_PATH").expect("set JOURNAL_PATH");
        let body = std::fs::read_to_string(&path).expect("read journal");
        let bad = super::Journal::verify_chain(&body);
        println!("records: {}, first bad index: {:?}", body.lines().count(), bad);
        assert!(bad.is_none(), "hash chain broken at record {:?}", bad);
    }
}
