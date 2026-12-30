//! Strategy compatibility and violation enforcement.

use super::*;

struct PatchRepairExemptions {
    stalled_patch_target: bool,
    top_level_import_diff_ok: bool,
    external_module_inspect_ok: bool,
    helper_repair_patch_ok: bool,
}

struct CompatibilityAssessment {
    violated: bool,
    stalled_patch_target: bool,
}

impl CorticalLoop {
    pub(super) fn enforce_strategy_boundary(
        &self,
        session: &mut EpistemicSession,
        mission: &str,
        active_strategy: &str,
        current_belief: f32,
        write_phase_ready: bool,
        actions: &mut Vec<AgentAction>,
    ) -> Option<CortexState> {
        // Compatibility is checked against the strategy the model was
        // actually asked to execute. When write_phase_ready forced a
        // write_file strategy, active_strategy differs from h_content;
        // comparing against h_content rejected correct write_file
        // proposals as STRATEGY VIOLATIONS. When write_phase_ready is
        // false, active_strategy == h_content and behavior is unchanged.
        let locked_patch_path = active_strategy
            .strip_prefix("patch_function:")
            .and_then(|r| r.split(':').next())
            .map(str::trim)
            .filter(|p| !p.is_empty());
        let batch_failing_syms = locked_patch_path
            .map(|lp| failing_python_repair_symbols(&session.local_evidence, Some(lp)))
            .unwrap_or_default();
        let batch_failing_patch_ok = self.salvage_unstalled_patch_batch(
            session,
            active_strategy,
            locked_patch_path,
            &batch_failing_syms,
            actions,
        );

        let first_action = actions.first()?;

        if matches!(
            first_action,
            AgentAction::ExecuteCommand { command, .. }
                if command.trim() == "execute_command"
        ) {
            session.local_evidence.push_str(concat!(
                "[STRATEGY_VIOLATION] Never pass literal ",
                "`execute_command`; emit the real command.\n"
            ));
            return Some(CortexState::Strategize);
        }

        let assessment = assess_strategy_compatibility(
            session,
            mission,
            active_strategy,
            write_phase_ready,
            locked_patch_path,
            batch_failing_patch_ok,
            first_action,
        );
        if assessment.violated {
            self.record_strategy_violation(
                session,
                active_strategy,
                first_action,
                current_belief,
                assessment.stalled_patch_target,
            );
            return Some(CortexState::Strategize);
        }

        None
    }

    fn salvage_unstalled_patch_batch(
        &self,
        session: &EpistemicSession,
        active_strategy: &str,
        locked_patch_path: Option<&str>,
        batch_failing_syms: &[String],
        actions: &mut Vec<AgentAction>,
    ) -> bool {
        let batch_failing_patch_ok = actions.len() > 1
            && locked_patch_path.is_some()
            && unresolved_pytest_conformance_failure(&session.local_evidence)
            && actions.iter().any(|a| match a {
                AgentAction::PatchFunction { path, function_name, .. } => {
                    let lp = locked_patch_path.unwrap_or("");
                    is_deliverable_alias(path, lp)
                        && !stalled_python_repair_symbols(&session.local_evidence, Some(path))
                            .contains(function_name.trim())
                        && batch_failing_syms.iter().any(|f| f == function_name.trim())
                }
                _ => false,
            });
        if actions.len() > 1
            && (active_strategy.starts_with("patch_function:")
                || active_strategy.starts_with("surgical_edit:"))
        {
            let matching_unstalled: Vec<AgentAction> = actions
                .iter()
                .filter(|a| {
                    let mut s_ok = crate::cortical::strategy_match::action_matches_strategy(
                        active_strategy,
                        a,
                    );
                    let is_ref_helper = locked_patch_path.is_some_and(|lp| {
                        unresolved_pytest_conformance_failure(&session.local_evidence)
                            && matches!(
                                a,
                                AgentAction::PatchFunction {
                                    path, function_name, ..
                                } if is_deliverable_alias(path, lp)
                                    && function_name.trim().starts_with("_ref_")
                            )
                    });
                    if !s_ok && (batch_failing_patch_ok || is_ref_helper) {
                        s_ok = match a {
                            AgentAction::PatchFunction { path, function_name, .. } => {
                                let lp = locked_patch_path.unwrap_or("");
                                is_deliverable_alias(path, lp)
                                    && (function_name.trim().starts_with("_ref_")
                                        || batch_failing_syms
                                            .iter()
                                            .any(|f| f == function_name.trim()))
                            }
                            AgentAction::DiffPatch { path, .. } => {
                                let lp = locked_patch_path.unwrap_or("");
                                is_deliverable_alias(path, lp)
                            }
                            _ => false,
                        };
                    }
                    let is_stalled = match a {
                        AgentAction::PatchFunction { path, function_name, .. } => {
                            stalled_python_repair_symbols(&session.local_evidence, Some(path))
                                .contains(function_name.trim())
                        }
                        _ => false,
                    };
                    s_ok && !is_stalled
                })
                .cloned()
                .collect();
            if !matching_unstalled.is_empty() && matching_unstalled.len() < actions.len() {
                self.log(format!(
                    "\x1b[1;33m>> [BATCH SALVAGE]\x1b[0m Dropped {} stalled/mismatched action(s) under `{}`; keeping {} valid action(s).",
                    actions.len() - matching_unstalled.len(),
                    active_strategy,
                    matching_unstalled.len()
                ));
                *actions = matching_unstalled;
            }
        }
        batch_failing_patch_ok
    }

