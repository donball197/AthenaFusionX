//! Pure phase-transition decision engine extracted verbatim from
//! `cortical_loop/strategize.rs` (lines 491-999).
//!
//! No `&self`, no `&mut EpistemicSession`, and no direct filesystem access.
//! All side effects are returned explicitly in [`PhaseDecision`].

use super::preflight::{
    ast_test_repair_enabled, citation_veto_pending, grep_evidence_present,
    has_multi_name_or_import_fault, has_shared_pytest_failure_reason,
    next_failing_python_repair_symbol,
};
use super::recovery_gates::{
    artifact_rewrite_available, artifact_vetoed_after_last_write, critic_veto_demands_halt,
    critic_vetoed_halt_reasoning_only, halt_rejected_since_last_evidence,
    halt_rejected_since_last_write, halt_rejection_count, rejection_requests_more_evidence,
    should_reforce_halt_after_rejection, strip_read_bodies_for_markers,
};
use super::strategize::{
    has_actionable_cmd_failure, last_artifact_mutation_offset, last_mutation_offset,
    post_write_cmd_repair_strategy, rejection_without_later_write, write_halt_conditions_satisfied,
};
use crate::completion_engine::SubgoalContract;
use crate::contract_status::ContractStatus;

pub(super) trait FsProbe {
    fn is_file(&self, path: &str) -> bool;
    fn is_dir(&self, path: &str) -> bool;
    fn read_to_string(&self, path: &str) -> std::io::Result<String>;
}

pub(super) struct RealFsProbe;

impl FsProbe for RealFsProbe {
    fn is_file(&self, path: &str) -> bool {
        std::path::Path::new(path).is_file()
    }
    fn is_dir(&self, path: &str) -> bool {
        std::path::Path::new(path).is_dir()
    }
    fn read_to_string(&self, path: &str) -> std::io::Result<String> {
        std::fs::read_to_string(path)
    }
}

pub(super) struct PhaseContext<'a> {
    pub contract: &'a SubgoalContract,
    pub evidence: &'a str,
    pub h_content: &'a str,
    pub status: ContractStatus,
    pub coverage_complete: bool,
    pub has_interior_gap: bool,
    pub has_gap: bool,
    pub unwritten_targets: &'a [String],
    pub recon_ready_for_write: bool,
    pub has_recon_conditions: bool,
    pub pytest_inspect_pending: bool,
    pub pytest_failure_unresolved: bool,
    pub requires_structured_deliverable_early: bool,
    pub unread_source_refs: &'a [String],
    pub command_only_objective: bool,
    pub write_phase_ready: bool,
    pub auto_verify_path: &'a Option<String>,
    pub read_loop_vetoed_since_edit: bool,
    pub stuck_forced_reread_target: &'a Option<String>,
    pub mutation_satisfied: bool,
    pub pending_verify_cmd: &'a Option<String>,
    pub compile_resolved: bool,
}

pub(super) struct PhaseDecision {
    pub active_strategy: String,
    pub logs: Vec<String>,
    pub evidence_notes: Vec<String>,
}

fn ast_patch_or_surgical(evidence: &str, cleaned_ev: &str, target: &str) -> String {
    if let Some(failing_fn) = next_failing_python_repair_symbol(evidence, Some(target)) {
        let _ = cleaned_ev;
        format!("patch_function:{}:{}", target, failing_fn)
    } else {
        format!("surgical_edit:{}", target)
    }
}

fn try_pytest_inspect_pending(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> Option<PhaseDecision> {
    if !(ctx.write_phase_ready && ctx.pytest_inspect_pending) {
        return None;
    }
    let target_existing_multiline = ctx.unwritten_targets.first().is_some_and(|target| {
        !target.ends_with(".md")
            && !target.ends_with(".txt")
            && fs.is_file(target.as_str())
            && fs
                .read_to_string(target.as_str())
                .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
                .unwrap_or(false)
    });
    if target_existing_multiline
        && (!ctx.requires_structured_deliverable_early
            || ctx.unwritten_targets.first().is_some_and(|t| t.ends_with(".py")))
    {
        let target = &ctx.unwritten_targets[0];
        let cleaned_ev = strip_read_bodies_for_markers(ctx.evidence);
        let slice_attached =
            cleaned_ev.rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED).is_some_and(
                |pos| ctx.evidence[pos..].contains(&format!("[CONFORMANCE_FILE_SLICE] {}", target)),
            );
        let latest_fail_needs_unread_inspect = cleaned_ev
            .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
            .is_some_and(|pos| {
                let tail = &cleaned_ev[pos..];
                !ctx.recon_ready_for_write
                    || tail.contains("ModuleNotFoundError:")
                    || tail.contains("No module named ")
            });
        let prefer_batch = has_multi_name_or_import_fault(&cleaned_ev)
            || has_shared_pytest_failure_reason(&cleaned_ev);
        let s = if ast_test_repair_enabled()
            && !prefer_batch
            && slice_attached
            && !cleaned_ev.contains(&format!("[AST_UNADDRESSABLE_PIVOTED]:{}", target))
        {
            if let Some(failing_fn) = next_failing_python_repair_symbol(ctx.evidence, Some(target))
            {
                format!("patch_function:{}:{}", target, failing_fn)
            } else if !ctx.read_loop_vetoed_since_edit && latest_fail_needs_unread_inspect {
                format!("surgical_edit_or_inspect:{}", target)
            } else {
                format!("surgical_edit:{}", target)
            }
        } else if slice_attached && !latest_fail_needs_unread_inspect {
            format!("surgical_edit:{}", target)
        } else {
            format!("surgical_edit_or_inspect:{}", target)
        };
        let log = format!(
            "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Pytest conformance failed on existing file; locking strategy to `{}`.",
            s
        );
        return Some(PhaseDecision {
            active_strategy: s,
            logs: vec![log],
            evidence_notes: Vec::new(),
        });
    }
    Some(PhaseDecision {
        active_strategy: "inspect imported source modules (via read_file/search_code) to diagnose pytest failure, then fix deliverable".to_string(),
        logs: vec![
            "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Pytest conformance failed; allowing inspection (`read_file`/`search_code`) before editing deliverable.".to_string(),
        ],
        evidence_notes: Vec::new(),
    })
}

