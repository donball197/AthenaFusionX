use super::*;

fn extract_deliverable_lock_target(active_strategy: &str) -> Option<String> {
    active_strategy
        .strip_prefix("write_file:")
        .or_else(|| active_strategy.strip_prefix("edit_or_write:"))
        .or_else(|| active_strategy.strip_prefix("surgical_edit_or_inspect:"))
        .or_else(|| active_strategy.strip_prefix("surgical_edit:"))
        .or_else(|| {
            active_strategy
                .strip_prefix("patch_function:")
                .and_then(|rest| rest.rsplit_once(':').map(|(p, _)| p).or(Some(rest)))
        })
        .map(|s| s.trim().to_string())
}

fn has_existing_multiline_deliverable(target_path: &str) -> bool {
    !target_path.ends_with(".md")
        && !target_path.ends_with(".txt")
        && std::path::Path::new(target_path).is_file()
        && std::fs::read_to_string(target_path)
            .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
            .unwrap_or(false)
}

fn compute_slice_and_inspect_flags(
    local_evidence: &str,
    cleaned_ev: &str,
    target_path: &str,
    recon_ready_for_write: bool,
) -> (bool, bool) {
    let slice_marker = format!("[CONFORMANCE_FILE_SLICE] {}", target_path);
    let last_mutation_pos = [
        crate::evidence_markers::tag::WRITE_OK,
        crate::evidence_markers::tag::DIFF_PATCH_OK,
        crate::evidence_markers::tag::REPLACE_LINES_OK,
        crate::evidence_markers::tag::PATCH_FUNCTION_OK,
    ]
    .iter()
    .filter_map(|m| local_evidence.rfind(m))
    .max()
    .unwrap_or(0);
    let slice_attached = local_evidence
        .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        .is_some_and(|_| local_evidence[last_mutation_pos..].contains(&slice_marker));
    let latest_fail_needs_unread_inspect = cleaned_ev
        .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        .is_some_and(|pos| {
            let tail = &cleaned_ev[pos..];
            !recon_ready_for_write
                || tail.contains("ModuleNotFoundError:")
                || tail.contains("No module named ")
        });
    (slice_attached, latest_fail_needs_unread_inspect)
}

#[allow(clippy::too_many_arguments)]
fn select_repair_lock_strategy(
    session: &EpistemicSession,
    cleaned_ev: &str,
    target_path: &str,
    slice_attached: bool,
    latest_fail_needs_unread_inspect: bool,
    pytest_inspect_pending: bool,
    pytest_failure_unresolved: bool,
    read_loop_vetoed_since_edit: bool,
) -> String {
    let multi_name_or_import_fault =
        has_multi_name_or_import_fault(cleaned_ev) || has_shared_pytest_failure_reason(cleaned_ev);
    if multi_name_or_import_fault {
        return format!("surgical_edit:{}", target_path);
    }
    if ast_test_repair_enabled()
        && pytest_failure_unresolved
        && slice_attached
        && !cleaned_ev.contains(&format!("[AST_UNADDRESSABLE_PIVOTED]:{}", target_path))
    {
        if let Some(failing_fn) =
            next_failing_python_repair_symbol(&session.local_evidence, Some(target_path))
        {
            return format!("patch_function:{}:{}", target_path, failing_fn);
        }
        if pytest_inspect_pending
            && !read_loop_vetoed_since_edit
            && (!slice_attached || latest_fail_needs_unread_inspect)
        {
            return format!("surgical_edit_or_inspect:{}", target_path);
        }
        return format!("surgical_edit:{}", target_path);
    }
    if (pytest_inspect_pending || pytest_failure_unresolved)
        && (!slice_attached || latest_fail_needs_unread_inspect)
        && !read_loop_vetoed_since_edit
    {
        format!("surgical_edit_or_inspect:{}", target_path)
    } else {
        format!("surgical_edit:{}", target_path)
    }
}

