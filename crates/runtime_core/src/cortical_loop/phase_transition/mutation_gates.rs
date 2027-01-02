use crate::cortical_loop::preflight::{ast_test_repair_enabled, citation_veto_pending, grep_evidence_present, has_multi_name_or_import_fault, has_shared_pytest_failure_reason, next_failing_python_repair_symbol};
use crate::cortical_loop::recovery_gates::{artifact_rewrite_available, artifact_vetoed_after_last_write, critic_veto_demands_halt, rejection_requests_more_evidence, strip_read_bodies_for_markers};
use crate::cortical_loop::strategize::{last_artifact_mutation_offset};
use super::{FsProbe, PhaseContext, PhaseDecision};

fn ast_patch_or_surgical(evidence: &str, cleaned_ev: &str, target: &str) -> String {
    if let Some(failing_fn) = next_failing_python_repair_symbol(evidence, Some(target)) {
        let _ = cleaned_ev;
        format!("patch_function:{}:{}", target, failing_fn)
    } else {
        format!("surgical_edit:{}", target)
    }
}

pub(super) fn try_pytest_inspect_pending(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> Option<PhaseDecision> {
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

pub(super) fn try_write_phase_ready(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> Option<PhaseDecision> {
    if !ctx.write_phase_ready {
        return None;
    }
    let mut target = &ctx.unwritten_targets[0];
    let cleaned_ev = strip_read_bodies_for_markers(ctx.evidence);
    let deliverables = ctx.contract.required_artifact_paths.iter().map(|a| &a.path);
    if let Some(culprit) = traceback_culprit(deliverables, &cleaned_ev, target) {
        target = culprit;
    }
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

pub(super) fn try_unresolved_pytest_repair(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> Option<PhaseDecision> {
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

pub(super) fn try_auto_verify_read(ctx: &PhaseContext<'_>) -> Option<PhaseDecision> {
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

pub(super) fn try_citation_preflight(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> Option<PhaseDecision> {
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

pub(super) fn try_critic_veto_post_progress(ctx: &PhaseContext<'_>) -> Option<PhaseDecision> {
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

pub(super) fn try_artifact_veto_rewrite(ctx: &PhaseContext<'_>) -> Option<PhaseDecision> {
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

/// A failing test whose traceback ends in another deliverable is repaired there.
fn traceback_culprit<'a>(
    mut deliverables: impl Iterator<Item = &'a String>,
    evidence: &str,
    target: &str,
) -> Option<&'a String> {
    if !crate::cortical::python_conformance::is_python_test_file(target) {
        return None;
    }
    let failed_at = evidence.rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)?;
    let (frame, _) = crate::cortical::recovery::grounded_patch_target(&evidence[failed_at..])?;
    deliverables.find(|p| {
        p.as_str() != target && crate::evidence_paths::paths_equivalent(&frame, p.as_str())
    })
}

#[cfg(test)]
mod traceback_culprit_tests {
    use super::traceback_culprit;

    #[test]
    fn follows_the_deepest_frame_to_the_sibling_module() {
        let test = "tmp/stress/a3/test_slugify.py".to_string();
        let module = "tmp/stress/a3/slugify.py".to_string();
        let all = [module.clone(), test.clone()];
        let head = format!(
            "{}\n  File \"{}\", line 1, in <module>\n",
            crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED,
            test
        );
        let deep = format!("{head}  File \"{module}\", line 12, in <module>\n");
        assert_eq!(traceback_culprit(all.iter(), &deep, &test), Some(&module));
        assert_eq!(traceback_culprit(all.iter(), &head, &test), None);
    }
}
