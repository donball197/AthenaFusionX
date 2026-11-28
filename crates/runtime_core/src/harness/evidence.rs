//! Typed evidence records for task completion verification.
//!
//! Replaces free-form string markers (`[WRITE_OK]`, `[READ_OK]`, etc.)
//! with structured, hashable, timestamped records.

use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Monotonically increasing evidence identifier.
pub type EvidenceId = u64;

/// What kind of event produced this evidence.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EvidenceKind {
    FileRead { path: String },
    FileWritten { path: String },
    CommandExecuted { command: String },
    CommandPassed { pattern: String },
    CommandFailed { pattern: String },
    ConformanceChecked { path: String },
    ConformancePassed { path: String },
    ConformanceFailed { path: String },
    PatchApplied { path: String },
    SearchPerformed { query: String },
    /// Legacy string marker bridge (e.g. `"[WRITE_OK] foo.py"`).
    LegacyMarker { marker: String },
}

/// How fresh an evidence record is relative to the current execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Freshness {
    /// Evidence inherited from a previous plan/session.
    Stale,
    /// Evidence from the current session but earlier in the DAG.
    Current,
    /// Evidence produced in the current cognitive turn.
    Fresh,
}

/// A single typed evidence record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidenceRecord {
    pub id: EvidenceId,
    pub kind: EvidenceKind,
    /// Content hash for deduplication and repetition detection.
    pub content_hash: u64,
    /// Unix timestamp in seconds.
    pub created_at_unix: u64,
    /// Which DAG node produced this (None for system-generated).
    pub source_node: Option<String>,
    /// Short human-readable summary.
    pub summary: String,
    /// Original string marker for legacy bridge compatibility.
    pub raw_marker: String,
    /// Freshness classification.
    pub fresh: Freshness,
}

impl EvidenceRecord {
    /// Create a new evidence record with auto-computed hash and timestamp.
    pub fn new(
        id: EvidenceId,
        kind: EvidenceKind,
        source_node: Option<String>,
        summary: impl Into<String>,
        raw_marker: impl Into<String>,
        fresh: Freshness,
    ) -> Self {
        let summary = summary.into();
        let raw_marker = raw_marker.into();
        let mut hasher = DefaultHasher::new();
        kind.hash(&mut hasher);
        summary.hash(&mut hasher);
        let content_hash = hasher.finish();
        Self {
            id,
            kind,
            content_hash,
            created_at_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            source_node,
            summary,
            raw_marker,
            fresh,
        }
    }

    /// Legacy string representation (backward-compatible).
    pub fn to_legacy_string(&self) -> String {
        self.raw_marker.clone()
    }

    /// Check if this evidence is for a specific file path.
    pub fn targets_path(&self, path: &str) -> bool {
        match &self.kind {
            EvidenceKind::FileRead { path: p }
            | EvidenceKind::FileWritten { path: p }
            | EvidenceKind::ConformanceChecked { path: p }
            | EvidenceKind::ConformancePassed { path: p }
            | EvidenceKind::ConformanceFailed { path: p }
            | EvidenceKind::PatchApplied { path: p } => p == path,
            EvidenceKind::LegacyMarker { marker } => marker.contains(path),
            _ => false,
        }
    }
}

/// Detect if the evidence log shows semantic repetition (import spam, loops).
///
/// Returns `true` when more than `threshold` records share the same content hash.
pub fn detect_repetition(records: &[EvidenceRecord], threshold: usize) -> bool {
    use std::collections::HashMap;
    let mut counts: HashMap<u64, usize> = HashMap::new();
    for r in records {
        *counts.entry(r.content_hash).or_insert(0) += 1;
    }
    counts.values().any(|&c| c > threshold)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_record(id: u64, marker: &str) -> EvidenceRecord {
        EvidenceRecord::new(
            id,
            EvidenceKind::LegacyMarker { marker: marker.to_string() },
            None,
            format!("test {marker}"),
            marker.to_string(),
            Freshness::Fresh,
        )
    }

    #[test]
    fn evidence_hash_is_deterministic() {
        let a = make_record(1, "[WRITE_OK] foo.py");
        let b = make_record(2, "[WRITE_OK] foo.py");
        assert_eq!(a.content_hash, b.content_hash);
    }

    #[test]
    fn different_evidence_has_different_hash() {
        let a = make_record(1, "[WRITE_OK] foo.py");
        let b = make_record(2, "[READ_OK] bar.py");
        assert_ne!(a.content_hash, b.content_hash);
    }

    #[test]
    fn legacy_string_roundtrip() {
        let r = make_record(1, "[PATCH_FUNCTION_OK] main.rs");
        assert_eq!(r.to_legacy_string(), "[PATCH_FUNCTION_OK] main.rs");
    }

    #[test]
    fn targets_path_matches_file_written() {
        let r = EvidenceRecord::new(
            1,
            EvidenceKind::FileWritten { path: "src/main.rs".into() },
            None,
            "wrote main.rs",
            "[WRITE_OK] src/main.rs",
            Freshness::Fresh,
        );
        assert!(r.targets_path("src/main.rs"));
        assert!(!r.targets_path("src/other.rs"));
    }

    #[test]
    fn repetition_detection() {
        let records: Vec<_> = (0..5)
            .map(|i| make_record(i, "import torch, torch.nn as nn"))
            .collect();
        assert!(detect_repetition(&records, 3));

        let unique: Vec<_> = (0..5)
            .map(|i| make_record(i, &format!("[READ_OK] file_{i}.rs")))
            .collect();
        assert!(!detect_repetition(&unique, 3));
    }

    #[test]
    fn freshness_ordering() {
        assert!(Freshness::Stale < Freshness::Current);
        assert!(Freshness::Current < Freshness::Fresh);
    }
}
