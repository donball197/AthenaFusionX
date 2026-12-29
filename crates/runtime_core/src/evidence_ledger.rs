//! Single owner of marker parsing, read-body stripping, and derived facts.
//!
//! Authenticity contract:
//! - In production, `executor.rs` neutralizes marker lookalikes in all
//!   untrusted tool outputs (`READ_OK`, `READ_CHUNK_OK`, `READ_FUNCTION_OK`,
//!   `CMD_OK` command/stdout/stderr, search snippets, scraped pages, `HALT`
//!   reasoning) via `evidence_markers::defang_markers` (`U+2060` prefix).
//! - As defense in depth (and for raw unit-test strings), `parse_scoped`
//!   strips `FULL FILE CONTENT:` / `CONTENT:` bodies via
//!   `strip_read_bodies_for_markers`, and `ParseScope::OwnOnly` additionally
//!   drops inherited `[DAG LINEAGE INHERITED EVIDENCE ...]` blocks via
//!   `evidence_markers::own_evidence`. (Un-defanged `CMD_OK` `STDOUT:` text
//!   is not body-stripped, matching existing gate behavior.)

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Controls whether inherited DAG-lineage blocks are included when parsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseScope {
    /// Strip `[READ_OK]`/`[READ_CHUNK_OK]` file bodies, keep inherited lineage.
    All,
    /// Also drop `[DAG LINEAGE INHERITED EVIDENCE ...]` blocks via
    /// `evidence_markers::own_evidence` (required for own-mutation/write gates).
    OwnOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PatchKind {
    DiffPatch,
    ReplaceLines,
    PatchFunction,
    PatchIdempotent,
    AtomicPatch,
    GenericPatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HaltRejectKind {
    Mission,
    SummaryMismatch,
    Report,
    Symbols,
    VerifyRead,
    AutoReject,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlSignal {
    Proposition,
    ContractFirstForced,
    Cortex,
    JournalPersistFailed,
    CmdHash,
    ConformanceEditNote,
    WriteAccepted,
    WriteTruncation,
    WriteTruncationTerminal,
    DiffPatchRejected,
    ReplaceLinesRejected,
    VerifyReadPending,
    AutoVerifyRead,
    VerifyOk,
    VerifyFail,
    VerifyCmdPhase,
    AstTargetStalled,
    AstUnaddressablePivoted,
    Action,
    CoderRecovery,
    Tool,
    HaltPreGateHint,
    Fusion,
    CriticVetoAction,
    CriticRepeatVeto,
    InternalCriticVeto,
    CriticFactOverride,
    CriticSelfConsistent,
    CriticBatchFiltered,
    Critic,
    PriorConformanceFailed,
    ConformanceProgress,
    ConformanceProgressStep,
    ConformanceFileSlice,
    EndConformanceFileSlice,
    ConformanceGate,
    Timing,
    StuckForcedReread,
    StuckHaltInjected,
    StuckNode,
    Retry,
    Query,
    ActionGateBlocked,
    ActionTranslationRejected,
    ActionError,
    Verifier,
    RollbackUnverified,
    RollbackVerified,
    RevertFailed,
    CompileRevertFailed,
    NegativeConfidenceRevertFailed,
    ReconRequested,
    PriorParseFault,
    PathDoesNotExist,
    Command,
    TestOk,
    RunTestsOk,
    PytestPassed,
    PythonTestPassed,
    TestFailed,
    TestRejected,
    SearchMemoryEmpty,
    ReadOnlyViolation,
    NonMutationViolation,
    PatchMutationVerified,
    PatchMutationCheck,
    PatchPhaseForced,
    PatchPayloadRejected,
    PatchCommentOnlyNoop,
    EpistemicEscalationFailed,
    DigestEscalation,
    CurrentFileState,
    CompileFailBudgetExhausted,
    CompileFailDetail,
    CompileFailAction,
    CompilerFault,
    CompilerFaultRetry,
    CompilerFaultBudgetExhausted,
    Coder,
    WriteRewriteRequired,
    WriteRejectedTerminal,
    WriteRejectedExisting,
    WriteFileTarget,
    WriteFileContent,
    WriteConformanceTerminal,
    TracebackSource,
    EndTracebackSource,
    Timeout,
    SnapshotBlocked,
    RefusalHaltEmitted,
    Prompt,
    MirrorDelegationRequested,
    MirrorDelegationConsumed,
    Mirror,
    MeshRouting,
    Logic,
    LocalExec,
    InheritedEvidenceBodyCapped,
    InheritedEvidenceBodyOmitted,
    HypothesisFloorRestored,
    HighFitnessPattern,
    Evidence,
    Error,
    CompilerErrorCode,
    Directive,
    DeadlockPivot,
    Conductor,
    CacheHit,
    VerifiedSuccessLesson,
    ReflectionLesson,
    ToolCallExtractErr,
    SubgoalComplete,
    SubgoalBudgetExhausted,
    SequentialHashChain,
    HashChain,
    SearchOk,
    ScrapeUrl,
    ScrapeOk,
    Scope,
    Scheduler,
    ReadFileTarget,
    ReadFile,
    ReadChunkEof,
    ParseLoop,
    Objective,
    NegativeConstraint,
    LockedFunctionSource,
    Host,
    Grounding,
    Granularity,
    Governance,
    Extract,
    ExecuteCommand,
    Example,
    Event,
    Evaluation,
    EmptyContent,
    CodeShiftAlert,
    CitationGuard,
    Path,
    DagLineageStart,
    DagLineageComplete,
    ContentTruncated,
    AntiLoop,
    ActionFailed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EvidenceEvent {
    // ── Physical reads / searches / commands ──────────────────────────
    ReadOk {
        path: String,
    },
    ReadChunkOk {
        path: String,
    },
    ReadFunctionOk {
        path: String,
        function_name: String,
    },
    SearchCodeOk {
        path: String,
        query: String,
    },
    SearchCheckedOk {
        raw: String,
    },
    SearchMemoryOk {
        raw: String,
    },
    CmdOk {
        command: String,
    },
    CmdFailed {
        raw: String,
    },

    // ── Physical mutations / no-ops ───────────────────────────────────
    WriteOk {
        path: String,
    },
    WriteNoop {
        path: String,
    },
    PatchOk {
        kind: PatchKind,
        path: Option<String>,
        function_name: Option<String>,
    },

    // ── Compiler / conformance / critic / verifier control ────────────
    CompileOk {
        raw: String,
    },
    CompileFail {
        raw: String,
    },
    MutationReverted {
        raw: String,
    },
    WriteConformanceFailed {
        raw: String,
    },
    ConformancePassed {
        raw: String,
    },
    CriticVeto {
        reason: String,
        /// True when the veto objected only to halting prematurely / halt
        /// reasoning, without rejecting the written artifact.
        halt_reasoning_only: bool,
        /// True when the veto explicitly tells the node to proceed to halt.
        demands_halt: bool,
    },
    HaltRejected {
        kind: HaltRejectKind,
        detail: String,
    },
    LoopVeto {
        raw: String,
    },
    StrategyViolation {
        raw: String,
    },
    ParseFault {
        tag: String,
        raw: String,
    },
    Halt {
        deterministic_contract_satisfied: bool,
        raw: String,
    },
    NodePhase {
        message: String,
    },

    // ── Recognized non-gate / auxiliary markers ───────────────────────
    Signal {
        signal: ControlSignal,
        raw: String,
    },
    Other,
}

impl EvidenceEvent {
    /// True for the four standard single-file mutation markers used by
    /// `artifact_vetoed_after_last_write` and `critic_vetoed_halt_reasoning_only`
    /// (`[WRITE_OK]`, `[DIFF_PATCH_OK]`, `[REPLACE_LINES_OK]`, `[PATCH_FUNCTION_OK]`).
    /// Excludes `AtomicPatch`, `PatchIdempotent`, `GenericPatch`, and `WriteNoop`.
    pub fn is_standard_mutation(&self) -> bool {
        matches!(
            self,
            Self::WriteOk { .. }
                | Self::PatchOk {
                    kind: PatchKind::DiffPatch | PatchKind::ReplaceLines | PatchKind::PatchFunction,
                    ..
                }
        )
    }

    pub fn is_any_mutation(&self) -> bool {
        self.is_standard_mutation()
            || matches!(
                self,
                Self::PatchOk { kind: PatchKind::AtomicPatch | PatchKind::GenericPatch, .. }
            )
    }

    pub fn is_recon(&self) -> bool {
        matches!(
            self,
            Self::ReadOk { .. }
                | Self::ReadChunkOk { .. }
                | Self::ReadFunctionOk { .. }
                | Self::SearchCodeOk { .. }
                | Self::SearchCheckedOk { .. }
                | Self::CmdOk { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceRecord {
    pub event: EvidenceEvent,
    pub header: String,
    pub body: Vec<String>,
}

impl EvidenceRecord {
    pub fn tag(&self) -> Option<&str> {
        let t = self.header.trim_start();
        t.strip_prefix('[').and_then(|s| s.split_once(']').map(|(tag, _)| tag))
    }

    pub fn rest(&self) -> &str {
        let t = self.header.trim_start();
        t.strip_prefix('[')
            .and_then(|s| s.split_once(']').map(|(_, after)| after.trim()))
            .unwrap_or("")
    }

    pub fn render(&self, out: &mut String) {
        if !self.header.is_empty() {
            out.push_str(&self.header);
            out.push('\n');
        }
        for line in &self.body {
            out.push_str(line);
            out.push('\n');
        }
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        self.render(&mut out);
        out
    }

    pub fn is_lineage_keep(&self) -> bool {
        matches!(
            &self.event,
            EvidenceEvent::ReadOk { .. }
                | EvidenceEvent::ReadChunkOk { .. }
                | EvidenceEvent::SearchCodeOk { .. }
                | EvidenceEvent::CmdOk { .. }
                | EvidenceEvent::WriteOk { .. }
                | EvidenceEvent::WriteNoop { .. }
                | EvidenceEvent::PatchOk {
                    kind: PatchKind::PatchFunction
                        | PatchKind::PatchIdempotent
                        | PatchKind::DiffPatch
                        | PatchKind::ReplaceLines,
                    ..
                }
        )
    }

    pub fn is_stale_conformance_artifact(&self) -> bool {
        matches!(
            &self.event,
            EvidenceEvent::WriteConformanceFailed { .. }
                | EvidenceEvent::ParseFault { .. }
                | EvidenceEvent::Signal {
                    signal: ControlSignal::PriorConformanceFailed
                        | ControlSignal::ConformanceProgress
                        | ControlSignal::ConformanceFileSlice
                        | ControlSignal::PriorParseFault
                        | ControlSignal::ConformanceEditNote
                        | ControlSignal::AstTargetStalled,
                    ..
                }
        ) || self.tag().is_some_and(|t| {
            t.starts_with("CONF_STATE_REASON:") || t.starts_with("CONF_STATE_HASH:")
        })
    }

    pub fn command_status_and_output(&self) -> (Option<String>, Vec<String>) {
        let mut status = None;
        let mut out = Vec::new();
        let mut in_stream = false;
        for raw in &self.body {
            let t = raw.trim();
            if matches!(
                parse_line(t),
                EvidenceEvent::Signal {
                    signal: ControlSignal::CmdHash | ControlSignal::ActionFailed,
                    ..
                }
            ) {
                continue;
            }
            if let Some(s) = t.strip_prefix("Status:") {
                let st = s.trim();
                if !st.is_empty() {
                    status = Some(st.to_string());
                }
            } else if t == "STDOUT:" || t == "STDERR:" {
                in_stream = true;
            } else if in_stream && !t.is_empty() {
                out.push(t.to_string());
            }
        }
        (status, out)
    }
}

pub fn render_records(records: &[EvidenceRecord]) -> String {
    let mut out = String::new();
    for rec in records {
        rec.render(&mut out);
    }
    out
}

pub fn is_bracket_marker(trimmed_start: &str) -> bool {
    let Some(inner) =
        trimmed_start.strip_prefix('[').and_then(|s| s.split_once(']').map(|(tag, _)| tag))
    else {
        return false;
    };
    inner.len() >= 3
        && inner.bytes().any(|b| b.is_ascii_uppercase())
        && inner.bytes().all(|b| {
            b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'_' | b' ' | b'-' | b':')
        })
}

fn is_attached_submarker(parent: &EvidenceRecord, ev: &EvidenceEvent) -> bool {
    match (&parent.event, ev) {
        (
            EvidenceEvent::CmdOk { .. } | EvidenceEvent::CmdFailed { .. },
            EvidenceEvent::Signal {
                signal: ControlSignal::CmdHash | ControlSignal::ActionFailed,
                ..
            },
        ) => true,
        (
            _,
            EvidenceEvent::Signal {
                signal:
                    ControlSignal::InheritedEvidenceBodyCapped
                    | ControlSignal::InheritedEvidenceBodyOmitted,
                ..
            },
        ) if parent.is_lineage_keep() => true,
        _ => false,
    }
}

pub fn parse_records(evidence: &str) -> Vec<EvidenceRecord> {
    let mut records: Vec<EvidenceRecord> = Vec::new();
    let mut cur: Option<EvidenceRecord> = None;
    let mut in_conformance_slice = false;

    for line in evidence.lines() {
        let t = line.trim_start();
        if in_conformance_slice {
            if let Some(c) = cur.as_mut() {
                c.body.push(line.to_string());
            }
            if line.trim() == crate::evidence_markers::tag::END_CONFORMANCE_FILE_SLICE {
                if let Some(c) = cur.take() {
                    records.push(c);
                }
                in_conformance_slice = false;
            }
            continue;
        }

        let ev = parse_line(t);
        if matches!(
            ev,
            EvidenceEvent::Signal { signal: ControlSignal::ConformanceFileSlice, .. }
        ) {
            if let Some(c) = cur.take() {
                records.push(c);
            }
            cur = Some(EvidenceRecord {
                event: ev,
                header: line.to_string(),
                body: Vec::new(),
            });
            in_conformance_slice = true;
            continue;
        }

        let attached = cur.as_ref().is_some_and(|parent| is_attached_submarker(parent, &ev));
        if !attached && (!matches!(ev, EvidenceEvent::Other) || is_bracket_marker(t)) {
            if let Some(c) = cur.take() {
                records.push(c);
            }
            cur = Some(EvidenceRecord {
                event: ev,
                header: line.to_string(),
                body: Vec::new(),
            });
        } else if let Some(c) = cur.as_mut() {
            c.body.push(line.to_string());
        } else {
            cur = Some(EvidenceRecord {
                event: EvidenceEvent::Other,
                header: String::new(),
                body: vec![line.to_string()],
            });
        }
    }

    if let Some(c) = cur.take() {
        records.push(c);
    }
    records
}

pub fn parse_records_scoped(evidence: &str, scope: ParseScope) -> Vec<EvidenceRecord> {
    match scope {
        ParseScope::All => parse_records(evidence),
        ParseScope::OwnOnly => parse_records(&crate::evidence_markers::own_evidence(evidence)),
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Facts {
    pub has_any_read: bool,
    pub has_any_recon: bool,
    pub has_any_mutation: bool,

    /// Last `[WRITE_OK]` / `[DIFF_PATCH_OK]` / `[REPLACE_LINES_OK]` /
    /// `[PATCH_FUNCTION_OK]` event index.
    pub last_standard_mutation: Option<usize>,
    /// Last mutating event index including `[ATOMIC_PATCH_OK]`.
    pub last_any_mutation: Option<usize>,
    pub last_target_write_ok: Option<usize>,

    pub last_critic_veto: Option<usize>,
    pub last_critic_veto_halt_only: bool,
    pub last_critic_veto_demands_halt: bool,

    /// Any `[HALT_REJECTED*]` or `[AUTO_HALT_REJECT]`.
    pub last_halt_reject: Option<usize>,
    pub last_halt_reject_kind: Option<HaltRejectKind>,
    pub last_mission_verify_reject: Option<usize>,
    pub mission_verify_failed_after_last_write: bool,

    /// Last rejection considered by `artifact_vetoed_after_last_write`:
    /// `[CRITIC_VETO]` (when not halt-reasoning-only), `[HALT_REJECTED]`,
    /// or `[HALT_REJECTED_SUMMARY_MISMATCH]`.
    pub last_artifact_reject: Option<usize>,
    pub rejected_after_last_write: bool,

    /// Number of `[WRITE_OK]` cycles to `target` separated by a veto,
    /// halt rejection (`[HALT_REJECTED*`), or `[WRITE_CONFORMANCE_FAILED]`.
    pub target_rewrite_cycles: usize,
    pub rewrite_available: bool,

    pub last_conformance_failed: Option<usize>,
    pub last_conformance_passed: Option<usize>,
    pub has_conformance_failed: bool,
    pub conformance_currently_failed: bool,

    pub strategy_violations_since_progress: usize,
    pub vetoes_since_progress: usize,
    pub conformance_fails_since_recovery: usize,
    pub coder_recovery_count: usize,

    pub last_loop_veto: Option<usize>,
    pub has_deterministic_halt: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct EvidenceLedger {
    events: Vec<EvidenceEvent>,
    last_write: HashMap<String, usize>,
    last_critic_veto: Option<usize>,
    last_halt_reject: Option<usize>,
}

impl EvidenceLedger {
    pub fn from_evidence(evidence: &str) -> Self {
        Self::from_events(parse(evidence))
    }

    pub fn from_evidence_scoped(evidence: &str, scope: ParseScope) -> Self {
        Self::from_events(parse_scoped(evidence, scope))
    }

    pub fn from_events(events: Vec<EvidenceEvent>) -> Self {
        let mut ledger = Self {
            events,
            last_write: HashMap::new(),
            last_critic_veto: None,
            last_halt_reject: None,
        };
        for (idx, ev) in ledger.events.iter().enumerate() {
            match ev {
                EvidenceEvent::WriteOk { path } if !path.is_empty() => {
                    ledger.last_write.insert(path.clone(), idx);
                }
                EvidenceEvent::CriticVeto { .. } => {
                    ledger.last_critic_veto = Some(idx);
                }
                EvidenceEvent::HaltRejected { .. } => {
                    ledger.last_halt_reject = Some(idx);
                }
                _ => {}
            }
        }
        ledger
    }

    pub fn events(&self) -> &[EvidenceEvent] {
        &self.events
    }

    pub fn last_write_for(&self, path: &str) -> Option<usize> {
        self.last_write.get(path).copied()
    }

    pub fn last_critic_veto(&self) -> Option<usize> {
        self.last_critic_veto
    }

    pub fn last_halt_reject(&self) -> Option<usize> {
        self.last_halt_reject
    }

    pub fn facts(&self, target: Option<&str>) -> Facts {
        derive_facts(&self.events, target)
    }

    pub fn conformance_passed_clean(&self) -> bool {
        let Some(pass_idx) = self
            .events
            .iter()
            .rposition(|ev| matches!(ev, EvidenceEvent::ConformancePassed { .. }))
        else {
            return false;
        };
        let fail_after = self
            .events
            .iter()
            .rposition(|ev| matches!(ev, EvidenceEvent::WriteConformanceFailed { .. }))
            .is_some_and(|f| f > pass_idx);
        let mutation_after = self
            .events
            .iter()
            .rposition(|ev| ev.is_standard_mutation())
            .is_some_and(|m| m > pass_idx);
        !fail_after && !mutation_after
    }

    pub fn ran_pytest(&self) -> bool {
        self.events.iter().any(|ev| {
            matches!(
                ev,
                EvidenceEvent::Signal {
                    signal: ControlSignal::PytestPassed | ControlSignal::PythonTestPassed,
                    ..
                }
            )
        })
    }

    pub fn halt_pre_gate_rejections(&self) -> usize {
        self.events
            .iter()
            .filter(|ev| {
                matches!(
                    ev,
                    EvidenceEvent::HaltRejected {
                        kind: HaltRejectKind::Report
                            | HaltRejectKind::Symbols
                            | HaltRejectKind::Mission
                            | HaltRejectKind::Other,
                        ..
                    }
                )
            })
            .count()
    }
}

/// Authoritative read-body stripper shared by `cortical::util` and
/// `cortical_loop::recovery_gates`. Drops `FULL FILE CONTENT:` / `CONTENT:`
/// bodies until the next top-level action/evidence marker.
pub fn strip_read_bodies_for_markers(evidence: &str) -> String {
    let mut out = String::with_capacity(evidence.len());
    let mut in_read_body = false;
    for line in evidence.lines() {
        let t = line.trim_start();
        if in_read_body {
            if t.starts_with(crate::evidence_markers::tag::PROPOSITION)
                || t.starts_with(crate::evidence_markers::tag::CONTENT_TRUNCATED_PREFIX)
                || t.starts_with(crate::evidence_markers::tag::READ_OK)
                || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
                || t.starts_with(crate::evidence_markers::tag::WRITE_OK)
                || t.starts_with(crate::evidence_markers::tag::WRITE_NOOP)
                || t.starts_with(crate::evidence_markers::tag::WRITE_ACCEPTED)
                || t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK)
                || t.starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK)
                || t.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                || t.starts_with(crate::evidence_markers::tag::CMD_OK)
                || t.starts_with(crate::evidence_markers::tag::HALT)
                || t.starts_with(crate::evidence_markers::tag::HALT_REJECTED_PREFIX)
                || t.starts_with(crate::evidence_markers::tag::DAG_LINEAGE_PREFIX)
                || t.starts_with(crate::evidence_markers::tag::AUTO_VERIFY_READ)
                || t.starts_with(crate::evidence_markers::tag::NODE_PHASE)
            {
                in_read_body = false;
            } else {
                continue;
            }
        }
        if t.starts_with("FULL FILE CONTENT:") || t == "CONTENT:" {
            in_read_body = true;
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

pub fn parse(evidence: &str) -> Vec<EvidenceEvent> {
    parse_scoped(evidence, ParseScope::All)
}

pub fn parse_scoped(evidence: &str, scope: ParseScope) -> Vec<EvidenceEvent> {
    let scoped = match scope {
        ParseScope::All => std::borrow::Cow::Borrowed(evidence),
        ParseScope::OwnOnly => crate::evidence_markers::own_evidence(evidence),
    };
    let cleaned = strip_read_bodies_for_markers(&scoped);
    cleaned.lines().map(str::trim_start).map(parse_line).collect()
}

pub fn derive_facts(events: &[EvidenceEvent], target: Option<&str>) -> Facts {
    let mut f = Facts::default();
    let target_norm = target.map(str::trim).filter(|s| !s.is_empty());
    let mut awaiting_target_write = true;

    for (idx, ev) in events.iter().enumerate() {
        apply_event_to_facts(&mut f, idx, ev, target_norm, &mut awaiting_target_write);
    }

    derive_post_scan_flags(&mut f, target_norm);
    derive_recent_counters(&mut f, events);
    f
}

fn apply_event_to_facts(
    f: &mut Facts,
    idx: usize,
    ev: &EvidenceEvent,
    target_norm: Option<&str>,
    awaiting_target_write: &mut bool,
) {
    match ev {
        EvidenceEvent::ReadOk { .. }
        | EvidenceEvent::ReadChunkOk { .. }
        | EvidenceEvent::ReadFunctionOk { .. } => {
            f.has_any_read = true;
            f.has_any_recon = true;
        }
        EvidenceEvent::SearchCodeOk { .. }
        | EvidenceEvent::SearchCheckedOk { .. }
        | EvidenceEvent::CmdOk { .. } => {
            f.has_any_recon = true;
        }
        EvidenceEvent::WriteOk { path } => {
            f.has_any_mutation = true;
            f.last_standard_mutation = Some(idx);
            f.last_any_mutation = Some(idx);
            if target_norm.is_some_and(|t| paths_match_for_gate(path, t)) {
                f.last_target_write_ok = Some(idx);
                if *awaiting_target_write {
                    f.target_rewrite_cycles += 1;
                    *awaiting_target_write = false;
                }
            }
        }
        EvidenceEvent::PatchOk { kind, .. } => match kind {
            PatchKind::DiffPatch | PatchKind::ReplaceLines | PatchKind::PatchFunction => {
                f.has_any_mutation = true;
                f.last_standard_mutation = Some(idx);
                f.last_any_mutation = Some(idx);
            }
            PatchKind::AtomicPatch | PatchKind::GenericPatch => {
                f.has_any_mutation = true;
                f.last_any_mutation = Some(idx);
            }
            PatchKind::PatchIdempotent => {}
        },
        EvidenceEvent::WriteConformanceFailed { .. } => {
            f.last_conformance_failed = Some(idx);
            *awaiting_target_write = true;
        }
        EvidenceEvent::ConformancePassed { .. } => {
            f.last_conformance_passed = Some(idx);
        }
        EvidenceEvent::CriticVeto { halt_reasoning_only, demands_halt, .. } => {
            f.last_critic_veto = Some(idx);
            f.last_critic_veto_halt_only = *halt_reasoning_only;
            f.last_critic_veto_demands_halt = *demands_halt;
            if !*halt_reasoning_only {
                f.last_artifact_reject = Some(idx);
            }
            *awaiting_target_write = true;
        }
        EvidenceEvent::HaltRejected { kind, detail } => {
            let lower = detail.to_ascii_lowercase();
            let halt_text_only = *kind == HaltRejectKind::SummaryMismatch
                && (lower.contains("rewrite the halt text")
                    || lower.contains("do not modify files")
                    || lower.contains("do not modify or rewrite files"));
            f.last_halt_reject = Some(idx);
            f.last_halt_reject_kind = Some(*kind);
            if *kind == HaltRejectKind::Mission {
                f.last_mission_verify_reject = Some(idx);
            }
            if !halt_text_only
                && matches!(
                    kind,
                    HaltRejectKind::Mission | HaltRejectKind::SummaryMismatch | HaltRejectKind::Other
                )
            {
                f.last_artifact_reject = Some(idx);
            }
            if !halt_text_only && *kind != HaltRejectKind::AutoReject {
                *awaiting_target_write = true;
            }
        }
        EvidenceEvent::LoopVeto { .. } => {
            f.last_loop_veto = Some(idx);
        }
        EvidenceEvent::Halt { deterministic_contract_satisfied, .. } => {
            if *deterministic_contract_satisfied {
                f.has_deterministic_halt = true;
            }
        }
        EvidenceEvent::Signal { signal: ControlSignal::CoderRecovery, .. } => {
            f.coder_recovery_count += 1;
        }
        _ => {}
    }
}

fn derive_post_scan_flags(f: &mut Facts, target_norm: Option<&str>) {
    let halt_only_veto_active = matches!(
        (f.last_standard_mutation, f.last_critic_veto),
        (Some(w), Some(v)) if v > w && f.last_critic_veto_halt_only
    );
    f.rejected_after_last_write = !halt_only_veto_active
        && matches!(
            (f.last_standard_mutation, f.last_artifact_reject),
            (Some(w), Some(r)) if r > w
        );
    f.mission_verify_failed_after_last_write =
        match (f.last_standard_mutation, f.last_mission_verify_reject) {
            (Some(w), Some(m)) => m > w,
            (None, Some(_)) => true,
            _ => false,
        };
    f.rewrite_available = target_norm.is_some() && f.target_rewrite_cycles < 3;
    f.has_conformance_failed = f.last_conformance_failed.is_some();
    f.conformance_currently_failed = match (f.last_conformance_failed, f.last_conformance_passed) {
        (Some(fail), Some(pass)) => fail > pass,
        (Some(_), None) => true,
        _ => false,
    };
}

fn derive_recent_counters(f: &mut Facts, events: &[EvidenceEvent]) {
    let last_progress_idx = events
        .iter()
        .rposition(|ev| {
            ev.is_standard_mutation()
                || matches!(
                    ev,
                    EvidenceEvent::CmdOk { .. }
                        | EvidenceEvent::WriteConformanceFailed { .. }
                        | EvidenceEvent::Signal {
                            signal: ControlSignal::CoderRecovery
                                | ControlSignal::ConformanceEditNote,
                            ..
                        }
                )
        })
        .unwrap_or(0);
    for ev in &events[last_progress_idx..] {
        match ev {
            EvidenceEvent::StrategyViolation { .. } => f.strategy_violations_since_progress += 1,
            EvidenceEvent::CriticVeto { .. }
            | EvidenceEvent::LoopVeto { .. }
            | EvidenceEvent::Signal {
                signal:
                    ControlSignal::CriticRepeatVeto
                    | ControlSignal::AntiLoop
                    | ControlSignal::ReplaceLinesRejected
                    | ControlSignal::DiffPatchRejected,
                ..
            } => f.vetoes_since_progress += 1,
            _ => {}
        }
    }

    let last_recovery_reset = events
        .iter()
        .rposition(|ev| {
            matches!(
                ev,
                EvidenceEvent::ConformancePassed { .. }
                    | EvidenceEvent::Signal {
                        signal: ControlSignal::CoderRecovery
                            | ControlSignal::ConformanceProgressStep,
                        ..
                    }
            )
        })
        .map(|idx| idx + 1)
        .unwrap_or(0);
    for ev in &events[last_recovery_reset..] {
        if matches!(
            ev,
            EvidenceEvent::WriteConformanceFailed { .. }
                | EvidenceEvent::Signal { signal: ControlSignal::PriorConformanceFailed, .. }
        ) {
            f.conformance_fails_since_recovery += 1;
        }
    }
}

fn paths_match_for_gate(recorded: &str, target: &str) -> bool {
    crate::evidence_paths::paths_equivalent(recorded, target)
}

fn parse_line(t: &str) -> EvidenceEvent {
    if let Some(rest) = t.strip_prefix(">> [WRITE CONFORMANCE] [WRITE_CONFORMANCE_FAILED]") {
        return EvidenceEvent::WriteConformanceFailed { raw: rest.trim().to_string() };
    }
    if !t.starts_with('[') {
        return EvidenceEvent::Other;
    }
    let Some(close) = t.find(']') else {
        return EvidenceEvent::Other;
    };
    let tag = &t[1..close];
    let rest = t[close + 1..].trim();

    if tag.starts_with("DAG LINEAGE INHERITED EVIDENCE") {
        return sig(ControlSignal::DagLineageStart, t);
    }
    if tag.starts_with("DAG LINEAGE COMPLETE") {
        return sig(ControlSignal::DagLineageComplete, t);
    }
    if tag.starts_with("CONTENT TRUNCATED") {
        return sig(ControlSignal::ContentTruncated, t);
    }
    if tag.starts_with("PARSE_FAULT_HASH") {
        return EvidenceEvent::ParseFault { tag: tag.to_string(), raw: t.to_string() };
    }

    if let Some(ev) = parse_read_search_cmd_event(tag, rest)
        .or_else(|| parse_write_patch_event(tag, rest))
        .or_else(|| parse_gate_and_lifecycle_event(tag, rest))
    {
        return ev;
    }

    if let Some(signal) =
        parse_loop_control_signal(tag).or_else(|| parse_runtime_control_signal(tag))
    {
        return sig(signal, t);
    }

    EvidenceEvent::Other
}

fn parse_read_search_cmd_event(tag: &str, rest: &str) -> Option<EvidenceEvent> {
    let ev = match tag {
        "READ_OK" => EvidenceEvent::ReadOk { path: rest.to_string() },
        "READ_CHUNK_OK" => {
            let path = rest
                .strip_prefix("File:")
                .and_then(|r| r.split(" | ").next())
                .unwrap_or(rest)
                .trim()
                .to_string();
            EvidenceEvent::ReadChunkOk { path }
        }
        "READ_FUNCTION_OK" => {
            let (path, fn_name) = rest
                .rsplit_once(':')
                .map(|(p, f)| (p.trim().to_string(), f.trim().to_string()))
                .unwrap_or_else(|| (rest.to_string(), String::new()));
            EvidenceEvent::ReadFunctionOk { path, function_name: fn_name }
        }
        "SEARCH_CODE_OK" => {
            let (path, query) = rest
                .split_once("| Query:")
                .map(|(p, q)| {
                    (
                        p.trim().strip_prefix("Path:").unwrap_or(p).trim().to_string(),
                        q.trim().trim_matches(|c| c == '\'' || c == '"' || c == '`').to_string(),
                    )
                })
                .unwrap_or_else(|| (String::new(), rest.to_string()));
            EvidenceEvent::SearchCodeOk { path, query }
        }
        "SEARCH_CHECKED_OK" => EvidenceEvent::SearchCheckedOk { raw: rest.to_string() },
        "SEARCH_MEMORY_OK" => EvidenceEvent::SearchMemoryOk { raw: rest.to_string() },
        "CMD_OK" => {
            let cmd = rest.strip_prefix("Command:").unwrap_or(rest).trim().to_string();
            EvidenceEvent::CmdOk { command: cmd }
        }
        "CMD_ERR" | "CMD_ERROR" => EvidenceEvent::CmdFailed { raw: rest.to_string() },
        _ => return None,
    };
    Some(ev)
}

fn parse_write_patch_event(tag: &str, rest: &str) -> Option<EvidenceEvent> {
    let ev = match tag {
        "WRITE_OK" => EvidenceEvent::WriteOk { path: extract_write_path(rest) },
        "WRITE_NOOP" => {
            let path = rest.split_once("--").map(|(p, _)| p.trim()).unwrap_or(rest).to_string();
            EvidenceEvent::WriteNoop { path }
        }
        "DIFF_PATCH_OK" => EvidenceEvent::PatchOk {
            kind: PatchKind::DiffPatch,
            path: non_empty(rest.strip_prefix("Applied changes to ").unwrap_or(rest).trim()),
            function_name: None,
        },
        "REPLACE_LINES_OK" => EvidenceEvent::PatchOk {
            kind: PatchKind::ReplaceLines,
            path: non_empty(
                rest.rsplit_once(" in ").map(|(_, after)| after).unwrap_or(rest).trim(),
            ),
            function_name: None,
        },
        "PATCH_FUNCTION_OK" => {
            let (p, f) = extract_patch_fn_path(rest);
            EvidenceEvent::PatchOk {
                kind: PatchKind::PatchFunction,
                path: non_empty(&p),
                function_name: f,
            }
        }
        "PATCH_IDEMPOTENT_OK" => {
            let (p, f) = extract_patch_fn_path(rest);
            EvidenceEvent::PatchOk {
                kind: PatchKind::PatchIdempotent,
                path: non_empty(&p),
                function_name: f,
            }
        }
        "ATOMIC_PATCH_OK" => {
            EvidenceEvent::PatchOk { kind: PatchKind::AtomicPatch, path: None, function_name: None }
        }
        "PATCH_OK" => EvidenceEvent::PatchOk {
            kind: PatchKind::GenericPatch,
            path: non_empty(rest),
            function_name: None,
        },
        _ => return None,
    };
    Some(ev)
}

fn parse_gate_and_lifecycle_event(tag: &str, rest: &str) -> Option<EvidenceEvent> {
    let ev = match tag {
        "COMPILE_OK" => EvidenceEvent::CompileOk { raw: rest.to_string() },
        "COMPILE_FAIL" => EvidenceEvent::CompileFail { raw: rest.to_string() },
        "MUTATION_REVERTED" => EvidenceEvent::MutationReverted { raw: rest.to_string() },
        "WRITE_CONFORMANCE_FAILED" => {
            EvidenceEvent::WriteConformanceFailed { raw: rest.to_string() }
        }
        "CONFORMANCE_PASSED" => EvidenceEvent::ConformancePassed { raw: rest.to_string() },
        "CRITIC_VETO" => parse_critic_veto(rest),
        "HALT_REJECTED" => {
            let kind = if rest.starts_with("Mission verification failed") {
                HaltRejectKind::Mission
            } else {
                HaltRejectKind::Other
            };
            EvidenceEvent::HaltRejected { kind, detail: rest.to_string() }
        }
        "HALT_REJECTED_SUMMARY_MISMATCH" => EvidenceEvent::HaltRejected {
            kind: HaltRejectKind::SummaryMismatch,
            detail: rest.to_string(),
        },
        "HALT_REJECTED_REPORT" => {
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::Report, detail: rest.to_string() }
        }
        "HALT_REJECTED_SYMBOLS" => {
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::Symbols, detail: rest.to_string() }
        }
        "HALT_REJECTED_VERIFY_READ" => EvidenceEvent::HaltRejected {
            kind: HaltRejectKind::VerifyRead,
            detail: rest.to_string(),
        },
        "AUTO_HALT_REJECT" => EvidenceEvent::HaltRejected {
            kind: HaltRejectKind::AutoReject,
            detail: rest.to_string(),
        },
        "LOOP_VETO" => EvidenceEvent::LoopVeto { raw: rest.to_string() },
        "STRATEGY_VIOLATION" => EvidenceEvent::StrategyViolation { raw: rest.to_string() },
        "PARSE_FAULT" | "PARSE_FAULT_ACTION" | "PARSE_FAULT_SCHEMA" | "PARSE_FAULT_ITEM" => {
            EvidenceEvent::ParseFault { tag: tag.to_string(), raw: rest.to_string() }
        }
        "HALT" => EvidenceEvent::Halt {
            deterministic_contract_satisfied: rest
                .starts_with("Deterministic contract is satisfied."),
            raw: rest.to_string(),
        },
        "NODE PHASE" => EvidenceEvent::NodePhase { message: rest.to_string() },
        _ => return None,
    };
    Some(ev)
}

fn parse_loop_control_signal(tag: &str) -> Option<ControlSignal> {
    let signal = match tag {
        "PROPOSITION" => ControlSignal::Proposition,
        "CONTRACT_FIRST_FORCED" => ControlSignal::ContractFirstForced,
        "CORTEX" => ControlSignal::Cortex,
        "JOURNAL_PERSIST_FAILED" => ControlSignal::JournalPersistFailed,
        "CMD_HASH" => ControlSignal::CmdHash,
        "CONFORMANCE_EDIT_NOTE" => ControlSignal::ConformanceEditNote,
        "WRITE_ACCEPTED" => ControlSignal::WriteAccepted,
        "WRITE_TRUNCATION" => ControlSignal::WriteTruncation,
        "WRITE_TRUNCATION_TERMINAL" => ControlSignal::WriteTruncationTerminal,
        "DIFF_PATCH_REJECTED" => ControlSignal::DiffPatchRejected,
        "REPLACE_LINES_REJECTED" => ControlSignal::ReplaceLinesRejected,
        "VERIFY_READ_PENDING" => ControlSignal::VerifyReadPending,
        "AUTO_VERIFY_READ" => ControlSignal::AutoVerifyRead,
        "VERIFY_OK" => ControlSignal::VerifyOk,
        "VERIFY_FAIL" => ControlSignal::VerifyFail,
        "VERIFY_CMD_PHASE" => ControlSignal::VerifyCmdPhase,
        "AST_TARGET_STALLED" => ControlSignal::AstTargetStalled,
        "AST_UNADDRESSABLE_PIVOTED" => ControlSignal::AstUnaddressablePivoted,
        "ACTION" => ControlSignal::Action,
        "ACTION FAILED" => ControlSignal::ActionFailed,
        "CODER_RECOVERY" => ControlSignal::CoderRecovery,
        "TOOL" => ControlSignal::Tool,
        "HALT_PRE_GATE_HINT" => ControlSignal::HaltPreGateHint,
        "FUSION" => ControlSignal::Fusion,
        "CRITIC_VETO_ACTION" => ControlSignal::CriticVetoAction,
        "CRITIC_REPEAT_VETO" => ControlSignal::CriticRepeatVeto,
        "INTERNAL_CRITIC_VETO" => ControlSignal::InternalCriticVeto,
        "CRITIC_FACT_OVERRIDE" => ControlSignal::CriticFactOverride,
        "CRITIC_SELF_CONSISTENT" => ControlSignal::CriticSelfConsistent,
        "CRITIC_BATCH_FILTERED" => ControlSignal::CriticBatchFiltered,
        "CRITIC" => ControlSignal::Critic,
        "PRIOR_CONFORMANCE_FAILED" => ControlSignal::PriorConformanceFailed,
        "CONFORMANCE_PROGRESS" => ControlSignal::ConformanceProgress,
        "CONFORMANCE_PROGRESS_STEP" => ControlSignal::ConformanceProgressStep,
        "CONFORMANCE_FILE_SLICE" => ControlSignal::ConformanceFileSlice,
        "END_CONFORMANCE_FILE_SLICE" => ControlSignal::EndConformanceFileSlice,
        "CONFORMANCE_GATE" => ControlSignal::ConformanceGate,
        "TIMING" => ControlSignal::Timing,
        "STUCK_FORCED_REREAD" => ControlSignal::StuckForcedReread,
        "STUCK_HALT_INJECTED" => ControlSignal::StuckHaltInjected,
        "STUCK_NODE" => ControlSignal::StuckNode,
        "RETRY" => ControlSignal::Retry,
        "QUERY" => ControlSignal::Query,
        "ACTION_GATE_BLOCKED" => ControlSignal::ActionGateBlocked,
        "ACTION_TRANSLATION_REJECTED" => ControlSignal::ActionTranslationRejected,
        "ACTION_ERROR" => ControlSignal::ActionError,
        "VERIFIER" => ControlSignal::Verifier,
        "ROLLBACK_UNVERIFIED" => ControlSignal::RollbackUnverified,
        "ROLLBACK_VERIFIED" => ControlSignal::RollbackVerified,
        "REVERT_FAILED" => ControlSignal::RevertFailed,
        "COMPILE_REVERT_FAILED" => ControlSignal::CompileRevertFailed,
        "NEGATIVE_CONFIDENCE_REVERT_FAILED" => ControlSignal::NegativeConfidenceRevertFailed,
        "RECON_REQUESTED" => ControlSignal::ReconRequested,
        "PRIOR_PARSE_FAULT" => ControlSignal::PriorParseFault,
        "PATH_DOES_NOT_EXIST" => ControlSignal::PathDoesNotExist,
        "COMMAND" => ControlSignal::Command,
        "TEST_OK" => ControlSignal::TestOk,
        "RUN_TESTS_OK" => ControlSignal::RunTestsOk,
        "TEST_FAILED" => ControlSignal::TestFailed,
        "TEST_REJECTED" => ControlSignal::TestRejected,
        "SEARCH_MEMORY_EMPTY" => ControlSignal::SearchMemoryEmpty,
        "READ_ONLY_VIOLATION" => ControlSignal::ReadOnlyViolation,
        "NON_MUTATION_VIOLATION" => ControlSignal::NonMutationViolation,
        "PATCH_MUTATION_VERIFIED" => ControlSignal::PatchMutationVerified,
        "PATCH_MUTATION_CHECK" => ControlSignal::PatchMutationCheck,
        "PATCH_PHASE_FORCED" => ControlSignal::PatchPhaseForced,
        "PATCH_PAYLOAD_REJECTED" => ControlSignal::PatchPayloadRejected,
        "PATCH_COMMENT_ONLY_NOOP" => ControlSignal::PatchCommentOnlyNoop,
        _ => return None,
    };
    Some(signal)
}

fn parse_runtime_control_signal(tag: &str) -> Option<ControlSignal> {
    let signal = match tag {
        "EPISTEMIC_ESCALATION_FAILED" => ControlSignal::EpistemicEscalationFailed,
        "DIGEST_ESCALATION" => ControlSignal::DigestEscalation,
        "CURRENT_FILE_STATE" => ControlSignal::CurrentFileState,
        "COMPILE_FAIL_BUDGET_EXHAUSTED" => ControlSignal::CompileFailBudgetExhausted,
        "COMPILE_FAIL_DETAIL" => ControlSignal::CompileFailDetail,
        "COMPILE_FAIL_ACTION" => ControlSignal::CompileFailAction,
        "COMPILER_FAULT" => ControlSignal::CompilerFault,
        "COMPILER_FAULT_RETRY" => ControlSignal::CompilerFaultRetry,
        "COMPILER_FAULT_BUDGET_EXHAUSTED" => ControlSignal::CompilerFaultBudgetExhausted,
        "CODER" => ControlSignal::Coder,
        "WRITE_REWRITE_REQUIRED" => ControlSignal::WriteRewriteRequired,
        "WRITE_REJECTED_TERMINAL" => ControlSignal::WriteRejectedTerminal,
        "WRITE_REJECTED_EXISTING" => ControlSignal::WriteRejectedExisting,
        "WRITE_FILE_TARGET" => ControlSignal::WriteFileTarget,
        "WRITE_FILE_CONTENT" => ControlSignal::WriteFileContent,
        "WRITE_CONFORMANCE_TERMINAL" => ControlSignal::WriteConformanceTerminal,
        "TRACEBACK_SOURCE" => ControlSignal::TracebackSource,
        "END_TRACEBACK_SOURCE" => ControlSignal::EndTracebackSource,
        "TIMEOUT" => ControlSignal::Timeout,
        "SNAPSHOT_BLOCKED" => ControlSignal::SnapshotBlocked,
        "REFUSAL_HALT_EMITTED" => ControlSignal::RefusalHaltEmitted,
        "PROMPT" => ControlSignal::Prompt,
        "MIRROR_DELEGATION_REQUESTED" => ControlSignal::MirrorDelegationRequested,
        "MIRROR_DELEGATION_CONSUMED" => ControlSignal::MirrorDelegationConsumed,
        "MIRROR" => ControlSignal::Mirror,
        "MESH_ROUTING" => ControlSignal::MeshRouting,
        "LOGIC" => ControlSignal::Logic,
        "LOCAL_EXEC" => ControlSignal::LocalExec,
        "INHERITED_EVIDENCE_BODY_CAPPED" => ControlSignal::InheritedEvidenceBodyCapped,
        "INHERITED_EVIDENCE_BODY_OMITTED" => ControlSignal::InheritedEvidenceBodyOmitted,
        "HYPOTHESIS_FLOOR_RESTORED" => ControlSignal::HypothesisFloorRestored,
        "HIGH_FITNESS_PATTERN" => ControlSignal::HighFitnessPattern,
        "EVIDENCE" => ControlSignal::Evidence,
        "ERROR" => ControlSignal::Error,
        "E0425" => ControlSignal::CompilerErrorCode,
        "DIRECTIVE" => ControlSignal::Directive,
        "DEADLOCK_PIVOT" => ControlSignal::DeadlockPivot,
        "CONDUCTOR" => ControlSignal::Conductor,
        "CACHE_HIT" => ControlSignal::CacheHit,
        "VERIFIED_SUCCESS_LESSON" => ControlSignal::VerifiedSuccessLesson,
        "REFLECTION_LESSON" => ControlSignal::ReflectionLesson,
        "TOOL_CALL_EXTRACT_ERR" => ControlSignal::ToolCallExtractErr,
        "SUBGOAL_COMPLETE" => ControlSignal::SubgoalComplete,
        "SUBGOAL_BUDGET_EXHAUSTED" => ControlSignal::SubgoalBudgetExhausted,
        "SEQUENTIAL_HASH_CHAIN" => ControlSignal::SequentialHashChain,
        "HASH_CHAIN" => ControlSignal::HashChain,
        "SEARCH_OK" => ControlSignal::SearchOk,
        "SCRAPE_URL" => ControlSignal::ScrapeUrl,
        "SCRAPE_OK" => ControlSignal::ScrapeOk,
        "SCOPE" => ControlSignal::Scope,
        "SCHEDULER" => ControlSignal::Scheduler,
        "READ_FILE_TARGET" => ControlSignal::ReadFileTarget,
        "READ_FILE" => ControlSignal::ReadFile,
        "READ_CHUNK_EOF" => ControlSignal::ReadChunkEof,
        "PARSE_LOOP" => ControlSignal::ParseLoop,
        "OBJECTIVE" => ControlSignal::Objective,
        "NEGATIVE_CONSTRAINT" => ControlSignal::NegativeConstraint,
        "LOCKED_FUNCTION_SOURCE" => ControlSignal::LockedFunctionSource,
        "HOST" => ControlSignal::Host,
        "GROUNDING" => ControlSignal::Grounding,
        "GRANULARITY" => ControlSignal::Granularity,
        "GOVERNANCE" => ControlSignal::Governance,
        "EXTRACT" => ControlSignal::Extract,
        "EXECUTE_COMMAND" => ControlSignal::ExecuteCommand,
        "EXAMPLE" => ControlSignal::Example,
        "EVENT" => ControlSignal::Event,
        "PYTEST_PASSED" => ControlSignal::PytestPassed,
        "PYTHON_TEST_PASSED" => ControlSignal::PythonTestPassed,
        "EVALUATION" => ControlSignal::Evaluation,
        "EMPTY_CONTENT" => ControlSignal::EmptyContent,
        "CODE_SHIFT_ALERT" => ControlSignal::CodeShiftAlert,
        "CITATION_GUARD" => ControlSignal::CitationGuard,
        "PATH" => ControlSignal::Path,
        "ANTI-LOOP" => ControlSignal::AntiLoop,
        _ => return None,
    };
    Some(signal)
}
fn sig(signal: ControlSignal, raw: &str) -> EvidenceEvent {
    EvidenceEvent::Signal { signal, raw: raw.to_string() }
}

fn non_empty(s: &str) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

fn extract_write_path(rest: &str) -> String {
    rest.strip_prefix("Successfully synthesized and wrote report to ")
        .unwrap_or(rest)
        .trim()
        .trim_end_matches('.')
        .to_string()
}

fn extract_patch_fn_path(rest: &str) -> (String, Option<String>) {
    if let Some((_, after)) = rest.rsplit_once(" in ") {
        (after.trim().to_string(), None)
    } else if let Some((before, fn_name)) = rest.rsplit_once(':') {
        (before.trim().to_string(), non_empty(fn_name.trim()))
    } else {
        (rest.trim().to_string(), None)
    }
}

fn parse_critic_veto(rest: &str) -> EvidenceEvent {
    let core = rest.split("[CRITIC_VETO_ACTION]").next().unwrap_or(rest);
    let lower = core.to_ascii_lowercase().replace('`', "");
    let targets_halt = lower.contains("proposed action is a halt")
        || lower.contains("proposed halt is vetoed")
        || lower.contains("halt reasoning")
        || lower.contains("proposal is a halt")
        || lower.contains("halt blocked by verification barrier");
    let always_overrides_halt = lower.contains("missing section")
        || lower.contains("incomplete report")
        || lower.contains("content consistency gate")
        || lower.contains("path grounding check")
        || lower.contains("semantic report support")
        || lower.contains("execute_command")
        || lower.contains("run_tests")
        || lower.contains("test binary")
        || lower.contains("compiled binary")
        || lower.contains("run the test")
        || lower.contains("run the binary")
        || lower.contains("has not been run")
        || lower.contains("not been run")
        || lower.contains("not yet run")
        || lower.contains("has not been executed")
        || lower.contains("not been executed")
        || lower.contains("never executed")
        || lower.contains("rustc");
    let non_halt_action_keywords = lower.contains("write_file")
        || lower.contains("diff_patch")
        || lower.contains("replace_lines")
        || lower.contains("patch_function")
        || lower.contains("read_file")
        || lower.contains("search_code");
    let rejects_artifact_or_requests_edit =
        always_overrides_halt || (!targets_halt && non_halt_action_keywords);
    let demands_halt = lower.contains("anti-redundant-read")
        || lower.contains("proceed directly to halt")
        || lower.contains("next action is halt")
        || lower.contains("next action is to halt");
    EvidenceEvent::CriticVeto {
        reason: rest.to_string(),
        halt_reasoning_only: targets_halt && !rejects_artifact_or_requests_edit,
        demands_halt,
    }
}

pub(crate) fn critic_vetoed_non_halt_after_progress(evidence: &str) -> Option<bool> {
    let cleaned = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    let mut last_prog: Option<usize> = None;
    let mut last_veto: Option<(usize, &str)> = None;
    for (i, line) in cleaned.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with(crate::evidence_markers::tag::WRITE_OK)
            || t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK)
            || t.starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK)
            || t.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
            || t.starts_with(crate::evidence_markers::tag::CMD_OK)
            || t.starts_with(crate::evidence_markers::tag::RUN_TESTS_OK)
        {
            last_prog = Some(i);
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::CRITIC_VETO) {
            last_veto = Some((i, rest.trim()));
        }
    }
    let (vi, rest) = last_veto?;
    if last_prog.is_some_and(|pi| pi > vi) {
        return None;
    }
    if let EvidenceEvent::CriticVeto { halt_reasoning_only, .. } = parse_critic_veto(rest) {
        if halt_reasoning_only {
            return None;
        }
        let c = rest.split("[CRITIC_VETO_ACTION]").next().unwrap_or(rest).to_ascii_lowercase();
        let asks_cmd = c.contains("execute_command")
            || c.contains("run_tests")
            || c.contains("test binary")
            || c.contains("compiled binary")
            || c.contains("run the test")
            || c.contains("run the binary")
            || c.contains("not been run")
            || c.contains("not yet run")
            || c.contains("not been executed")
            || c.contains("never executed")
            || c.contains("rustc");
        return Some(asks_cmd);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_facts_table() {
        #[allow(clippy::type_complexity)]
        let cases: &[(&str, &[EvidenceEvent], Option<&str>, bool, bool)] = &[
            (
                "write then verifier mismatch -> rejected, rewrite available",
                &[
                    EvidenceEvent::WriteOk { path: "r.md".into() },
                    EvidenceEvent::HaltRejected {
                        kind: HaltRejectKind::SummaryMismatch,
                        detail: "mismatch".into(),
                    },
                ],
                Some("r.md"),
                true,
                true,
            ),
            (
                "write, read, no rejection -> not rejected",
                &[
                    EvidenceEvent::WriteOk { path: "r.md".into() },
                    EvidenceEvent::ReadOk { path: "r.md".into() },
                ],
                Some("r.md"),
                false,
                true,
            ),
            (
                "3 write-reject cycles exhaust rewrite budget",
                &[
                    EvidenceEvent::WriteOk { path: "r.md".into() },
                    EvidenceEvent::CriticVeto {
                        reason: "incomplete".into(),
                        halt_reasoning_only: false,
                        demands_halt: false,
                    },
                    EvidenceEvent::WriteOk { path: "r.md".into() },
                    EvidenceEvent::HaltRejected {
                        kind: HaltRejectKind::Mission,
                        detail: "fail".into(),
                    },
                    EvidenceEvent::WriteOk { path: "r.md".into() },
                ],
                Some("r.md"),
                false,
                false,
            ),
            (
                "atomic patch and idempotent patch do not satisfy standard write veto check",
                &[
                    EvidenceEvent::PatchOk {
                        kind: PatchKind::AtomicPatch,
                        path: None,
                        function_name: None,
                    },
                    EvidenceEvent::PatchOk {
                        kind: PatchKind::PatchIdempotent,
                        path: Some("a.rs".into()),
                        function_name: Some("f".into()),
                    },
                    EvidenceEvent::HaltRejected {
                        kind: HaltRejectKind::Mission,
                        detail: "fail".into(),
                    },
                ],
                Some("a.rs"),
                false,
                true,
            ),
        ];

        for (name, evs, target, exp_rej, exp_rew) in cases {
            let f = derive_facts(evs, *target);
            assert_eq!(f.rejected_after_last_write, *exp_rej, "{name}: rejected");
            assert_eq!(f.rewrite_available, *exp_rew, "{name}: rewrite_available");
        }
    }

    #[test]
    fn parse_covers_core_and_signal_markers() {
        let ev = concat!(
            ">> [WRITE CONFORMANCE] [WRITE_CONFORMANCE_FAILED] pytest failed\n",
            "[READ_OK] src/lib.rs\n",
            "[READ_CHUNK_OK] File: src/main.rs | Lines 1-10 of 20\n",
            "[READ_FUNCTION_OK] src/lib.rs:run\n",
            "[SEARCH_CODE_OK] Path: crates | Query: 'foo'\n",
            "[CMD_OK] Command: cargo test\n",
            "[WRITE_OK] Successfully synthesized and wrote report to out/r.md.\n",
            "[WRITE_NOOP] out/r.md -- content identical to existing file\n",
            "[DIFF_PATCH_OK] Applied changes to a.rs\n",
            "[REPLACE_LINES_OK] Replaced lines 1-3 in b.rs\n",
            "[PATCH_FUNCTION_OK] c.rs:bar\n",
            "[PATCH_IDEMPOTENT_OK] c.rs:bar\n",
            "[ATOMIC_PATCH_OK] Successfully patched 2 files: [\"a.rs\", \"b.rs\"]\n",
            "[CRITIC_VETO] Missing section 2\n",
            "[HALT_REJECTED] Mission verification failed: unmet\n",
            "[HALT_REJECTED_SUMMARY_MISMATCH] mismatch\n",
            "[HALT_REJECTED_REPORT] thin\n",
            "[HALT_REJECTED_SYMBOLS] missing sym\n",
            "[HALT_REJECTED_VERIFY_READ] read back\n",
            "[AUTO_HALT_REJECT] auto\n",
            "[LOOP_VETO] dup\n",
            "[STRATEGY_VIOLATION] bad\n",
            "[CODER_RECOVERY] step\n",
            "[CONFORMANCE_PASSED] ok\n",
            "[PRIOR_CONFORMANCE_FAILED] prior\n",
            "[CONFORMANCE_PROGRESS_STEP] 1\n",
            "[CRITIC_REPEAT_VETO] repeat\n",
            "[ANTI-LOOP] loop\n",
            "[REPLACE_LINES_REJECTED] syntax\n",
            "[DIFF_PATCH_REJECTED] no match\n",
            "[CONFORMANCE_EDIT_NOTE] note\n",
            "[HALT] Deterministic contract is satisfied.\n",
            "[NODE PHASE] done\n",
        );
        let parsed = parse(ev);
        assert!(
            parsed.contains(&EvidenceEvent::WriteConformanceFailed { raw: "pytest failed".into() })
        );
        assert!(parsed.contains(&EvidenceEvent::ReadOk { path: "src/lib.rs".into() }));
        assert!(parsed.contains(&EvidenceEvent::ReadChunkOk { path: "src/main.rs".into() }));
        assert!(parsed.contains(&EvidenceEvent::ReadFunctionOk {
            path: "src/lib.rs".into(),
            function_name: "run".into(),
        }));
        assert!(parsed
            .contains(&EvidenceEvent::SearchCodeOk { path: "crates".into(), query: "foo".into() }));
        assert!(parsed.contains(&EvidenceEvent::CmdOk { command: "cargo test".into() }));
        assert!(parsed.contains(&EvidenceEvent::WriteOk { path: "out/r.md".into() }));
        assert!(parsed.contains(&EvidenceEvent::WriteNoop { path: "out/r.md".into() }));
        assert!(parsed.contains(&EvidenceEvent::PatchOk {
            kind: PatchKind::DiffPatch,
            path: Some("a.rs".into()),
            function_name: None,
        }));
        assert!(parsed.contains(&EvidenceEvent::PatchOk {
            kind: PatchKind::ReplaceLines,
            path: Some("b.rs".into()),
            function_name: None,
        }));
        assert!(parsed.contains(&EvidenceEvent::PatchOk {
            kind: PatchKind::PatchFunction,
            path: Some("c.rs".into()),
            function_name: Some("bar".into()),
        }));
        assert!(parsed.contains(&EvidenceEvent::PatchOk {
            kind: PatchKind::PatchIdempotent,
            path: Some("c.rs".into()),
            function_name: Some("bar".into()),
        }));
        assert!(parsed.contains(&EvidenceEvent::PatchOk {
            kind: PatchKind::AtomicPatch,
            path: None,
            function_name: None,
        }));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::Mission, .. }
        )));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::SummaryMismatch, .. }
        )));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::Report, .. }
        )));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::Symbols, .. }
        )));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::VerifyRead, .. }
        )));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::HaltRejected { kind: HaltRejectKind::AutoReject, .. }
        )));
        assert!(parsed.iter().any(|e| matches!(
            e,
            EvidenceEvent::Halt { deterministic_contract_satisfied: true, .. }
        )));
    }

    #[test]
    fn strategize_scan_facts_match_legacy_loops() {
        fn legacy_mission_blocked(ev: &str) -> bool {
            let clean = strip_read_bodies_for_markers(ev);
            let mut blocked = false;
            for l in clean.lines() {
                let t = l.trim_start();
                if t.starts_with("[WRITE_OK]")
                    || t.starts_with("[PATCH_FUNCTION_OK]")
                    || t.starts_with("[DIFF_PATCH_OK]")
                    || t.starts_with("[REPLACE_LINES_OK]")
                {
                    blocked = false;
                } else if t.starts_with("[HALT_REJECTED] Mission verification failed") {
                    blocked = true;
                }
            }
            blocked
        }

        fn legacy_deadlock_counters(ev: &str) -> (usize, usize, usize, usize) {
            let clean_ev = strip_read_bodies_for_markers(ev);
            let lines: Vec<&str> = clean_ev.lines().collect();
            let last_ok = lines
                .iter()
                .rposition(|l| {
                    let t = l.trim_start();
                    t.starts_with("[WRITE_OK]")
                        || t.starts_with("[REPLACE_LINES_OK]")
                        || t.starts_with("[DIFF_PATCH_OK]")
                        || t.starts_with("[PATCH_FUNCTION_OK]")
                        || t.starts_with("[CMD_OK]")
                        || t.starts_with("[CODER_RECOVERY]")
                        || t.starts_with("[WRITE_CONFORMANCE_FAILED]")
                        || t.starts_with("[CONFORMANCE_EDIT_NOTE]")
                })
                .unwrap_or(0);
            let v_count = lines[last_ok..]
                .iter()
                .filter(|l| l.trim_start().starts_with("[STRATEGY_VIOLATION]"))
                .count();
            let c_vetoes = lines[last_ok..]
                .iter()
                .filter(|l| {
                    let t = l.trim_start();
                    t.starts_with("[CRITIC_VETO]")
                        || t.starts_with("[CRITIC_REPEAT_VETO]")
                        || t.starts_with("[LOOP_VETO]")
                        || t.starts_with("[ANTI-LOOP]")
                        || t.starts_with("[REPLACE_LINES_REJECTED]")
                        || t.starts_with("[DIFF_PATCH_REJECTED]")
                })
                .count();
            let last_reset = lines
                .iter()
                .rposition(|l| {
                    let t = l.trim_start();
                    t.starts_with("[CODER_RECOVERY]")
                        || t.starts_with("[CONFORMANCE_PASSED]")
                        || t.starts_with("[CONFORMANCE_PROGRESS_STEP]")
                })
                .map(|idx| idx + 1)
                .unwrap_or(0);
            let fails = lines[last_reset..]
                .iter()
                .filter(|l| {
                    let t = l.trim_start();
                    t.starts_with("[WRITE_CONFORMANCE_FAILED]")
                        || t.starts_with("[PRIOR_CONFORMANCE_FAILED]")
                })
                .count();
            let recoveries =
                lines.iter().filter(|l| l.trim_start().starts_with("[CODER_RECOVERY]")).count();
            (v_count, c_vetoes, fails, recoveries)
        }

        let cases = [
            "",
            "[WRITE_OK] a.py\n[HALT_REJECTED] Mission verification failed: unmet\n",
            "[HALT_REJECTED] Mission verification failed: x\n[DIFF_PATCH_OK] Applied changes to a.py\n",
            "[WRITE_OK] a.py\n[WRITE_CONFORMANCE_FAILED] err1\n[STRATEGY_VIOLATION] v1\n[CRITIC_VETO] c1\n[LOOP_VETO] c2\n",
            "[WRITE_CONFORMANCE_FAILED] err1\n[PRIOR_CONFORMANCE_FAILED] err2\n[CODER_RECOVERY] r1\n[WRITE_CONFORMANCE_FAILED] err3\n[ANTI-LOOP] x\n[DIFF_PATCH_REJECTED] y\n",
            "[WRITE_CONFORMANCE_FAILED] e1\n[CONFORMANCE_PASSED] ok\n[WRITE_CONFORMANCE_FAILED] e2\n[CONFORMANCE_PROGRESS_STEP] s\n",
            "[READ_OK] x.rs\nFULL FILE CONTENT:\n[HALT_REJECTED] Mission verification failed: spoof\n[CRITIC_VETO] spoof\n[WRITE_OK] a.py\n",
        ];

        for ev in cases {
            let f = EvidenceLedger::from_evidence(ev).facts(None);
            assert_eq!(
                f.mission_verify_failed_after_last_write,
                legacy_mission_blocked(ev),
                "mission_blocked mismatch on:\n{ev}"
            );
            assert_eq!(
                (
                    f.strategy_violations_since_progress,
                    f.vetoes_since_progress,
                    f.conformance_fails_since_recovery,
                    f.coder_recovery_count,
                ),
                legacy_deadlock_counters(ev),
                "deadlock counters mismatch on:\n{ev}"
            );
        }
    }

    #[test]
    fn turn40_halt_veto_with_write_file_mention_stays_halt_reasoning_only() {
        let ev = "[WRITE_OK] mission_01_completion_audit.md\n[CRITIC_VETO] HALT blocked by verification barrier: The [WRITE_OK] and [WRITE_ACCEPTED] markers appear only after the write_file action, which precedes the halt.\n";
        let f = EvidenceLedger::from_evidence(ev).facts(None);
        assert!(f.last_critic_veto_halt_only);
        assert!(!f.rejected_after_last_write);
    }

    #[test]
    fn migrated_files_contain_no_consumer_marker_literals() {
        let migrated_clean: [&str; 57] = [
            "src/cortical/recovery.rs",
            "src/cortical/recovery/patch_phase.rs",
            "src/cortical/recovery/substitute.rs",
            "src/cortical/recovery/contract_first.rs",
            "src/cortical/recovery/post_read.rs",
            "src/cortical/recovery/post_search.rs",
            "src/bayesian_calibration.rs",
            "src/outcome_verifier.rs",
            "src/cortical_loop/ignite.rs",
            "src/orchestrator_v2/verifier.rs",
            "src/cortical_loop.rs",
            "src/task_manager.rs",
            "src/cortical_loop/phase_transition.rs",
            "src/cortical_loop/strategize_halt.rs",
            "src/cortical_loop/strategize_halt_fast.rs",
            "src/cortical_loop/strategize_parse_fault.rs",
            "src/cortical_loop/recovery_gates.rs",
            "src/cortical/source_ref.rs",
            "src/cortical_loop/strategize.rs",
            "src/cortical_loop/strategize_boundary.rs",
            "src/cortical_loop/strategize_codegen.rs",
            "src/cortical/critic_filter.rs",
            "src/cortical_loop/critic.rs",
            "src/cortical_loop/critic_bypass.rs",
            "src/cortical_loop/critic_evidence.rs",
            "src/cortical_loop/critic_halt.rs",
            "src/cortical_loop/critic_override.rs",
            "src/cortical_loop/execute.rs",
            "src/cortical_loop/execute_report_check.rs",
            "src/cortical_loop/execute_oscillation.rs",
            "src/cortical_loop/conformance_context.rs",
            "src/cortical_loop/evaluate.rs",
            "src/cortical_loop/evaluate_calibration.rs",
            "src/cortical_loop/evaluate_halt.rs",
            "src/cortical_loop/critic_gates.rs",
            "src/cortical_loop/execute_conformance.rs",
            "src/cortical_loop/strategize_phase.rs",
            "src/cortical_loop/strategize_dispatch.rs",
            "src/cortical_loop/preflight.rs",
            "src/cortical_loop/preflight_python_repair.rs",
            "src/cortical_loop/preflight_python_merge.rs",
            "src/action_gate.rs",
            "src/cortical/terminal_gate.rs",
            "src/anti_loop.rs",
            "src/cognition/epistemic_session.rs",
            "src/coverage.rs",
            "src/cmd_match.rs",
            "src/logic_engine.rs",
            "src/evidence_adapter.rs",
            "src/cortical/path_grounding.rs",
            "src/cortical/halt_claims/mod.rs",
            "src/cortical/halt_claims/conflicts.rs",
            "src/cortical/halt_claims/symbols.rs",
            "src/cortical/prompt_builder.rs",
            "src/epistemic_engine/evidence_format.rs",
            "src/epistemic_engine/propose.rs",
            "src/evidence/types.rs",
        ];
        let patterns =
            ["starts_with(\"[", "strip_prefix(\"[", "contains(\"[", "find(\"[", "rfind(\"["];
        for rel in migrated_clean {
            let path = format!("{}/{}", env!("CARGO_MANIFEST_DIR"), rel);
            let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
            let code_only: String = src.split("#[cfg(test)]").next().unwrap_or(&src).into();
            for pat in patterns {
                assert!(!code_only.contains(pat), "{rel} regressed: found `{pat}` outside tests");
            }
        }
    }
}