impl CorticalLoop {
    /// Re-locks or releases the strategy for a deliverable that failed conformance.
    /// Returns the target to escalate to coder_write, if any.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_deliverable_lock(
        &self,
        session: &EpistemicSession,
        active_strategy: &mut String,
        requires_structured_deliverable_early: bool,
        recon_ready_for_write: bool,
        pytest_inspect_pending: bool,
        pytest_failure_unresolved: bool,
        allow_full_rewrite: bool,
        read_loop_vetoed_since_edit: bool,
        reread_stuck: bool,
    ) -> Option<String> {
        if requires_structured_deliverable_early {
            return None;
        }
        let target_path = extract_deliverable_lock_target(active_strategy)?;
        let cleaned_ev = strip_read_bodies_for_markers(&session.local_evidence);
        let ledger_facts =
            crate::evidence_ledger::EvidenceLedger::from_evidence(&session.local_evidence)
                .facts(None);
        let prior_attempt =
            ledger_facts.has_conformance_failed || ledger_facts.rejected_after_last_write;
        if !(prior_attempt && has_existing_multiline_deliverable(&target_path)) {
            return None;
        }

        let (violation_count, vetoes_since_progress) =
            (ledger_facts.strategy_violations_since_progress, ledger_facts.vetoes_since_progress);
        let (slice_attached, latest_fail_needs_unread_inspect) = compute_slice_and_inspect_flags(
            &session.local_evidence,
            &cleaned_ev,
            &target_path,
            recon_ready_for_write,
        );
        let (conformance_fails_since_recovery, coder_recovery_count_early) =
            (ledger_facts.conformance_fails_since_recovery, ledger_facts.coder_recovery_count);
        let conformance_stalled = target_path.ends_with(".py")
            && (pytest_failure_unresolved || (vetoes_since_progress >= 6 && prior_attempt))
            && (conformance_fails_since_recovery >= 3 || vetoes_since_progress >= 6)
            && coder_recovery_count_early < 3
            && (!has_mostly_passing_episode(&cleaned_ev)
                || next_failing_python_repair_symbol(&session.local_evidence, Some(&target_path))
                    .is_none());

        if reread_stuck {
            return None;
        }
        if conformance_stalled {
            *active_strategy = format!("write_file:{}", target_path);
            self.log(format!(
                "\x1b[1;33m>> [CONFORMANCE ESCALATION]\x1b[0m {} consecutive pytest conformance failures without recovery on `{}`; escalating to coder_write.",
                conformance_fails_since_recovery, target_path
            ));
            return Some(target_path);
        }
        if violation_count >= 3 || vetoes_since_progress >= 3 {
            let mut coder_target = None;
            if allow_full_rewrite {
                if target_path.ends_with(".py") {
                    coder_target = Some(target_path.clone());
                }
                *active_strategy = String::new();
            } else if read_loop_vetoed_since_edit
                || (slice_attached && !latest_fail_needs_unread_inspect)
            {
                *active_strategy = format!("surgical_edit:{}", target_path);
            } else {
                *active_strategy = format!("surgical_edit_or_inspect:{}", target_path);
            }
            self.log(format!(
                "\x1b[1;33m>> [DEADLOCK BREAKER]\x1b[0m {} strategy violations / {} critic vetoes since progress; releasing strategy lock on `{}`.",
                violation_count, vetoes_since_progress, target_path
            ));
            return coder_target;
        }

        let next_strategy = select_repair_lock_strategy(
            session,
            &cleaned_ev,
            &target_path,
            slice_attached,
            latest_fail_needs_unread_inspect,
            pytest_inspect_pending,
            pytest_failure_unresolved,
            read_loop_vetoed_since_edit,
        );
        if *active_strategy != next_strategy {
            self.log(format!(
                "\x1b[1;35m>> [CORTEX SURGICAL REPAIR]\x1b[0m Existing deliverable `{}` failed conformance; locking strategy to `{}`.",
                target_path, next_strategy
            ));
        }
        *active_strategy = next_strategy;
        None
    }
}