    fn record_strategy_violation(
        &self,
        session: &mut EpistemicSession,
        active_strategy: &str,
        first_action: &AgentAction,
        current_belief: f32,
        stalled_patch_target: bool,
    ) {
        let violation_decay = if unresolved_pytest_conformance_failure(&session.local_evidence) {
            0.05
        } else {
            0.20
        };
        self.log(format!(
            "\x1b[1;31m>> [STRATEGY VIOLATION]\x1b[0m Selected strategy '{}' produced incompatible action '{:?}'. Rejecting proposal and forcing re-strategy.",
            active_strategy,
            first_action
        ));

        let belief_after = self.decay_belief_for_violation(
            session,
            active_strategy,
            current_belief,
            violation_decay,
        );
        let violation_obs =
            format_strategy_violation_obs(active_strategy, first_action, stalled_patch_target);

        session.local_evidence.push_str(&violation_obs);
        session.local_evidence.push('\n');

        let (tool_name, _) = action_tool_and_target(first_action);
        crate::journal::append_global(crate::journal::TurnRecord {
            node_id: session
                .best_hypothesis_id
                .map(|id| format!("{:?}", id))
                .unwrap_or_else(|| "none".to_string()),
            turn: 0,
            strategy: active_strategy.to_string(),
            action_type: format!("strategy_violation:{}", tool_name),
            evidence_hash: crate::journal::hash_bytes(violation_obs.as_bytes()),
            evidence_len: violation_obs.len(),
            belief_before: current_belief,
            belief_after,
            eval_modifier: -violation_decay,
            unmet_before: Vec::new(),
            unmet_after: Vec::new(),
            provider: None,
            latency_ms: None,
            prev_hash: String::new(),
            record_hash: String::new(),
        });
    }

    fn decay_belief_for_violation(
        &self,
        session: &mut EpistemicSession,
        active_strategy: &str,
        current_belief: f32,
        violation_decay: f32,
    ) -> f32 {
        let mut belief_after = current_belief;
        if let Some(h_id) = session.best_hypothesis_id {
            // Physical evidence already satisfies the contract: penalties must not
            // push the only hypothesis below the 0.15 selection floor, or the node
            // dies with contract_satisfied=true.
            let contract_already_satisfied = current_belief <= 0.45
                && matches!(
                    crate::contract_status::ContractEvaluator::evaluate(
                        &session.contract,
                        &session.local_evidence,
                        1.0,
                    ),
                    crate::contract_status::ContractStatus::Satisfied
                );
            let keep_floor_for_pivot = (active_strategy.starts_with("patch_function:")
                && unresolved_pytest_conformance_failure(&session.local_evidence)
                && current_belief <= 0.25)
                || contract_already_satisfied;
            if !keep_floor_for_pivot {
                Self::decay_hypothesis_belief(session, h_id, violation_decay);
            }
            if let Some(node) = session.graph.nodes.get(&h_id) {
                belief_after = node.belief_score;
                self.log(format!(
                    "\x1b[1;31m>> [STRATEGY_VIOLATION] Hypothesis belief decayed to {:.2} to force pivot\x1b[0m",
                    node.belief_score
                ));
            }
        }
        belief_after
    }
}

