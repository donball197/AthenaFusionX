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

use std::collections::HashMap;
use serde::{Deserialize, Serialize};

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
                    kind: PatchKind::DiffPatch
                        | PatchKind::ReplaceLines
                        | PatchKind::PatchFunction,
                    ..
                }
        )
    }

    pub fn is_any_mutation(&self) -> bool {
        self.is_standard_mutation()
            || matches!(
                self,
                Self::PatchOk {
                    kind: PatchKind::AtomicPatch | PatchKind::GenericPatch,
                    ..
                }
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
    pub conformance_currently_failed: bool,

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
            if t.starts_with("[PROPOSITION]")
                || t.starts_with("[CONTENT TRUNCATED")
                || t.starts_with("[READ_OK]")
                || t.starts_with("[READ_CHUNK_OK]")
                || t.starts_with("[WRITE_OK]")
                || t.starts_with("[WRITE_NOOP]")
                || t.starts_with("[WRITE_ACCEPTED]")
                || t.starts_with("[DIFF_PATCH_OK]")
                || t.starts_with("[REPLACE_LINES_OK]")
                || t.starts_with("[PATCH_FUNCTION_OK]")
                || t.starts_with("[CMD_OK]")
                || t.starts_with("[HALT]")
                || t.starts_with("[HALT_REJECTED")
                || t.starts_with("[DAG LINEAGE")
                || t.starts_with("[AUTO_VERIFY_READ]")
                || t.starts_with("[NODE PHASE]")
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
                    if awaiting_target_write {
                        f.target_rewrite_cycles += 1;
                        awaiting_target_write = false;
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
                awaiting_target_write = true;
            }
            EvidenceEvent::ConformancePassed { .. } => {
                f.last_conformance_passed = Some(idx);
            }
            EvidenceEvent::CriticVeto {
                halt_reasoning_only,
                demands_halt,
                ..
            } => {
                f.last_critic_veto = Some(idx);
                f.last_critic_veto_halt_only = *halt_reasoning_only;
                f.last_critic_veto_demands_halt = *demands_halt;
                if !*halt_reasoning_only {
                    f.last_artifact_reject = Some(idx);
                }
                awaiting_target_write = true;
            }
            EvidenceEvent::HaltRejected { kind, .. } => {
                f.last_halt_reject = Some(idx);
                f.last_halt_reject_kind = Some(*kind);
                if matches!(
                    kind,
                    HaltRejectKind::Mission | HaltRejectKind::SummaryMismatch | HaltRejectKind::Other
                ) {
                    f.last_artifact_reject = Some(idx);
                }
                if *kind != HaltRejectKind::AutoReject {
                    awaiting_target_write = true;
                }
            }
            EvidenceEvent::LoopVeto { .. } => {
                f.last_loop_veto = Some(idx);
            }
            EvidenceEvent::Halt {
                deterministic_contract_satisfied,
                ..
            } => {
                if *deterministic_contract_satisfied {
                    f.has_deterministic_halt = true;
                }
            }
            _ => {}
        }
    }

    let halt_only_veto_active = matches!(
        (f.last_standard_mutation, f.last_critic_veto),
        (Some(w), Some(v)) if v > w && f.last_critic_veto_halt_only
    );
    f.rejected_after_last_write = !halt_only_veto_active
        && matches!(
            (f.last_standard_mutation, f.last_artifact_reject),
            (Some(w), Some(r)) if r > w
        );
    f.rewrite_available = target_norm.is_some() && f.target_rewrite_cycles < 3;
    f.conformance_currently_failed = match (f.last_conformance_failed, f.last_conformance_passed) {
        (Some(fail), Some(pass)) => fail > pass,
        (Some(_), None) => true,
        _ => false,
    };

    f
}

fn paths_match_for_gate(recorded: &str, target: &str) -> bool {
    crate::evidence_paths::paths_equivalent(recorded, target)
}

