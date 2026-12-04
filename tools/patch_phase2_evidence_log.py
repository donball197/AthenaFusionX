#!/usr/bin/env python3
"""Phase 2: Add structured EvidenceEvent + EvidenceLog to epistemic_session.rs.

Additive only:
  - Existing local_evidence: String (or whatever it is) stays.
  - New field: evidence_log: EvidenceLog
  - New helpers for appending / querying typed events.
"""
import shutil, subprocess, sys, time, re

SESSION = "crates/runtime_core/src/cognition/epistemic_session.rs"
CHECK = "cargo +nightly check -p nexus_runtime_core".split()

def find_struct_block(lines, name):
    start = None
    for i, l in enumerate(lines):
        if f"pub struct {name}" in l and "{" in l:
            start = i
            break
        if f"pub struct {name}" in l:
            # multi-line struct header
            for j in range(i, min(i+5, len(lines))):
                if "{" in lines[j]:
                    start = i
                    break
            if start is not None:
                break
    if start is None:
        return None, None
    depth = 0
    for j in range(start, len(lines)):
        depth += lines[j].count("{") - lines[j].count("}")
        if depth == 0 and j > start:
            return start, j
    return None, None

def main():
    src = open(SESSION).read()
    if "struct EvidenceLog" in src or "enum EvidenceEvent" in src:
        print("already patched (EvidenceLog/EvidenceEvent present)")
        return 0

    lines = src.split("\n")
    s_start, s_end = find_struct_block(lines, "EpistemicSession")
    if s_start is None:
        print("EpistemicSession struct not found")
        return 1

    # ── Typed evidence definitions (placed just before EpistemicSession) ──
    evidence_defs = r'''
/// Structured, typed evidence events recorded during an epistemic session.
/// Kept alongside the legacy string bag so callers can migrate incrementally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidenceEvent {
    ReadOk {
        path: String,
        bytes: usize,
    },
    WriteOk {
        path: String,
        bytes: usize,
    },
    ReplaceLinesOk {
        path: String,
        start_line: usize,
        end_line: usize,
    },
    DiffPatchOk {
        path: String,
    },
    ConformanceFailed {
        path: String,
        summary: String,
    },
    PytestResult {
        passed: usize,
        failed: usize,
        /// Short failure summaries (not full logs).
        failures: Vec<String>,
    },
    StrategyProposed {
        strategy: String,
        belief: u32, // stored as belief * 100 for Eq
    },
    PhaseTransition {
        from: String,
        to: String,
    },
    Other {
        kind: String,
        detail: String,
    },
}

#[derive(Debug, Clone, Default)]
pub struct EvidenceLog {
    pub events: Vec<EvidenceEvent>,
}

impl EvidenceLog {
    pub fn new() -> Self {
        Self { events: Vec::new() }
    }

    pub fn push(&mut self, event: EvidenceEvent) {
        self.events.push(event);
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// True if any ReadOk exists for the given path.
    pub fn has_read(&self, path: &str) -> bool {
        self.events.iter().any(|e| matches!(
            e,
            EvidenceEvent::ReadOk { path: p, .. } if p == path
        ))
    }

    /// True if any successful write/replace/diff exists for the path.
    pub fn has_write(&self, path: &str) -> bool {
        self.events.iter().any(|e| match e {
            EvidenceEvent::WriteOk { path: p, .. }
            | EvidenceEvent::ReplaceLinesOk { path: p, .. }
            | EvidenceEvent::DiffPatchOk { path: p } => p == path,
            _ => false,
        })
    }

    /// Most recent PytestResult, if any.
    pub fn last_pytest(&self) -> Option<&EvidenceEvent> {
        self.events.iter().rev().find(|e| matches!(e, EvidenceEvent::PytestResult { .. }))
    }

    /// Most recent ConformanceFailed for a path (or any path if None).
    pub fn last_conformance_failure(&self, path: Option<&str>) -> Option<&EvidenceEvent> {
        self.events.iter().rev().find(|e| match e {
            EvidenceEvent::ConformanceFailed { path: p, .. } => {
                path.map(|want| p == want).unwrap_or(true)
            }
            _ => false,
        })
    }

    /// Count of repair-style mutations (replace / diff) since the last pytest result.
    pub fn repair_mutations_since_last_pytest(&self) -> usize {
        let mut count = 0usize;
        for e in self.events.iter().rev() {
            match e {
                EvidenceEvent::PytestResult { .. } => break,
                EvidenceEvent::ReplaceLinesOk { .. }
                | EvidenceEvent::DiffPatchOk { .. }
                | EvidenceEvent::WriteOk { .. } => count += 1,
                _ => {}
            }
        }
        count
    }
}
'''.strip("\n")

    # ── Insert the new field into EpistemicSession ──
    field_line = "    pub evidence_log: EvidenceLog,"

    # Find a good insertion point: after the last existing field we know about,
    # or just before the closing brace.
    last_field = s_end - 1
    while last_field > s_start and lines[last_field].strip() in ("", "}"):
        last_field -= 1

    # Prefer to sit next to the Phase-1 fields if they exist.
    insert_at = last_field + 1
    for i in range(s_start, s_end):
        if "last_conformance_result" in lines[i] or "repair_attempt_count" in lines[i]:
            insert_at = i + 1

    result_lines = (
        lines[:s_start]
        + evidence_defs.split("\n")
        + ["", ""]
        + lines[s_start:insert_at]
        + [field_line]
        + lines[insert_at:]
    )

    bak = f"{SESSION}.bak.{int(time.time())}"
    shutil.copy(SESSION, bak)
    open(SESSION, "w").write("\n".join(result_lines))
    print(f"added EvidenceEvent + EvidenceLog + evidence_log field")
    print(f"backup at {bak}")
    print(f"running: {' '.join(CHECK)}")

    r = subprocess.run(CHECK, capture_output=True, text=True)
    if r.returncode != 0:
        print(r.stderr[-3000:] if r.stderr else r.stdout[-3000:])
        shutil.copy(bak, SESSION)
        print("cargo check FAILED; reverted")
        return 2
    print("cargo check OK")
    return 0

sys.exit(main())