fn try_write_phase_ready(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> Option<PhaseDecision> {
    if !ctx.write_phase_ready {
        return None;
    }
    let target = &ctx.unwritten_targets[0];
    let cleaned_ev = strip_read_bodies_for_markers(ctx.evidence);
    let existing_on_disk = fs.is_file(target.as_str());
    let existing_multiline = existing_on_disk
        && !target.ends_with(".md")
        && !target.ends_with(".txt")
        && fs
            .read_to_string(target.as_str())
            .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
            .unwrap_or(false);
    let prior_attempt = cleaned_ev.contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        || artifact_vetoed_after_last_write(ctx.evidence);
    let mut logs = vec![format!(
        "[LOCK DEBUG] on_disk={} multiline={} prior={} structured_early={}",
        existing_on_disk,
        existing_multiline,
        prior_attempt,
        ctx.requires_structured_deliverable_early
    )];
    let allow_patch = !ctx.requires_structured_deliverable_early || target.ends_with(".py");
    let strategy = if existing_multiline && prior_attempt && allow_patch {
        let slice_attached =
            cleaned_ev.rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED).is_some_and(
                |pos| ctx.evidence[pos..].contains(&format!("[CONFORMANCE_FILE_SLICE] {}", target)),
            );
        if ctx.pytest_failure_unresolved && !ctx.read_loop_vetoed_since_edit && !slice_attached {
            format!("surgical_edit_or_inspect:{}", target)
        } else if ast_test_repair_enabled()
            && !has_multi_name_or_import_fault(&cleaned_ev)
            && !has_shared_pytest_failure_reason(&cleaned_ev)
            && ctx.pytest_failure_unresolved
            && slice_attached
            && !cleaned_ev.contains(&format!("[AST_UNADDRESSABLE_PIVOTED]:{}", target))
        {
            ast_patch_or_surgical(ctx.evidence, &cleaned_ev, target)
        } else {
            format!("surgical_edit:{}", target)
        }
    } else if existing_on_disk && prior_attempt && allow_patch {
        format!("edit_or_write:{}", target)
    } else {
        format!("write_file:{}", target)
    };
    logs.push(format!(
        "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Reconnaissance verified; forcing native deliverable strategy `{}`.",
        strategy
    ));
    Some(PhaseDecision { active_strategy: strategy, logs, evidence_notes: Vec::new() })
}

fn try_unresolved_pytest_repair(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> Option<PhaseDecision> {
    let py_file = ctx
        .contract
        .required_artifact_paths
        .first()
        .is_some_and(|a| a.path.ends_with(".py") && fs.is_file(&a.path));
    if !(ctx.pytest_failure_unresolved
        && ctx.unread_source_refs.is_empty()
        && !ctx.requires_structured_deliverable_early
        && py_file)
    {
        return None;
    }
    let target = &ctx.contract.required_artifact_paths[0].path;
    let cleaned_ev = strip_read_bodies_for_markers(ctx.evidence);
    let slice_attached =
        cleaned_ev.rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED).is_some_and(
            |pos| ctx.evidence[pos..].contains(&format!("[CONFORMANCE_FILE_SLICE] {}", target)),
        );
    let prefer_batch = has_multi_name_or_import_fault(&cleaned_ev)
        || has_shared_pytest_failure_reason(&cleaned_ev);
    let s = if ast_test_repair_enabled()
        && !prefer_batch
        && slice_attached
        && !cleaned_ev.contains(&format!("[AST_UNADDRESSABLE_PIVOTED]:{}", target))
    {
        ast_patch_or_surgical(ctx.evidence, &cleaned_ev, target)
    } else if slice_attached {
        format!("surgical_edit:{}", target)
    } else {
        format!("surgical_edit_or_inspect:{}", target)
    };
    let log = format!(
        "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Unresolved pytest conformance failure on `{}`; forcing `{}`.",
        target, s
    );
    Some(PhaseDecision { active_strategy: s, logs: vec![log], evidence_notes: Vec::new() })
}

fn try_auto_verify_read(ctx: &PhaseContext<'_>) -> Option<PhaseDecision> {
    if !(ctx.auto_verify_path.is_some()
        && ctx.unwritten_targets.is_empty()
        && ctx.mutation_satisfied)
    {
        return None;
    }
    let p = ctx.auto_verify_path.clone().unwrap_or_default();
    let log = format!(
        "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Artifact written; forcing verification read `read_file:{}` before halt.",
        // HARDENING: after this verification read succeeds, call
        p
    );
    let mut evidence_notes = Vec::new();
    let since_write_start = last_artifact_mutation_offset(ctx.evidence, &p);
    if !ctx.evidence[since_write_start..].contains(&format!("[VERIFY_READ_PENDING] {}", p)) {
        evidence_notes.push(format!(
            "\n[VERIFY_READ_PENDING] {}\n[NODE PHASE] The artifact was written. Read it back now so its claims can be paired with READ_OK evidence; halt only after that.\n",
            p
        ));
    }
    Some(PhaseDecision {
        active_strategy: format!("read_file:{}", p),
        logs: vec![log],
        evidence_notes,
    })
}