fn parse_line(t: &str) -> EvidenceEvent {
    if let Some(rest) = t.strip_prefix(">> [WRITE CONFORMANCE] [WRITE_CONFORMANCE_FAILED]") {
        return EvidenceEvent::WriteConformanceFailed {
            raw: rest.trim().to_string(),
        };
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
        return EvidenceEvent::ParseFault {
            tag: tag.to_string(),
            raw: t.to_string(),
        };
    }

    match tag {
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
                        q.trim()
                            .trim_matches(|c| c == '\'' || c == '"' || c == '`')
                            .to_string(),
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

        "WRITE_OK" => EvidenceEvent::WriteOk { path: extract_write_path(rest) },
        "WRITE_NOOP" => {
            let path = rest
                .split_once("--")
                .map(|(p, _)| p.trim())
                .unwrap_or(rest)
                .to_string();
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
        "ATOMIC_PATCH_OK" => EvidenceEvent::PatchOk {
            kind: PatchKind::AtomicPatch,
            path: None,
            function_name: None,
        },
        "PATCH_OK" => EvidenceEvent::PatchOk {
            kind: PatchKind::GenericPatch,
            path: non_empty(rest),
            function_name: None,
        },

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
        "HALT_REJECTED_REPORT" => EvidenceEvent::HaltRejected {
            kind: HaltRejectKind::Report,
            detail: rest.to_string(),
        },
        "HALT_REJECTED_SYMBOLS" => EvidenceEvent::HaltRejected {
            kind: HaltRejectKind::Symbols,
            detail: rest.to_string(),
        },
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
            EvidenceEvent::ParseFault {
                tag: tag.to_string(),
                raw: rest.to_string(),
            }
        }
        "HALT" => EvidenceEvent::Halt {
            deterministic_contract_satisfied: rest.starts_with("Deterministic contract is satisfied."),
            raw: rest.to_string(),
        },
        "NODE PHASE" => EvidenceEvent::NodePhase { message: rest.to_string() },

        "PROPOSITION" => sig(ControlSignal::Proposition, t),
        "CONTRACT_FIRST_FORCED" => sig(ControlSignal::ContractFirstForced, t),
        "CORTEX" => sig(ControlSignal::Cortex, t),
        "JOURNAL_PERSIST_FAILED" => sig(ControlSignal::JournalPersistFailed, t),
        "CMD_HASH" => sig(ControlSignal::CmdHash, t),
        "CONFORMANCE_EDIT_NOTE" => sig(ControlSignal::ConformanceEditNote, t),
        "WRITE_ACCEPTED" => sig(ControlSignal::WriteAccepted, t),
        "WRITE_TRUNCATION" => sig(ControlSignal::WriteTruncation, t),
        "WRITE_TRUNCATION_TERMINAL" => sig(ControlSignal::WriteTruncationTerminal, t),
        "DIFF_PATCH_REJECTED" => sig(ControlSignal::DiffPatchRejected, t),
        "REPLACE_LINES_REJECTED" => sig(ControlSignal::ReplaceLinesRejected, t),
        "VERIFY_READ_PENDING" => sig(ControlSignal::VerifyReadPending, t),
        "AUTO_VERIFY_READ" => sig(ControlSignal::AutoVerifyRead, t),
        "VERIFY_OK" => sig(ControlSignal::VerifyOk, t),
        "VERIFY_FAIL" => sig(ControlSignal::VerifyFail, t),
        "VERIFY_CMD_PHASE" => sig(ControlSignal::VerifyCmdPhase, t),
        "AST_TARGET_STALLED" => sig(ControlSignal::AstTargetStalled, t),
        "AST_UNADDRESSABLE_PIVOTED" => sig(ControlSignal::AstUnaddressablePivoted, t),
        "ACTION" => sig(ControlSignal::Action, t),
        "ACTION FAILED" => sig(ControlSignal::ActionFailed, t),
        "CODER_RECOVERY" => sig(ControlSignal::CoderRecovery, t),
        "TOOL" => sig(ControlSignal::Tool, t),
        "HALT_PRE_GATE_HINT" => sig(ControlSignal::HaltPreGateHint, t),
        "FUSION" => sig(ControlSignal::Fusion, t),
        "CRITIC_VETO_ACTION" => sig(ControlSignal::CriticVetoAction, t),
        "CRITIC_REPEAT_VETO" => sig(ControlSignal::CriticRepeatVeto, t),
        "INTERNAL_CRITIC_VETO" => sig(ControlSignal::InternalCriticVeto, t),
        "CRITIC_FACT_OVERRIDE" => sig(ControlSignal::CriticFactOverride, t),
        "CRITIC_SELF_CONSISTENT" => sig(ControlSignal::CriticSelfConsistent, t),
        "CRITIC_BATCH_FILTERED" => sig(ControlSignal::CriticBatchFiltered, t),
        "CRITIC" => sig(ControlSignal::Critic, t),
        "PRIOR_CONFORMANCE_FAILED" => sig(ControlSignal::PriorConformanceFailed, t),
        "CONFORMANCE_PROGRESS" => sig(ControlSignal::ConformanceProgress, t),
        "CONFORMANCE_PROGRESS_STEP" => sig(ControlSignal::ConformanceProgressStep, t),
        "CONFORMANCE_FILE_SLICE" => sig(ControlSignal::ConformanceFileSlice, t),
        "END_CONFORMANCE_FILE_SLICE" => sig(ControlSignal::EndConformanceFileSlice, t),
        "CONFORMANCE_GATE" => sig(ControlSignal::ConformanceGate, t),
        "TIMING" => sig(ControlSignal::Timing, t),
        "STUCK_FORCED_REREAD" => sig(ControlSignal::StuckForcedReread, t),
        "STUCK_HALT_INJECTED" => sig(ControlSignal::StuckHaltInjected, t),
        "STUCK_NODE" => sig(ControlSignal::StuckNode, t),
        "RETRY" => sig(ControlSignal::Retry, t),
        "QUERY" => sig(ControlSignal::Query, t),
        "ACTION_GATE_BLOCKED" => sig(ControlSignal::ActionGateBlocked, t),
        "ACTION_TRANSLATION_REJECTED" => sig(ControlSignal::ActionTranslationRejected, t),
        "ACTION_ERROR" => sig(ControlSignal::ActionError, t),
        "VERIFIER" => sig(ControlSignal::Verifier, t),
        "ROLLBACK_UNVERIFIED" => sig(ControlSignal::RollbackUnverified, t),
        "ROLLBACK_VERIFIED" => sig(ControlSignal::RollbackVerified, t),
        "REVERT_FAILED" => sig(ControlSignal::RevertFailed, t),
        "COMPILE_REVERT_FAILED" => sig(ControlSignal::CompileRevertFailed, t),
        "NEGATIVE_CONFIDENCE_REVERT_FAILED" => {
            sig(ControlSignal::NegativeConfidenceRevertFailed, t)
        }
        "RECON_REQUESTED" => sig(ControlSignal::ReconRequested, t),
        "PRIOR_PARSE_FAULT" => sig(ControlSignal::PriorParseFault, t),
        "PATH_DOES_NOT_EXIST" => sig(ControlSignal::PathDoesNotExist, t),
        "COMMAND" => sig(ControlSignal::Command, t),
        "TEST_OK" => sig(ControlSignal::TestOk, t),
        "RUN_TESTS_OK" => sig(ControlSignal::RunTestsOk, t),
        "TEST_FAILED" => sig(ControlSignal::TestFailed, t),
        "TEST_REJECTED" => sig(ControlSignal::TestRejected, t),
        "SEARCH_MEMORY_EMPTY" => sig(ControlSignal::SearchMemoryEmpty, t),
        "READ_ONLY_VIOLATION" => sig(ControlSignal::ReadOnlyViolation, t),
        "NON_MUTATION_VIOLATION" => sig(ControlSignal::NonMutationViolation, t),
        "PATCH_MUTATION_VERIFIED" => sig(ControlSignal::PatchMutationVerified, t),
        "PATCH_MUTATION_CHECK" => sig(ControlSignal::PatchMutationCheck, t),
        "PATCH_PHASE_FORCED" => sig(ControlSignal::PatchPhaseForced, t),
        "PATCH_PAYLOAD_REJECTED" => sig(ControlSignal::PatchPayloadRejected, t),
        "PATCH_COMMENT_ONLY_NOOP" => sig(ControlSignal::PatchCommentOnlyNoop, t),
        "EPISTEMIC_ESCALATION_FAILED" => sig(ControlSignal::EpistemicEscalationFailed, t),
        "DIGEST_ESCALATION" => sig(ControlSignal::DigestEscalation, t),
        "CURRENT_FILE_STATE" => sig(ControlSignal::CurrentFileState, t),
        "COMPILE_FAIL_BUDGET_EXHAUSTED" => sig(ControlSignal::CompileFailBudgetExhausted, t),
        "COMPILE_FAIL_DETAIL" => sig(ControlSignal::CompileFailDetail, t),
        "COMPILE_FAIL_ACTION" => sig(ControlSignal::CompileFailAction, t),
        "COMPILER_FAULT" => sig(ControlSignal::CompilerFault, t),
        "COMPILER_FAULT_RETRY" => sig(ControlSignal::CompilerFaultRetry, t),
        "COMPILER_FAULT_BUDGET_EXHAUSTED" => {
            sig(ControlSignal::CompilerFaultBudgetExhausted, t)
        }
        "CODER" => sig(ControlSignal::Coder, t),
        "WRITE_REWRITE_REQUIRED" => sig(ControlSignal::WriteRewriteRequired, t),
        "WRITE_REJECTED_TERMINAL" => sig(ControlSignal::WriteRejectedTerminal, t),
        "WRITE_REJECTED_EXISTING" => sig(ControlSignal::WriteRejectedExisting, t),
        "WRITE_FILE_TARGET" => sig(ControlSignal::WriteFileTarget, t),
        "WRITE_FILE_CONTENT" => sig(ControlSignal::WriteFileContent, t),
        "WRITE_CONFORMANCE_TERMINAL" => sig(ControlSignal::WriteConformanceTerminal, t),
        "TRACEBACK_SOURCE" => sig(ControlSignal::TracebackSource, t),
        "END_TRACEBACK_SOURCE" => sig(ControlSignal::EndTracebackSource, t),
        "TIMEOUT" => sig(ControlSignal::Timeout, t),
        "SNAPSHOT_BLOCKED" => sig(ControlSignal::SnapshotBlocked, t),
        "REFUSAL_HALT_EMITTED" => sig(ControlSignal::RefusalHaltEmitted, t),
        "PROMPT" => sig(ControlSignal::Prompt, t),
        "MIRROR_DELEGATION_REQUESTED" => sig(ControlSignal::MirrorDelegationRequested, t),
        "MIRROR_DELEGATION_CONSUMED" => sig(ControlSignal::MirrorDelegationConsumed, t),
        "MIRROR" => sig(ControlSignal::Mirror, t),
        "MESH_ROUTING" => sig(ControlSignal::MeshRouting, t),
        "LOGIC" => sig(ControlSignal::Logic, t),
        "LOCAL_EXEC" => sig(ControlSignal::LocalExec, t),
        "INHERITED_EVIDENCE_BODY_CAPPED" => sig(ControlSignal::InheritedEvidenceBodyCapped, t),
        "INHERITED_EVIDENCE_BODY_OMITTED" => {
            sig(ControlSignal::InheritedEvidenceBodyOmitted, t)
        }
        "HYPOTHESIS_FLOOR_RESTORED" => sig(ControlSignal::HypothesisFloorRestored, t),
        "HIGH_FITNESS_PATTERN" => sig(ControlSignal::HighFitnessPattern, t),
        "EVIDENCE" => sig(ControlSignal::Evidence, t),
        "ERROR" => sig(ControlSignal::Error, t),
        "E0425" => sig(ControlSignal::CompilerErrorCode, t),
        "DIRECTIVE" => sig(ControlSignal::Directive, t),
        "DEADLOCK_PIVOT" => sig(ControlSignal::DeadlockPivot, t),
        "CONDUCTOR" => sig(ControlSignal::Conductor, t),
        "CACHE_HIT" => sig(ControlSignal::CacheHit, t),
        "VERIFIED_SUCCESS_LESSON" => sig(ControlSignal::VerifiedSuccessLesson, t),
        "REFLECTION_LESSON" => sig(ControlSignal::ReflectionLesson, t),
        "TOOL_CALL_EXTRACT_ERR" => sig(ControlSignal::ToolCallExtractErr, t),
        "SUBGOAL_COMPLETE" => sig(ControlSignal::SubgoalComplete, t),
        "SUBGOAL_BUDGET_EXHAUSTED" => sig(ControlSignal::SubgoalBudgetExhausted, t),
        "SEQUENTIAL_HASH_CHAIN" => sig(ControlSignal::SequentialHashChain, t),
        "HASH_CHAIN" => sig(ControlSignal::HashChain, t),
        "SEARCH_OK" => sig(ControlSignal::SearchOk, t),
        "SCRAPE_URL" => sig(ControlSignal::ScrapeUrl, t),
        "SCRAPE_OK" => sig(ControlSignal::ScrapeOk, t),
        "SCOPE" => sig(ControlSignal::Scope, t),
        "SCHEDULER" => sig(ControlSignal::Scheduler, t),
        "READ_FILE_TARGET" => sig(ControlSignal::ReadFileTarget, t),
        "READ_FILE" => sig(ControlSignal::ReadFile, t),
        "READ_CHUNK_EOF" => sig(ControlSignal::ReadChunkEof, t),
        "PARSE_LOOP" => sig(ControlSignal::ParseLoop, t),
        "OBJECTIVE" => sig(ControlSignal::Objective, t),
        "NEGATIVE_CONSTRAINT" => sig(ControlSignal::NegativeConstraint, t),
        "LOCKED_FUNCTION_SOURCE" => sig(ControlSignal::LockedFunctionSource, t),
        "HOST" => sig(ControlSignal::Host, t),
        "GROUNDING" => sig(ControlSignal::Grounding, t),
        "GRANULARITY" => sig(ControlSignal::Granularity, t),
        "GOVERNANCE" => sig(ControlSignal::Governance, t),
        "EXTRACT" => sig(ControlSignal::Extract, t),
        "EXECUTE_COMMAND" => sig(ControlSignal::ExecuteCommand, t),
        "EXAMPLE" => sig(ControlSignal::Example, t),
        "EVENT" => sig(ControlSignal::Event, t),
        "EVALUATION" => sig(ControlSignal::Evaluation, t),
        "EMPTY_CONTENT" => sig(ControlSignal::EmptyContent, t),
        "CODE_SHIFT_ALERT" => sig(ControlSignal::CodeShiftAlert, t),
        "CITATION_GUARD" => sig(ControlSignal::CitationGuard, t),
        "PATH" => sig(ControlSignal::Path, t),
        "ANTI-LOOP" => sig(ControlSignal::AntiLoop, t),
        _ => EvidenceEvent::Other,
    }
}