fn assess_strategy_compatibility(
    session: &EpistemicSession,
    mission: &str,
    active_strategy: &str,
    write_phase_ready: bool,
    locked_patch_path: Option<&str>,
    batch_failing_patch_ok: bool,
    first_action: &AgentAction,
) -> CompatibilityAssessment {
    let strategy_ok =
        crate::cortical::strategy_match::action_matches_strategy(active_strategy, first_action);
    let advances_unmet =
        crate::cortical::contract_advance::action_advances_unmet_contract_condition(
            first_action,
            session,
            mission,
        );
    let verify_read_locked = is_locked_artifact_verify_read(active_strategy, session);
    let veto_recon_ok =
        is_veto_recon_allowed(first_action, session, write_phase_ready, verify_read_locked);
    let citation_verify_recon_ok =
        is_citation_verify_recon_action(active_strategy, verify_read_locked, session, first_action);
    let dir_child_read_ok = is_dir_child_read(active_strategy, first_action);
    let mandatory_or_audit_read_ok = is_mandatory_or_audit_read_pivot(
        active_strategy,
        first_action,
        session,
        verify_read_locked,
    );
    let cross_or_post_read_ok =
        is_cross_action_or_post_read_pivot(active_strategy, first_action, session);

    let veto_pivot_ok = !verify_read_locked && veto_mandated_pivot_ok(first_action, session);
    // A surgical-repair lock must still allow running the failing test
    // to read its output; otherwise the lock deadlocks the repair.
    let surgical_pytest_run_ok = active_strategy.starts_with("surgical_edit")
        && matches!(
            first_action,
            AgentAction::ExecuteCommand { command, .. } if command.contains("pytest")
        );
    let post_cmd_fail_deliverable_edit_ok = is_cmd_fail_deliverable_repair(
        active_strategy,
        &session.contract,
        &session.local_evidence,
        first_action,
    );

    let patch_checks =
        evaluate_patch_repair_exemptions(active_strategy, locked_patch_path, session, first_action);
    let locked_patch_fn_mismatch = active_strategy.starts_with("patch_function:")
        && ((!strategy_ok
            && !batch_failing_patch_ok
            && !patch_checks.helper_repair_patch_ok
            && !patch_checks.top_level_import_diff_ok
            && !patch_checks.external_module_inspect_ok
            && !veto_pivot_ok)
            || patch_checks.stalled_patch_target);

    let violated = ((!strategy_ok
        && !batch_failing_patch_ok
        && !patch_checks.helper_repair_patch_ok
        && !patch_checks.top_level_import_diff_ok
        && !patch_checks.external_module_inspect_ok)
        || patch_checks.stalled_patch_target)
        && (locked_patch_fn_mismatch
            || patch_checks.stalled_patch_target
            || (!advances_unmet
                && !veto_recon_ok
                && !citation_verify_recon_ok
                && !veto_pivot_ok
                && !dir_child_read_ok
                && !mandatory_or_audit_read_ok
                && !cross_or_post_read_ok
                && !surgical_pytest_run_ok
                && !post_cmd_fail_deliverable_edit_ok))
        && !active_strategy.is_empty();

    CompatibilityAssessment { violated, stalled_patch_target: patch_checks.stalled_patch_target }
}