fn try_citation_preflight(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> Option<PhaseDecision> {
    let report_deliverable = ctx
        .contract
        .required_artifact_paths
        .first()
        .is_some_and(|a| a.path.ends_with(".md") || a.path.ends_with(".txt"));
    let has_rs_or_dir_read = ctx.contract.conditions.iter().any(|c| match c {
        crate::completion_engine::CompletionCondition::ReadPathAcquired { path }
        | crate::completion_engine::CompletionCondition::ReadFullPathAcquired { path } => {
            path.ends_with(".rs") || fs.is_dir(path)
        }
        _ => false,
    });
    if !(ctx.contract.is_mutation_task
        && !ctx.contract.required_artifact_paths.is_empty()
        && ctx.unwritten_targets.is_empty()
        && ctx.mutation_satisfied
        && artifact_vetoed_after_last_write(ctx.evidence)
        && citation_veto_pending(ctx.evidence)
        && !grep_evidence_present(ctx.evidence)
        && ctx.evidence.matches("[CITATION PREFLIGHT]").count() < 2
        && report_deliverable
        && has_rs_or_dir_read)
    {
        return None;
    }
    let targets: Vec<String> = ctx
        .contract
        .conditions
        .iter()
        .filter_map(|c| match c {
            crate::completion_engine::CompletionCondition::ReadPathAcquired { path }
            | crate::completion_engine::CompletionCondition::ReadFullPathAcquired { path } => {
                Some(path.clone())
            }
            _ => None,
        })
        .collect();
    let has_dir = targets.is_empty() || targets.iter().any(|t| fs.is_dir(t));
    let cmd = if targets.is_empty() {
        "grep -rn --include=\"*.rs\" \"^fn \\|^pub fn \\|^pub(crate) fn \" crates/runtime_core/src"
            .to_string()
    } else if has_dir {
        format!(
            "grep -rn --include=\"*.rs\" \"^fn \\|^pub fn \\|^pub(crate) fn \" {}",
            targets.join(" ")
        )
    } else {
        format!("grep -n \"^fn \\|^pub fn \\|^pub(crate) fn \" {}", targets.join(" "))
    };
    Some(PhaseDecision {
        active_strategy: format!("execute_command:{}", cmd),
        logs: vec![format!(
            "\x1b[1;35m>> [CORTEX CITATION PRE-FLIGHT]\x1b[0m Prior write vetoed for unverified citations; forcing `{}`.",
            cmd
        )],
        evidence_notes: vec![format!(
            "\n[CITATION PREFLIGHT] The prior write was vetoed for unverified line citations and no grep -n evidence exists. Run this exact command to obtain authoritative function line numbers before the next write:\n`{}`\n",
            cmd
        )],
    })
}

fn try_critic_veto_post_progress(ctx: &PhaseContext<'_>) -> Option<PhaseDecision> {
    if ctx.unwritten_targets.is_empty()
        && ctx.mutation_satisfied
        && !ctx.pytest_inspect_pending
        && !ctx.pytest_failure_unresolved
        && crate::evidence_ledger::critic_vetoed_non_halt_after_progress(ctx.evidence) == Some(true)
    {
        return Some(PhaseDecision {
            active_strategy: "execute_command".to_string(),
            logs: vec![concat!(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m ",
                "Critic requested command run; forcing `execute_command`."
            )
            .to_string()],
            evidence_notes: Vec::new(),
        });
    }
    if (ctx.contract.is_mutation_task || !ctx.contract.required_artifact_paths.is_empty())
        && ctx.unwritten_targets.is_empty()
        && ctx.mutation_satisfied
        && ctx.compile_resolved
        && !ctx.contract.required_artifact_paths.is_empty()
        && critic_veto_demands_halt(ctx.evidence)
        && !crate::evidence_ledger::EvidenceLedger::from_evidence(ctx.evidence)
            .facts(None)
            .mission_verify_failed_after_last_write
        && crate::completion_engine::SubgoalCompletionEngine::reconnaissance_complete(
            ctx.contract,
            ctx.evidence,
            1.0,
        )
    {
        return Some(PhaseDecision {
            active_strategy: "halt".to_string(),
            logs: vec![
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Critic demanded halt after anti-redundant-read veto; forcing `halt`.".to_string(),
            ],
            evidence_notes: vec![String::from(
                "\n[NODE PHASE] All required reads and writes are already evidenced. The required next action is `halt` with a complete summary of THIS node's findings.\n",
            )],
        });
    }
    None
}

fn is_structured_config_or_data_path(path: &str) -> bool {
    let lower = path.trim().trim_matches(['`', '"', '\'']).to_ascii_lowercase();
    let Some((_, ext)) = lower.rsplit_once('.') else {
        return false;
    };
    matches!(ext, "toml" | "json" | "yaml" | "yml" | "ini" | "cfg" | "csv" | "xml")
}

fn try_artifact_veto_rewrite(ctx: &PhaseContext<'_>) -> Option<PhaseDecision> {
    let target = ctx.contract.required_artifact_paths.first()?.path.as_str();
    let has_patch_condition = ctx.contract.conditions.iter().any(|c| {
        matches!(
            c,
            crate::completion_engine::CompletionCondition::PatchMarkerAcquired
                | crate::completion_engine::CompletionCondition::PatchPathAcquired { .. }
        )
    });
    let veto_or_verify_fail = crate::evidence_ledger::EvidenceLedger::from_evidence(ctx.evidence)
        .facts(None)
        .mission_verify_failed_after_last_write
        || (artifact_vetoed_after_last_write(ctx.evidence)
            && !critic_veto_demands_halt(ctx.evidence));
    if !((ctx.contract.is_mutation_task || !ctx.contract.required_artifact_paths.is_empty())
        && ctx.unwritten_targets.is_empty()
        && ctx.mutation_satisfied
        && veto_or_verify_fail
        && !rejection_requests_more_evidence(ctx.evidence)
        && !has_patch_condition
        && !crate::cortical::source_ref::is_code_or_test_path(target)
        && !is_structured_config_or_data_path(target)
        && artifact_rewrite_available(ctx.evidence, target))
    {
        return None;
    }
    use crate::evidence_ledger::{ControlSignal, EvidenceEvent};

    let cleaned = strip_read_bodies_for_markers(ctx.evidence);
    let records = crate::evidence_ledger::parse_records(&cleaned);
    let (reject_kind, reject_text) = records
        .iter()
        .rev()
        .find(|rec| {
            matches!(
                rec.event,
                EvidenceEvent::CriticVeto { .. } | EvidenceEvent::HaltRejected { .. }
            )
        })
        .map(|rec| {
            let kind = match rec.event {
                EvidenceEvent::CriticVeto { .. } => "rejected by the Adversarial Critic",
                _ => "not accepted by deterministic completion verification",
            };
            (kind, rec.header.trim_start().chars().take(6000).collect::<String>())
        })
        .unwrap_or(("rejected", String::new()));
    let last_ok = records
        .iter()
        .rposition(|rec| {
            matches!(
                rec.event,
                EvidenceEvent::WriteOk { .. }
                    | EvidenceEvent::ReadOk { .. }
                    | EvidenceEvent::ReadChunkOk { .. }
                    | EvidenceEvent::CmdOk { .. }
                    | EvidenceEvent::SearchCodeOk { .. }
            )
        })
        .unwrap_or(0);
    let tail_since_ok = &records[last_ok..];
    let mut evidence_notes = Vec::new();
    let has_artifact_note = tail_since_ok.iter().any(|rec| {
        matches!(
            &rec.event,
            EvidenceEvent::NodePhase { message } if message.starts_with("The artifact")
        )
    });
    if !has_artifact_note {
        evidence_notes.push(format!(
            "\n[NODE PHASE] The artifact `{}` was {}. Reason: {}\nWrite a substantially revised, complete report in `{}` using the newly gathered evidence (do NOT re-emit the previous draft); re-read after rewriting and do NOT propose halt until it is accepted.\n",
            target, reject_kind, reject_text, target
        ));
    } else if tail_since_ok.iter().any(|rec| matches!(rec.event, EvidenceEvent::LoopVeto { .. }))
        && !tail_since_ok.iter().any(|rec| {
            matches!(
                rec.event,
                EvidenceEvent::Signal { signal: ControlSignal::WriteRewriteRequired, .. }
            )
        })
    {
        evidence_notes.push(format!(
            "\n[WRITE_REWRITE_REQUIRED] Your previous `write_file` content for `{}` was identical to an earlier draft and blocked by anti-loop. Synthesize a completely new, detailed report from the [READ_CHUNK_OK]/[READ_OK]/[CMD_OK] evidence now.\n",
            target
        ));
    }
    Some(PhaseDecision {
        active_strategy: format!("write_file:{}", target),
        logs: vec![format!(
            "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Critic rejected artifact; forcing correction `write_file:{}`.",
            target
        )],
        evidence_notes,
    })
}

fn try_pending_verify_cmd(ctx: &PhaseContext<'_>) -> Option<PhaseDecision> {
    if !((ctx.contract.is_mutation_task || !ctx.contract.required_artifact_paths.is_empty())
        && ctx.unwritten_targets.is_empty()
        && ctx.mutation_satisfied
        && !ctx.pytest_inspect_pending
        && !ctx.pytest_failure_unresolved
        && ctx.pending_verify_cmd.is_some())
    {
        return None;
    }
    let clean_ev = strip_read_bodies_for_markers(ctx.evidence);
    let last_mut = last_mutation_offset(&clean_ev);
    if has_actionable_cmd_failure(&clean_ev[last_mut..]) {
        return Some(PhaseDecision {
            active_strategy: post_write_cmd_repair_strategy(
                ctx.contract,
                &clean_ev,
                last_mut,
                ctx.h_content,
            ),
            logs: Vec::new(),
            evidence_notes: Vec::new(),
        });
    }
    let cmd = ctx.pending_verify_cmd.clone().unwrap_or_default();
    let strategy = if cmd.is_empty() {
        "execute_command".to_string()
    } else {
        format!("execute_command:{}", cmd)
    };
    let marker = if cmd.is_empty() {
        "[VERIFY_CMD_PHASE]".to_string()
    } else {
        format!("[VERIFY_CMD_PHASE] {}", cmd)
    };
    let mut evidence_notes = Vec::new();
    if !ctx.evidence.contains(&marker) {
        let note = if cmd.is_empty() {
            "execute the actual shell command from the objective (never emit command='execute_command')"
        } else {
            "execute this verification command"
        };
        evidence_notes.push(format!(
            "\n{} (Deliverable conforms; {} via `execute_command` before halting.)\n",
            marker, note
        ));
    }
    let log = format!(
        "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Artifact write/conformance complete; forcing verification command `{}`.",
        strategy
    );
    Some(PhaseDecision { active_strategy: strategy, logs: vec![log], evidence_notes })
}

fn try_completion_halt(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> Option<PhaseDecision> {
    if (ctx.contract.is_mutation_task || !ctx.contract.required_artifact_paths.is_empty())
        && ctx.unwritten_targets.is_empty()
        && !ctx.pytest_inspect_pending
        && !ctx.pytest_failure_unresolved
        && ctx.mutation_satisfied
        && ctx.compile_resolved
        && (!halt_rejected_since_last_write(ctx.evidence)
            || critic_vetoed_halt_reasoning_only(ctx.evidence)
            || (super::ignite::only_pass_count_rejected(ctx.evidence)
                && halt_rejection_count(ctx.evidence) < 3))
        && crate::evidence_ledger::critic_vetoed_non_halt_after_progress(ctx.evidence).is_none()
        && write_halt_conditions_satisfied(ctx.contract, ctx.evidence)
    {
        return Some(PhaseDecision {
            active_strategy: "halt".to_string(),
            logs: vec![
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Mutation complete; forcing `halt` strategy for synthesis.".to_string(),
            ],
            evidence_notes: vec![String::from(
                "\n[NODE PHASE] Your node's mutation criteria are satisfied. The required next action is `halt`, and the halt text must summarize THIS node's findings only. Do NOT reference any other node's deliverable.\n",
            )],
        });
    }

    let recon_done = crate::completion_engine::SubgoalCompletionEngine::reconnaissance_complete(
        ctx.contract,
        ctx.evidence,
        1.0,
    );
    let has_unmet_command = ctx.contract.conditions.iter().any(|c| {
        matches!(
            c,
            crate::completion_engine::CompletionCondition::CommandMarkerAcquired
                | crate::completion_engine::CompletionCondition::CommandExecutionVerified { .. }
        ) && !crate::cortical::contract_advance::condition_is_met(c, ctx.evidence)
    });
    if recon_done
        && has_unmet_command
        && ctx.coverage_complete
        && (!ctx.has_interior_gap && !ctx.has_gap)
    {
        let cmd = ctx.pending_verify_cmd.clone().unwrap_or_default();
        let strategy = if cmd.is_empty() {
            "execute_command".to_string()
        } else {
            format!("execute_command:{}", cmd)
        };
        let marker = if cmd.is_empty() {
            "[VERIFY_CMD_PHASE]".to_string()
        } else {
            format!("[VERIFY_CMD_PHASE] {}", cmd)
        };
        let mut evidence_notes = Vec::new();
        if !ctx.evidence.contains(&marker) {
            let note = if cmd.is_empty() {
                "execute the actual shell command from the objective (never emit command='execute_command')"
            } else {
                "execute this verification command"
            };
            evidence_notes.push(format!(
                "\n{} (Reconnaissance complete; {} via `execute_command` before halting.)\n",
                marker, note
            ));
        }
        return Some(PhaseDecision {
            active_strategy: strategy.clone(),
            logs: vec![format!(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Reconnaissance complete; forcing command `{}`.",
                strategy
            )],
            evidence_notes,
        });
    }
    let recon_halt_ready = ctx.coverage_complete
        && !has_unmet_command
        && ctx.compile_resolved
        && (!ctx.contract.is_mutation_task || ctx.mutation_satisfied)
        && ((ctx.contract.read_only && ctx.unwritten_targets.is_empty())
            || (ctx.unwritten_targets.is_empty()
                && (!ctx.contract.is_mutation_task
                    || !ctx.contract.required_artifact_paths.is_empty())))
        && recon_done
        && !(halt_rejected_since_last_evidence(ctx.evidence)
            && halt_rejection_count(ctx.evidence) < 2)
        && !(!ctx.contract.required_artifact_paths.is_empty()
            && (!ctx.contract.required_artifact_paths.iter().all(|a| fs.is_file(&a.path))
                || rejection_without_later_write(ctx.evidence)))
        && !rejection_requests_more_evidence(ctx.evidence)
        && (!ctx.has_interior_gap && !ctx.has_gap);

    if recon_halt_ready {
        return Some(PhaseDecision {
            active_strategy: "halt".to_string(),
            logs: vec![
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Reconnaissance complete; forcing `halt` strategy for synthesis.".to_string(),
            ],
            evidence_notes: vec![String::from(
                "\n[NODE PHASE] Your node's read/inspect criteria are satisfied. The required next action is `halt`, and the halt text must summarize THIS node's findings only. Do NOT reference any other node's deliverable; do not say 'the next step is to write X'.\n",
            )],
        });
    }

    if ctx.status == ContractStatus::Satisfied
        && ctx.unwritten_targets.is_empty()
        && ctx.coverage_complete
        && ctx.compile_resolved
        && (!ctx.has_interior_gap && !ctx.has_gap)
        && recon_done
        && should_reforce_halt_after_rejection(ctx.evidence, ctx.contract.read_only)
    {
        return Some(PhaseDecision {
            active_strategy: "halt".to_string(),
            logs: Vec::new(),
            evidence_notes: Vec::new(),
        });
    }

    if ctx.status == ContractStatus::Satisfied
        && !ctx.contract.is_mutation_task
        && ctx.contract.required_artifact_paths.is_empty()
        && ctx.unwritten_targets.is_empty()
        && ctx.compile_resolved
        && !ctx.pytest_inspect_pending
        && !ctx.pytest_failure_unresolved
        && (!ctx.has_interior_gap && !ctx.has_gap)
        && !halt_rejected_since_last_evidence(ctx.evidence)
        && !rejection_requests_more_evidence(ctx.evidence)
        && write_halt_conditions_satisfied(ctx.contract, ctx.evidence)
    {
        return Some(PhaseDecision {
            active_strategy: "halt".to_string(),
            logs: vec![
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Contract satisfied; forcing `halt` strategy for synthesis.".to_string(),
            ],
            evidence_notes: vec![String::from(
                "\n[NODE PHASE] All contract conditions are satisfied. The required next action is `halt`, reporting ONLY observed physical results from this node.\n",
            )],
        });
    }
    None
}

fn try_expected_failure(ctx: &PhaseContext<'_>) -> Option<PhaseDecision> {
    if !ctx.unwritten_targets.is_empty() {
        return None;
    }
    let unmet = ctx.contract.conditions.iter().any(|c| {
        matches!(c, crate::completion_engine::CompletionCondition::ExpectedFailureEvidenced)
            && !crate::cortical::contract_advance::condition_is_met(c, ctx.evidence)
    });
    if !unmet {
        return None;
    }
    let obj_head = ctx
        .contract
        .objective
        .split("\nROOT DIRECTIVE CONTEXT:")
        .next()
        .unwrap_or(&ctx.contract.objective);
    let rs_target = obj_head
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| {
                !c.is_ascii_alphanumeric() && c != '.' && c != '/' && c != '_' && c != '-'
            })
        })
        .find(|w| w.ends_with(".rs"));
    let suggested_cmd = if obj_head.to_ascii_lowercase().contains("rustc") {
        rs_target.map(|p| format!("rustc {}", p))
    } else {
        None
    };
    let note = match &suggested_cmd {
        Some(cmd) => format!(
            "\n[NODE PHASE] ExpectedFailureEvidenced is unmet. Run `{}` directly via `execute_command` with NO pipes, NO `||`, NO `;`, NO `2>&1`, and NO `>` redirections so non-zero exit status and STDERR are captured physically; write any report file afterward with `write_file`.\n",
            cmd
        ),
        None => "\n[NODE PHASE] ExpectedFailureEvidenced is unmet. Execute the failing command directly via `execute_command` with NO pipes, NO `||`, NO `;`, NO `2>&1`, and NO `>` redirections so non-zero exit status and STDERR are captured physically.\n".to_string(),
    };
    let mut evidence_notes = Vec::new();
    let has_expected_fail_note =
        crate::evidence_ledger::EvidenceLedger::from_evidence(ctx.evidence).events().iter().any(
            |ev| {
                matches!(
                    ev,
                    crate::evidence_ledger::EvidenceEvent::NodePhase { message }
                        if message.starts_with("ExpectedFailureEvidenced is unmet.")
                )
            },
        );
    if !has_expected_fail_note {
        evidence_notes.push(note);
    }
    let strat = match suggested_cmd {
        Some(cmd) => format!("execute_command:{}", cmd),
        None => "execute_command".to_string(),
    };
    Some(PhaseDecision {
        active_strategy: strat.clone(),
        logs: vec![format!(
            "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m ExpectedFailureEvidenced unmet; forcing `{}`.",
            strat
        )],
        evidence_notes,
    })
}