fn sig(signal: ControlSignal, raw: &str) -> EvidenceEvent {
    EvidenceEvent::Signal { signal, raw: raw.to_string() }
}

fn non_empty(s: &str) -> Option<String> {
    if s.is_empty() { None } else { Some(s.to_string()) }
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
    let lower = rest.to_ascii_lowercase().replace('`', "");
    let targets_halt = lower.contains("proposed action is a halt")
        || lower.contains("proposed halt is vetoed")
        || lower.contains("halt reasoning")
        || lower.contains("proposal is a halt")
        || lower.contains("halt blocked by verification barrier");
    let rejects_artifact_or_requests_edit = lower.contains("write_file")
        || lower.contains("diff_patch")
        || lower.contains("replace_lines")
        || lower.contains("missing section")
        || lower.contains("incomplete report")
        || lower.contains("content consistency gate")
        || lower.contains("path grounding check")
        || lower.contains("semantic report support");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_facts_table() {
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
    fn migrated_files_contain_no_consumer_marker_literals() {
        let migrated_clean: [&str; 0] = [
            // Add each file once all its marker string consumers are migrated:
            // "src/cortical_loop/recovery_gates.rs",
        ];
        let patterns = [
            "starts_with(\"[",
            "strip_prefix(\"[",
            "contains(\"[",
            "find(\"[",
            "rfind(\"[",
        ];
        for rel in migrated_clean {
            let path = format!("{}/{}", env!("CARGO_MANIFEST_DIR"), rel);
            let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
            let code_only: String = src.split("#[cfg(test)]").next().unwrap_or(&src).into();
            for pat in patterns {
                assert!(
                    !code_only.contains(pat),
                    "{rel} regressed: found `{pat}` outside tests"
                );
            }
        }
    }
}