fn is_veto_recon_allowed(
    first_action: &AgentAction,
    session: &EpistemicSession,
    write_phase_ready: bool,
    verify_read_locked: bool,
) -> bool {
    // A critic veto may demand a different RECON action than the pinned
    // strategy (e.g. "run one grep instead of chunked reads"). Without
    // this, the veto and the strategy gate deadlock and the node dies
    // with belief 0.00. Only non-mutating actions are admitted; every
    // mutation still goes through the strict strategy match.
    // A rejected halt report means the strategist has been told its findings are
    // too thin: more non-mutating reconnaissance is then legitimate even when it
    // is outside the pinned strategy and the (possibly under-specified)
    // contract.
    !write_phase_ready
        && !verify_read_locked
        && (session.local_evidence.contains(crate::evidence_markers::tag::CRITIC_VETO)
            || (session
                .local_evidence
                .contains(crate::evidence_markers::tag::HALT_REJECTED_REPORT)
                || session.local_evidence.contains(crate::evidence_markers::tag::HALT_REJECTED)))
        && match first_action {
            AgentAction::ReadFile { _thought_process: None, .. }
            | AgentAction::ReadFileChunk { _thought_process: None, .. }
            | AgentAction::ReadFunction { _thought_process: None, .. }
            | AgentAction::SearchCode { _thought_process: None, .. }
            | AgentAction::SearchMemory { _thought_process: None, .. } => true,
            AgentAction::ExecuteCommand { _thought_process: None, command, .. } => {
                crate::cortical::read_only_gate::is_read_only_safe_command(command)
            }
            _ => false,
        }
}

fn is_mandatory_or_audit_read_pivot(
    active_strategy: &str,
    first_action: &AgentAction,
    session: &EpistemicSession,
    verify_read_locked: bool,
) -> bool {
    // Multi-file audit nodes: allow read of another path when the pinned
    // strategy is also a read_* action (coverage ledger + critic still apply).
    // Mutations remain subject to strict strategy_ok.
    let mandatory_unread: Vec<String> = session
        .contract
        .conditions
        .iter()
        .filter_map(|condition| match condition {
            crate::completion_engine::CompletionCondition::ReadPathAcquired { path }
                if !crate::cortical::contract_advance::condition_is_met(
                    condition,
                    &session.local_evidence,
                ) =>
            {
                Some(path.clone())
            }
            _ => None,
        })
        .collect();

    let mandatory_pivot_ok = !verify_read_locked
        && match first_action {
            AgentAction::ReadFile { path, .. }
            | AgentAction::ReadFileChunk { path, .. }
            | AgentAction::ReadFunction { path, .. } => {
                crate::cortical::strategy_match::allow_mandatory_pivot(
                    active_strategy,
                    path,
                    &mandatory_unread,
                )
            }
            _ => false,
        };
    let audit_read_pivot_ok = !verify_read_locked
        && (active_strategy.contains("read_file")
            || active_strategy.contains("read_file_chunk")
            || active_strategy.contains("read_function"))
        && matches!(
            first_action,
            AgentAction::ReadFile { .. }
                | AgentAction::ReadFileChunk { .. }
                | AgentAction::ReadFunction { .. }
        );

    mandatory_pivot_ok || audit_read_pivot_ok
}