fn try_compile_remediation(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> Option<PhaseDecision> {
    if !(!ctx.compile_resolved
        && !ctx.command_only_objective
        && ctx.unwritten_targets.is_empty()
        && !ctx.contract.required_artifact_paths.is_empty())
    {
        return None;
    }
    let target = ctx
        .contract
        .required_artifact_paths
        .iter()
        .map(|a| a.path.as_str())
        .find(|p| p.ends_with(".rs"))
        .unwrap_or(&ctx.contract.required_artifact_paths[0].path);
    let strat = if fs.is_file(target) {
        format!("edit_or_write:{}", target)
    } else {
        format!("write_file:{}", target)
    };
    Some(PhaseDecision {
        active_strategy: strat.clone(),
        logs: vec![format!(
            "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Compile remediation active; forcing `{}`.",
            strat
        )],
        evidence_notes: Vec::new(),
    })
}

pub(super) fn decide_phase_strategy(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> PhaseDecision {
    if let Some(ref reread_path) = ctx.stuck_forced_reread_target {
        let s = format!("read_file:{}", reread_path);
        return PhaseDecision {
            active_strategy: s.clone(),
            logs: vec![format!(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Honoring [STUCK_FORCED_REREAD]; forcing `{}`.",
                s
            )],
            evidence_notes: Vec::new(),
        };
    }
    if ctx.command_only_objective && !ctx.unwritten_targets.is_empty() {
        return PhaseDecision {
            active_strategy: "execute_command".to_string(),
            logs: vec![
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Objective restricts execution to execute_command; forcing `execute_command`.".to_string(),
            ],
            evidence_notes: Vec::new(),
        };
    }
    if let Some(decision) =
        try_pytest_inspect_pending(ctx, fs).or_else(|| try_write_phase_ready(ctx, fs))
    {
        return decision;
    }
    if !ctx.unread_source_refs.is_empty()
        && (ctx.recon_ready_for_write || !ctx.has_recon_conditions)
    {
        let ref_path = &ctx.unread_source_refs[0];
        let s = format!("read_file:{}", ref_path);
        return PhaseDecision {
            active_strategy: s.clone(),
            logs: vec![format!(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Unread referenced source `{}`; forcing `{}` before write.",
                ref_path, s
            )],
            evidence_notes: Vec::new(),
        };
    }
    try_unresolved_pytest_repair(ctx, fs)
        .or_else(|| try_auto_verify_read(ctx))
        .or_else(|| try_citation_preflight(ctx, fs))
        .or_else(|| try_critic_veto_post_progress(ctx))
        .or_else(|| try_artifact_veto_rewrite(ctx))
        .or_else(|| try_pending_verify_cmd(ctx))
        .or_else(|| try_completion_halt(ctx, fs))
        .or_else(|| try_expected_failure(ctx))
        .or_else(|| try_compile_remediation(ctx, fs))
        .unwrap_or_else(|| PhaseDecision {
            active_strategy: ctx.h_content.to_string(),
            logs: Vec::new(),
            evidence_notes: Vec::new(),
        })
}

#[cfg(test)]
mod a4_phase_guard_tests {
    use super::{decide_phase_strategy, FsProbe, PhaseContext};
    use crate::completion_engine::{ArtifactSpec, CompletionCondition as CC, SubgoalContract};
    use crate::contract_status::ContractStatus;

    struct DummyFs;
    impl FsProbe for DummyFs {
        fn is_file(&self, _path: &str) -> bool { true }
        fn is_dir(&self, _path: &str) -> bool { false }
        fn read_to_string(&self, _path: &str) -> std::io::Result<String> { Ok(String::new()) }
    }

    #[test]
    fn patch_and_config_targets_do_not_trigger_report_rewrite_and_unread_artifact_forces_verify_read() {
        let contract = SubgoalContract {
            node_id: "task_1".to_string(),
            objective: "Create config.toml and config.json, patch both, then read both files and verify".to_string(),
            conditions: vec![
                CC::ReadPathAcquired { path: "tmp/stress/a4/config.toml".to_string() },
                CC::ReadPathAcquired { path: "tmp/stress/a4/config.json".to_string() },
                CC::WritePathAcquired { path: "tmp/stress/a4/config.toml".to_string() },
                CC::WritePathAcquired { path: "tmp/stress/a4/config.json".to_string() },
                CC::PatchPathAcquired {
                    kind: "ANY_PATCH".to_string(),
                    path: "tmp/stress/a4/config.toml".to_string(),
                    function_name: None,
                },
                CC::PatchPathAcquired {
                    kind: "ANY_PATCH".to_string(),
                    path: "tmp/stress/a4/config.json".to_string(),
                    function_name: None,
                },
            ],
            is_mutation_task: true,
            read_only: false,
            required_artifact_paths: vec![
                ArtifactSpec { path: "tmp/stress/a4/config.toml".to_string(), reason: "toml".to_string() },
                ArtifactSpec { path: "tmp/stress/a4/config.json".to_string(), reason: "json".to_string() },
            ],
        };
        let ev = concat!(
            "[WRITE_OK] tmp/stress/a4/config.toml
",
            "[WRITE_OK] tmp/stress/a4/config.json
",
            "[DIFF_PATCH_OK] Applied changes to tmp/stress/a4/config.json
",
            "[DIFF_PATCH_OK] Applied changes to tmp/stress/a4/config.toml
",
            "[READ_OK] tmp/stress/a4/config.toml
retries = 5
",
            "[CRITIC_VETO] no READ_OK for config.json exists yet.
",
        );
        let auto_verify = Some("tmp/stress/a4/config.json".to_string());
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "diff_patch:tmp/stress/a4/config.json",
                status: ContractStatus::PartialEvidence,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: false,
                has_recon_conditions: true,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &auto_verify,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &None,
                mutation_satisfied: true,
                pending_verify_cmd: &None,
                compile_resolved: true,
            },
            &DummyFs,
        );
        assert_eq!(decision.active_strategy, "read_file:tmp/stress/a4/config.json");

        // Even with auto_verify_path = None, try_artifact_veto_rewrite must NOT force write_file:config.toml.
        let decision_no_auto = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "halt",
                status: ContractStatus::PartialEvidence,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: false,
                has_recon_conditions: true,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &None,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &None,
                mutation_satisfied: true,
                pending_verify_cmd: &None,
                compile_resolved: true,
            },
            &DummyFs,
        );
        assert_ne!(decision_no_auto.active_strategy, "write_file:tmp/stress/a4/config.toml");
    }
}

