use super::*;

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
        let mut deadlock_coder_target: Option<String> = None;
        if !requires_structured_deliverable_early {
            if let Some(target_path) = active_strategy
                .strip_prefix("write_file:")
                .or_else(|| active_strategy.strip_prefix("edit_or_write:"))
                .or_else(|| active_strategy.strip_prefix("surgical_edit_or_inspect:"))
                .or_else(|| active_strategy.strip_prefix("surgical_edit:"))
                .or_else(|| {
                    active_strategy
                        .strip_prefix("patch_function:")
                        .and_then(|rest| rest.rsplit_once(':').map(|(p, _)| p).or(Some(rest)))
                })
                .map(str::trim)
                .map(str::to_string)
            {
                let cleaned_ev = strip_read_bodies_for_markers(&session.local_evidence);
                let ledger_facts =
                    crate::evidence_ledger::EvidenceLedger::from_evidence(&session.local_evidence)
                        .facts(None);
                let prior_attempt =
                    ledger_facts.has_conformance_failed || ledger_facts.rejected_after_last_write;
                let existing_multiline = !target_path.ends_with(".md")
                    && !target_path.ends_with(".txt")
                    && std::path::Path::new(&target_path).is_file()
                    && std::fs::read_to_string(&target_path)
                        .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
                        .unwrap_or(false);
                if prior_attempt && existing_multiline {
                    // DEADLOCK BREAKER: 3+ strategy violations OR 3+ critic
                    // vetoes since last progress means the lock blocks repair.
                    let (violation_count, vetoes_since_progress) = (
                        ledger_facts.strategy_violations_since_progress,
                        ledger_facts.vetoes_since_progress,
                    );
                    let slice_marker = format!("[CONFORMANCE_FILE_SLICE] {}", target_path);
                    let last_mutation_pos = [
                        crate::evidence_markers::tag::WRITE_OK,
                        crate::evidence_markers::tag::DIFF_PATCH_OK,
                        crate::evidence_markers::tag::REPLACE_LINES_OK,
                        crate::evidence_markers::tag::PATCH_FUNCTION_OK,
                    ]
                    .iter()
                    .filter_map(|m| session.local_evidence.rfind(m))
                    .max()
                    .unwrap_or(0);
                    let slice_attached = session
                        .local_evidence
                        .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                        .is_some_and(|_| {
                            session.local_evidence[last_mutation_pos..].contains(&slice_marker)
                        });
                    let latest_fail_needs_unread_inspect = cleaned_ev
                        .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                        .is_some_and(|pos| {
                            let tail = &cleaned_ev[pos..];
                            !recon_ready_for_write
                                || tail.contains("ModuleNotFoundError:")
                                || tail.contains("No module named ")
                        });
                    let _has_ast_repair_target = ast_test_repair_enabled()
                        && pytest_failure_unresolved
                        && slice_attached
                        && !cleaned_ev
                            .contains(&format!("[AST_UNADDRESSABLE_PIVOTED]:{}", target_path))
                        && next_failing_python_repair_symbol(
                            &session.local_evidence,
                            Some(&target_path),
                        )
                        .is_some();
                    let (conformance_fails_since_recovery, coder_recovery_count_early) = (
                        ledger_facts.conformance_fails_since_recovery,
                        ledger_facts.coder_recovery_count,
                    );
                    let mostly_passing = has_mostly_passing_episode(&cleaned_ev);
                    let conformance_stalled = target_path.ends_with(".py")
                        && pytest_failure_unresolved
                        && (conformance_fails_since_recovery >= 3 || vetoes_since_progress >= 6)
                        && coder_recovery_count_early < 3
                        && !mostly_passing;
                    if reread_stuck {
                        // Keep the forced read_file:<path> active until [READ_OK] lands.
                    } else if conformance_stalled {
                        deadlock_coder_target = Some(target_path.clone());
                        *active_strategy = format!("write_file:{}", target_path);
                        self.log(format!(
                            "\x1b[1;33m>> [CONFORMANCE ESCALATION]\x1b[0m {} consecutive pytest conformance failures without recovery on `{}`; escalating to coder_write.",
                            conformance_fails_since_recovery, target_path
                        ));
                    } else if violation_count >= 3 || vetoes_since_progress >= 3 {
                        if allow_full_rewrite {
                            if target_path.ends_with(".py") {
                                deadlock_coder_target = Some(target_path.clone());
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
                    } else {
                        let multi_name_or_import_fault =
                            has_multi_name_or_import_fault(&cleaned_ev)
                                || has_shared_pytest_failure_reason(&cleaned_ev);
                        let next_strategy = if multi_name_or_import_fault {
                            format!("surgical_edit:{}", target_path)
                        } else if ast_test_repair_enabled()
                            && pytest_failure_unresolved
                            && slice_attached
                            && !cleaned_ev
                                .contains(&format!("[AST_UNADDRESSABLE_PIVOTED]:{}", target_path))
                        {
                            if let Some(failing_fn) = next_failing_python_repair_symbol(
                                &session.local_evidence,
                                Some(&target_path),
                            ) {
                                format!("patch_function:{}:{}", target_path, failing_fn)
                            } else if pytest_inspect_pending
                                && !read_loop_vetoed_since_edit
                                && (!slice_attached || latest_fail_needs_unread_inspect)
                            {
                                format!("surgical_edit_or_inspect:{}", target_path)
                            } else {
                                format!("surgical_edit:{}", target_path)
                            }
                        } else if (pytest_inspect_pending || pytest_failure_unresolved)
                            && (!slice_attached || latest_fail_needs_unread_inspect)
                            && !read_loop_vetoed_since_edit
                        {
                            format!("surgical_edit_or_inspect:{}", target_path)
                        } else {
                            format!("surgical_edit:{}", target_path)
                        };
                        if *active_strategy != next_strategy {
                            self.log(format!(
                                "\x1b[1;35m>> [CORTEX SURGICAL REPAIR]\x1b[0m Existing deliverable `{}` failed conformance; locking strategy to `{}`.",
                                target_path, next_strategy
                            ));
                        }
                        *active_strategy = next_strategy;
                    }
                }
            }
        }
        deadlock_coder_target
    }
}