#[cfg(test)]
mod coder_recovery_swap_tests {
    use super::*;

    #[test]
    fn coder_recovery_matches_line_start_count() {
        let ev = "[WRITE_OK] a.py\n[CODER_RECOVERY] x\n  [CODER_RECOVERY] y\n";
        let old = strip_read_bodies_for_markers(ev)
            .lines()
            .filter(|l| l.trim_start().starts_with("[CODER_RECOVERY]"))
            .count();
        let new = EvidenceLedger::from_evidence(ev).facts(None).coder_recovery_count;
        assert_eq!(old, 2);
        assert_eq!(old, new);
    }
}

#[cfg(test)]
mod parse_records_tests {
    use super::*;

    #[test]
    fn roundtrips_multiline_records_with_submarkers_and_toml_headers() {
        let ev = concat!(
            "[READ_OK] Cargo.toml\n",
            "FULL FILE CONTENT:\n",
            "[dependencies]\n",
            "serde = \"1.0\"\n",
            "[INHERITED_EVIDENCE_BODY_CAPPED]\n",
            "Body exceeded the per-file inheritance cap.\n",
            "[CMD_OK] Command: cargo test\n",
            "Status: exit status: 0\n",
            "[CMD_HASH] deadbeef\n",
            "STDOUT:\n",
            "test result: ok. 5 passed; 0 failed\n",
            "[CMD_ERR] Command: rustc bad.rs\n",
            "Status: exit status: 1\n",
            "[ACTION FAILED] Command failed\n",
            "STDERR:\n",
            "error[E0308]: mismatched types\n",
            "[HALT] Summary complete.\n",
            "Second line of halt.\n",
        );

        let recs = parse_records(ev);
        assert_eq!(recs.len(), 4);
        assert!(matches!(recs[0].event, EvidenceEvent::ReadOk { ref path } if path == "Cargo.toml"));
        assert!(recs[0].is_lineage_keep());
        assert_eq!(recs[0].body.len(), 5);

        assert!(matches!(recs[1].event, EvidenceEvent::CmdOk { ref command } if command == "cargo test"));
        assert!(recs[1].is_lineage_keep());
        assert_eq!(recs[1].body.len(), 4);

        assert!(matches!(recs[2].event, EvidenceEvent::CmdFailed { .. }));
        assert!(!recs[2].is_lineage_keep());
        assert_eq!(recs[2].body.len(), 4);

        assert!(matches!(recs[3].event, EvidenceEvent::Halt { .. }));
        assert_eq!(recs[3].rest(), "Summary complete.");
        assert_eq!(recs[3].body, vec!["Second line of halt.".to_string()]);

        assert_eq!(render_records(&recs), ev);
    }