fn is_cross_action_or_post_read_pivot(
    active_strategy: &str,
    first_action: &AgentAction,
    session: &EpistemicSession,
) -> bool {
    // Allow pivoting to a different required action type once the
    // current strategy has already produced definitive evidence.
    let cross_action_pivot_ok = {
        let evidence_done = session.local_evidence.contains("PATH_NOT_FOUND")
            || session.local_evidence.contains(crate::evidence_markers::tag::READ_OK)
            || session.local_evidence.contains(crate::evidence_markers::tag::READ_CHUNK_OK)
            || session.local_evidence.contains(crate::evidence_markers::tag::CMD_OK)
            || session.local_evidence.contains(crate::evidence_markers::tag::PATH_DOES_NOT_EXIST);
        let obj = session.contract.objective.to_lowercase();
        let proposes_command = matches!(first_action, AgentAction::ExecuteCommand { .. });
        let proposes_read = matches!(
            first_action,
            AgentAction::ReadFile { .. }
                | AgentAction::ReadFileChunk { .. }
                | AgentAction::ReadFunction { .. }
        );
        evidence_done
            && ((active_strategy.contains("read_file")
                && proposes_command
                && (obj.contains("execute_command") || obj.contains("free -h")))
                || (active_strategy.contains("execute_command")
                    && proposes_read
                    && obj.contains("read_file")))
    };

    // FIX BUG-03: a proposal to mutate a path whose read is already
    // evidenced must not be classified as a strategy violation. The
    // post-read mutation pivot hints this to the strategist; exempting
    // the resulting action here prevents the hint being contradicted.
    let post_read_mutation_pivot_ok = {
        let proposed_path: Option<&str> = match first_action {
            AgentAction::PatchFunction { path, .. }
            | AgentAction::PatchFile { path, .. }
            | AgentAction::WriteFile { path, .. }
            | AgentAction::ReplaceLines { path, .. }
            | AgentAction::DiffPatch { path, .. } => Some(path.as_str()),
            _ => None,
        };
        // HARDENING live: early-reject unknown paths
        if let Some(path) = proposed_path {
            if !session.path_evidence.is_known(path) {
                return false; // unknown path: no pivot exemption
            }
        }
        proposed_path
            .map(|p| {
                session.local_evidence.contains(&format!("[READ_OK] {}", p))
                    || session.local_evidence.contains(&format!("[READ_CHUNK_OK] File: {}", p))
            })
            .unwrap_or(false)
    };

    cross_action_pivot_ok || post_read_mutation_pivot_ok
}

fn evaluate_patch_repair_exemptions(
    active_strategy: &str,
    locked_patch_path: Option<&str>,
    session: &EpistemicSession,
    first_action: &AgentAction,
) -> PatchRepairExemptions {
    let stalled_patch_target = match first_action {
        AgentAction::PatchFunction { path, function_name, .. }
            if active_strategy.starts_with("patch_function:")
                || (active_strategy.starts_with("surgical_edit:")
                    && next_failing_python_repair_symbol(&session.local_evidence, Some(path))
                        .is_some()) =>
        {
            stalled_python_repair_symbols(&session.local_evidence, Some(path))
                .contains(function_name.trim())
        }
        _ => false,
    };
    let latest_conf_tail = session
        .local_evidence
        .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        .map(|pos| &session.local_evidence[pos..])
        .unwrap_or("");
    let top_level_import_diff_ok = active_strategy.starts_with("patch_function:")
        && (latest_conf_tail.contains("NameError:")
            || latest_conf_tail.contains("ImportError:")
            || latest_conf_tail.contains("ModuleNotFoundError:"))
        && matches!(first_action, AgentAction::DiffPatch { .. } | AgentAction::ReplaceLines { .. })
        && active_strategy
            .strip_prefix("patch_function:")
            .and_then(|r| r.split(':').next())
            .map(str::trim)
            .is_some_and(|ep| {
                crate::cortical::strategy_match::action_matches_strategy(
                    &format!("surgical_edit:{}", ep),
                    first_action,
                )
            });
    let external_module_inspect_ok = active_strategy
        .strip_prefix("patch_function:")
        .and_then(|r| r.split(':').next())
        .map(str::trim)
        .is_some_and(|locked_path| match first_action {
            AgentAction::SearchCode { path, .. }
            | AgentAction::ReadFile { path, .. }
            | AgentAction::ReadFileChunk { path, .. }
            | AgentAction::ReadFunction { path, .. } => {
                let p = path.trim();
                !p.is_empty()
                    && !path_matches_python_target(p, Some(locked_path))
                    && p != locked_path
                    && !session.local_evidence.contains(&format!("[READ_OK] {}", p))
            }
            _ => false,
        });
    let helper_repair_patch_ok = locked_patch_path.is_some_and(|lp| {
        unresolved_pytest_conformance_failure(&session.local_evidence)
            && match first_action {
                AgentAction::PatchFunction { path, function_name, .. } => {
                    let fn_name = function_name.trim();
                    is_deliverable_alias(path, lp)
                        && fn_name.starts_with("_ref_")
                        && !stalled_python_repair_symbols(&session.local_evidence, Some(path))
                            .contains(fn_name)
                }
                _ => false,
            }
    });

    PatchRepairExemptions {
        stalled_patch_target,
        top_level_import_diff_ok,
        external_module_inspect_ok,
        helper_repair_patch_ok,
    }
}

