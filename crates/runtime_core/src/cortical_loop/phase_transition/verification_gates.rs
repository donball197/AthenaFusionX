use crate::contract_status::ContractStatus;
use crate::cortical_loop::recovery_gates::{critic_vetoed_halt_reasoning_only, halt_rejected_since_last_evidence, halt_rejected_since_last_write, halt_rejection_count, rejection_requests_more_evidence, should_reforce_halt_after_rejection, strip_read_bodies_for_markers};
use crate::cortical_loop::strategize::{has_actionable_cmd_failure, last_mutation_offset, post_write_cmd_repair_strategy, rejection_without_later_write, write_halt_conditions_satisfied};
use super::{FsProbe, PhaseContext, PhaseDecision};

pub(super) fn try_pending_verify_cmd(ctx: &PhaseContext<'_>) -> Option<PhaseDecision> {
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

pub(super) fn try_completion_halt(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> Option<PhaseDecision> {
    if (ctx.contract.is_mutation_task || !ctx.contract.required_artifact_paths.is_empty())
        && ctx.unwritten_targets.is_empty()
        && !ctx.pytest_inspect_pending
        && !ctx.pytest_failure_unresolved
        && ctx.mutation_satisfied
        && ctx.compile_resolved
        && (!halt_rejected_since_last_write(ctx.evidence)
            || critic_vetoed_halt_reasoning_only(ctx.evidence)
            || (crate::cortical_loop::ignite::only_pass_count_rejected(ctx.evidence)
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

pub(super) fn try_expected_failure(ctx: &PhaseContext<'_>) -> Option<PhaseDecision> {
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

pub(super) fn try_compile_remediation(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> Option<PhaseDecision> {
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