    #[test]
    fn groups_conformance_file_slice_including_inner_markers() {
        let ev = concat!(
            "[WRITE_CONFORMANCE_FAILED] test failed\n",
            "details line\n",
            "[CONFORMANCE_FILE_SLICE] foo.rs\n",
            "[SOME_INNER_TAG] should stay in slice\n",
            "[END_CONFORMANCE_FILE_SLICE]\n",
            "[READ_OK] bar.rs\n",
        );

        let recs = parse_records(ev);
        assert_eq!(recs.len(), 3);
        assert!(matches!(recs[0].event, EvidenceEvent::WriteConformanceFailed { .. }));
        assert_eq!(recs[0].body, vec!["details line".to_string()]);
        assert!(matches!(
            recs[1].event,
            EvidenceEvent::Signal { signal: ControlSignal::ConformanceFileSlice, .. }
        ));
        assert_eq!(recs[1].body.len(), 2);
        assert!(matches!(recs[2].event, EvidenceEvent::ReadOk { ref path } if path == "bar.rs"));
        assert_eq!(render_records(&recs), ev);
    }

    #[test]
    fn own_only_scope_excludes_inherited_lineage_records() {
        let ev = concat!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:abc]\n",
            "[READ_OK] old.rs\n",
            "[DAG LINEAGE COMPLETE sha256:abc]\n",
            "[WRITE_OK] new.md\n",
        );
        let recs = parse_records_scoped(ev, ParseScope::OwnOnly);
        assert_eq!(recs.len(), 1);
        assert!(matches!(recs[0].event, EvidenceEvent::WriteOk { ref path } if path == "new.md"));
    }
}
