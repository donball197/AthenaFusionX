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