#[cfg(test)]
mod tests {
    use super::{decide_phase_strategy, FsProbe, PhaseContext};
    use crate::completion_engine::{ArtifactSpec, CompletionCondition as CC, SubgoalContract};
    use crate::contract_status::ContractEvaluator;

    struct FakeFs<'a> {
        files: &'a [&'a str],
        dirs: &'a [&'a str],
        read_result: Option<&'a str>,
    }

    impl FsProbe for FakeFs<'_> {
        fn is_file(&self, path: &str) -> bool {
            self.files.contains(&path)
        }
        fn is_dir(&self, path: &str) -> bool {
            self.dirs.contains(&path)
        }
        fn read_to_string(&self, _path: &str) -> std::io::Result<String> {
            match self.read_result {
                Some(body) => Ok(body.to_string()),
                None => {
                    Err(std::io::Error::new(std::io::ErrorKind::NotFound, "simulated read failure"))
                }
            }
        }
    }

    fn base_contract(path: &str, conds: Vec<CC>) -> SubgoalContract {
        SubgoalContract {
            node_id: "task_1".to_string(),
            objective: format!("Create and patch {path}"),
            conditions: conds,
            is_mutation_task: true,
            read_only: false,
            required_artifact_paths: vec![ArtifactSpec {
                path: path.to_string(),
                reason: "test".to_string(),
            }],
        }
    }

    #[test]
    fn unmet_patch_with_critic_demands_halt_does_not_force_halt() {
        let p = "tmp/stress/a4/config.toml";
        let contract = base_contract(
            p,
            vec![
                CC::WritePathAcquired { path: p.to_string() },
                CC::PatchPathAcquired {
                    kind: "ANY_PATCH".to_string(),
                    path: p.to_string(),
                    function_name: None,
                },
            ],
        );
        let ev = "[WRITE_OK] tmp/stress/a4/config.toml\n\
                  [READ_OK] tmp/stress/a4/config.toml\n\
                  [CRITIC_VETO] anti-redundant-read; proceed directly to halt.\n";
        let status = ContractEvaluator::evaluate(&contract, ev, 0.5);
        let none_opt: Option<String> = None;
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "diff_patch:tmp/stress/a4/config.toml",
                status,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: true,
                has_recon_conditions: true,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &none_opt,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: false,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[p], dirs: &[], read_result: Some("retries = 3\n") },
        );
        assert_eq!(decision.active_strategy, "diff_patch:tmp/stress/a4/config.toml");
        assert!(decision.evidence_notes.is_empty());
    }

    #[test]
    fn unmet_patch_with_recon_complete_does_not_force_halt() {
        let p = "tmp/stress/a4/config.toml";
        let contract = base_contract(
            p,
            vec![
                CC::ReadPathAcquired { path: p.to_string() },
                CC::WritePathAcquired { path: p.to_string() },
                CC::PatchPathAcquired {
                    kind: "DIFF_PATCH_OK".to_string(),
                    path: p.to_string(),
                    function_name: None,
                },
            ],
        );
        let ev = "[WRITE_OK] tmp/stress/a4/config.toml\n\
                  [READ_OK] tmp/stress/a4/config.toml\n";
        let status = ContractEvaluator::evaluate(&contract, ev, 1.0);
        let none_opt: Option<String> = None;
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "diff_patch:tmp/stress/a4/config.toml",
                status,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: true,
                has_recon_conditions: true,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &none_opt,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: false,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[p], dirs: &[], read_result: Some("retries = 3\n") },
        );
        assert_eq!(decision.active_strategy, "diff_patch:tmp/stress/a4/config.toml");
        assert!(decision.evidence_notes.is_empty());
    }

    #[test]
    fn mutation_satisfied_and_all_checks_met_forces_halt() {
        let p = "tmp/stress/a4/config.toml";
        let contract = base_contract(p, vec![CC::WritePathAcquired { path: p.to_string() }]);
        let ev = "[WRITE_OK] tmp/stress/a4/config.toml\n";
        let status = ContractEvaluator::evaluate(&contract, ev, 1.0);
        let none_opt: Option<String> = None;
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "write_file:tmp/stress/a4/config.toml",
                status,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: true,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &none_opt,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: true,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[p], dirs: &[], read_result: Some("retries = 5\n") },
        );
        assert_eq!(decision.active_strategy, "halt");
        assert_eq!(decision.logs.len(), 1);
        assert!(decision.logs[0].contains("Mutation complete"));
        assert_eq!(decision.evidence_notes.len(), 1);
        assert!(decision.evidence_notes[0].contains("mutation criteria are satisfied"));
    }

    #[test]
    fn earlier_rule_wins_when_multiple_rules_match() {
        let p = "src/out.rs";
        let contract = base_contract(p, vec![CC::WritePathAcquired { path: p.to_string() }]);
        let ev = "";
        let status = ContractEvaluator::evaluate(&contract, ev, 0.5);
        let reread = Some("src/a.rs".to_string());
        let none_opt: Option<String> = None;
        let unwritten = vec![p.to_string()];
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "write_file:src/out.rs",
                status,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &unwritten,
                recon_ready_for_write: true,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: true,
                write_phase_ready: true,
                auto_verify_path: &none_opt,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &reread,
                mutation_satisfied: false,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[], dirs: &[], read_result: None },
        );
        assert_eq!(decision.active_strategy, "read_file:src/a.rs");
        assert!(decision.logs.iter().any(|l| l.contains("STUCK_FORCED_REREAD")));
    }

    #[test]
    fn fs_read_failure_preserves_existing_write_phase_behavior() {
        let p = "src/lib.rs";
        let contract = base_contract(p, vec![CC::WritePathAcquired { path: p.to_string() }]);
        let ev = "[WRITE_CONFORMANCE_FAILED] check failed\n";
        let status = ContractEvaluator::evaluate(&contract, ev, 0.5);
        let none_opt: Option<String> = None;
        let unwritten = vec![p.to_string()];
        let ctx = PhaseContext {
            contract: &contract,
            evidence: ev,
            h_content: "write_file:src/lib.rs",
            status,
            coverage_complete: true,
            has_interior_gap: false,
            has_gap: false,
            unwritten_targets: &unwritten,
            recon_ready_for_write: true,
            has_recon_conditions: false,
            pytest_inspect_pending: false,
            pytest_failure_unresolved: false,
            requires_structured_deliverable_early: false,
            unread_source_refs: &[],
            command_only_objective: false,
            write_phase_ready: true,
            auto_verify_path: &none_opt,
            read_loop_vetoed_since_edit: false,
            stuck_forced_reread_target: &none_opt,
            mutation_satisfied: false,
            pending_verify_cmd: &none_opt,
            compile_resolved: true,
        };

        let on_err =
            decide_phase_strategy(&ctx, &FakeFs { files: &[p], dirs: &[], read_result: None });
        assert_eq!(on_err.active_strategy, "edit_or_write:src/lib.rs");

        let on_multiline = decide_phase_strategy(
            &ctx,
            &FakeFs {
                files: &[p],
                dirs: &[],
                read_result: Some("1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n"),
            },
        );
        assert_eq!(on_multiline.active_strategy, "surgical_edit:src/lib.rs");
    }

    #[test]
    fn deferred_evidence_note_and_log_match_original_branch_order() {
        let p = "tmp/report.md";
        let contract = base_contract(p, vec![CC::WritePathAcquired { path: p.to_string() }]);
        let auto_verify = Some(p.to_string());
        let none_opt: Option<String> = None;

        let ev_first = "[WRITE_OK] tmp/report.md\n";
        let d1 = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev_first,
                h_content: "halt",
                status: ContractEvaluator::evaluate(&contract, ev_first, 1.0),
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: true,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &auto_verify,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: true,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[p], dirs: &[], read_result: Some("report") },
        );
        assert_eq!(d1.active_strategy, "read_file:tmp/report.md");
        assert_eq!(d1.logs.len(), 1);
        assert!(d1.logs[0].contains("forcing verification read"));
        assert_eq!(d1.evidence_notes.len(), 1);
        assert!(d1.evidence_notes[0].contains("[VERIFY_READ_PENDING] tmp/report.md"));

        // Re-running after applying the deferred note must not emit a duplicate marker.
        let ev_second = format!("{ev_first}{}", d1.evidence_notes[0]);
        let d2 = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: &ev_second,
                h_content: "halt",
                status: ContractEvaluator::evaluate(&contract, &ev_second, 1.0),
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: true,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &auto_verify,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: true,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[p], dirs: &[], read_result: Some("report") },
        );
        assert_eq!(d2.active_strategy, "read_file:tmp/report.md");
        assert!(d2.evidence_notes.is_empty());
    }

    #[test]
    fn unresolved_compile_remediation_never_forces_halt() {
        let p = "tmp/stress/a2/lib.rs";
        let contract = base_contract(p, vec![CC::WritePathAcquired { path: p.to_string() }]);
        let ev = "[WRITE_OK] tmp/stress/a2/lib.rs\n[COMPILE_FAIL_ITERATION 1]\n";
        let status = ContractEvaluator::evaluate(&contract, ev, 1.0);
        let none_opt: Option<String> = None;
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "write_file:tmp/stress/a2/lib.rs",
                status,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: true,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &none_opt,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: true,
                pending_verify_cmd: &none_opt,
                compile_resolved: false,
            },
            &FakeFs { files: &[p], dirs: &[], read_result: Some("pub fn broken() {") },
        );
        assert_ne!(decision.active_strategy, "halt");
        assert_eq!(decision.active_strategy, "edit_or_write:tmp/stress/a2/lib.rs");
    }

    #[test]
    fn unwritten_target_defers_expected_failure() {
        let p = "tmp/stress/a6/broken.rs";
        let contract = SubgoalContract {
            node_id: "task_1".to_string(),
            objective: "Create tmp/stress/a6/broken.rs then compile it with rustc".to_string(),
            conditions: vec![
                CC::WritePathAcquired { path: p.to_string() },
                CC::ExpectedFailureEvidenced,
                CC::HaltDelivered,
            ],
            is_mutation_task: true,
            read_only: false,
            required_artifact_paths: vec![ArtifactSpec {
                path: p.to_string(),
                reason: "test".to_string(),
            }],
        };
        let ev = "";
        let status = ContractEvaluator::evaluate(&contract, ev, 0.5);
        let none_opt: Option<String> = None;
        let unwritten = vec![p.to_string()];
        let decision = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "write_file:tmp/stress/a6/broken.rs",
                status,
                coverage_complete: true,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &unwritten,
                recon_ready_for_write: true,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &none_opt,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &none_opt,
                mutation_satisfied: false,
                pending_verify_cmd: &none_opt,
                compile_resolved: true,
            },
            &FakeFs { files: &[], dirs: &[], read_result: None },
        );
        assert_eq!(decision.active_strategy, "write_file:tmp/stress/a6/broken.rs");
    }

    #[test]
    fn command_only_pending_does_not_force_halt() {
        let contract = SubgoalContract {
            node_id: "task_2".to_string(),
            objective: "Compile lib.rs and report the pass count.".to_string(),
            conditions: vec![CC::CommandExecutionVerified {
                command: "rustc --test lib.rs -o lib_test && ./lib_test".to_string(),
            }],
            is_mutation_task: false,
            read_only: false,
            required_artifact_paths: Vec::new(),
        };
        let ev = "";
        let status = ContractEvaluator::evaluate(&contract, ev, 0.51);
        let d = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "execute_command:rustc --test lib.rs -o lib_test && ./lib_test",
                status,
                coverage_complete: false,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: false,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &None,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &None,
                mutation_satisfied: false,
                pending_verify_cmd: &None,
                compile_resolved: true,
            },
            &FakeFs { files: &[], dirs: &[], read_result: None },
        );
        assert_ne!(d.active_strategy, "halt");
    }

    #[test]
    fn command_only_satisfied_with_zero_reads_forces_halt() {
        let contract = SubgoalContract {
            node_id: "task_2".to_string(),
            objective: "Compile lib.rs and report the pass count.".to_string(),
            conditions: vec![CC::CommandExecutionVerified {
                command: "rustc --test lib.rs -o lib_test && ./lib_test".to_string(),
            }],
            is_mutation_task: false,
            read_only: false,
            required_artifact_paths: Vec::new(),
        };
        let ev = "[CMD_OK] Command: rustc --test lib.rs -o lib_test && ./lib_test\nStatus: exit status: 0\nSTDOUT:\ntest result: ok. 3 passed; 0 failed\n";
        let status = ContractEvaluator::evaluate(&contract, ev, 0.94);
        let d = decide_phase_strategy(
            &PhaseContext {
                contract: &contract,
                evidence: ev,
                h_content: "execute_command:rustc --test lib.rs -o lib_test && ./lib_test",
                status,
                coverage_complete: false,
                has_interior_gap: false,
                has_gap: false,
                unwritten_targets: &[],
                recon_ready_for_write: false,
                has_recon_conditions: false,
                pytest_inspect_pending: false,
                pytest_failure_unresolved: false,
                requires_structured_deliverable_early: false,
                unread_source_refs: &[],
                command_only_objective: false,
                write_phase_ready: false,
                auto_verify_path: &None,
                read_loop_vetoed_since_edit: false,
                stuck_forced_reread_target: &None,
                mutation_satisfied: false,
                pending_verify_cmd: &None,
                compile_resolved: true,
            },
            &FakeFs { files: &[], dirs: &[], read_result: None },
        );
        assert_eq!(d.active_strategy, "halt");
    }
}