fn format_strategy_violation_obs(
    active_strategy: &str,
    first_action: &AgentAction,
    stalled_patch_target: bool,
) -> String {
    if stalled_patch_target {
        let target_fn = match first_action {
            AgentAction::PatchFunction { function_name, .. } => function_name.trim(),
            _ => "",
        };
        let expected_fn = active_strategy
            .strip_prefix("patch_function:")
            .and_then(|r| r.split_once(':').map(|x| x.1))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match expected_fn {
            Some(ef) if ef != target_fn => format!(
                "[STRATEGY_VIOLATION] Target `{}` already stalled/loop-vetoed since the last edit; do NOT re-propose `{}`. Emit `patch_function` for `{}` instead.",
                target_fn, target_fn, ef
            ),
            _ => format!(
                "[STRATEGY_VIOLATION] Target `{}` already stalled/loop-vetoed since the last edit; patch a DIFFERENT failing symbol.",
                target_fn
            ),
        }
    } else if let Some(target_path) = active_strategy.strip_prefix("surgical_edit:") {
        let (tool_name, _) = action_tool_and_target(first_action);
        format!(
            "[STRATEGY_VIOLATION] `{}` REQUIRES an edit action (`patch_function`, `diff_patch`, or `replace_lines`) targeting `{}`. Do NOT emit `{}` again.",
            active_strategy, target_path, tool_name
        )
    } else if let Some(rest) = active_strategy.strip_prefix("patch_function:") {
        let (tool_name, actual_target) = action_tool_and_target(first_action);
        let target_str = actual_target.unwrap_or("unknown");
        format!(
            "[STRATEGY_VIOLATION] `{}` REQUIRES `patch_function` for `{}` (received `{}` targeting `{}`). Do NOT emit `{}` (`read_file`/`read_file_chunk` are disabled here); emit `patch_function` with a single `def` for the locked function/helper.",
            active_strategy, rest, tool_name, target_str, tool_name
        )
    } else if let Some(target_path) = active_strategy.strip_prefix("read_file:") {
        let (tool_name, actual_target) = action_tool_and_target(first_action);
        let target_str = actual_target.unwrap_or("unknown");
        format!(
            concat!(
                "[STRATEGY_VIOLATION] `{}` REQUIRES a native ",
                "JSON `read_file` action (not `{}` on `{}`). ",
                "Emit `[{{\"type\":\"read_file\",\"path\":",
                "\"{}\",\"reasoning\":\"read required file\"}}]`",
                "; do NOT emit `execute_command`."
            ),
            active_strategy,
            tool_name,
            target_str,
            target_path.trim()
        )
    } else if let Some(target_path) = active_strategy.strip_prefix("read_file_chunk:") {
        let (tool_name, actual_target) = action_tool_and_target(first_action);
        let target_str = actual_target.unwrap_or("unknown");
        format!(
            concat!(
                "[STRATEGY_VIOLATION] `{}` REQUIRES native ",
                "`read_file_chunk` (not `{}` on `{}` for `{}`)",
                "; do NOT emit `execute_command`."
            ),
            active_strategy,
            tool_name,
            target_str,
            target_path.trim()
        )
    } else if let Some(target_path) = active_strategy.strip_prefix("write_file:") {
        let (tool_name, actual_target) = action_tool_and_target(first_action);
        let target_str = actual_target.unwrap_or("unknown");
        format!(
            concat!(
                "[STRATEGY_VIOLATION] `{}` REQUIRES a native ",
                "JSON `write_file` action (not `{}` on `{}`). ",
                "Emit `[{{\"type\":\"write_file\",\"path\":",
                "\"{}\",\"content\":\"...\"}}]`; do NOT wrap ",
                "`write_file` or `read_file` in ",
                "`execute_command`."
            ),
            active_strategy, tool_name, target_str, target_path
        )
    } else {
        format!(
            "[STRATEGY_VIOLATION] Selected strategy `{}` \
             produced an incompatible action. Proposal rejected; \
             underlying hypothesis decayed to allow strategy pivot.",
            active_strategy
        )
    }
}
