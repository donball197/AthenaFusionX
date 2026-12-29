use super::types::{ControlSignal, EvidenceEvent, HaltRejectKind, PatchKind};

pub(super) fn parse_line(t: &str) -> EvidenceEvent {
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

pub(super) fn parse_critic_veto(rest: &str) -> EvidenceEvent {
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

