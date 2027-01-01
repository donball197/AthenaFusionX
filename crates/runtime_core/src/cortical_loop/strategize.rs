//! `CorticalLoop::handle_strategize` and write sub-loops.

use super::preflight::*;
use super::recovery_gates::*;
use super::write_gate::{deliverable_contract_defects, deliverable_truncation_flags};
use super::*;
use crate::cortical::python_conformance::is_python_test_file;

pub(super) use super::preflight::{
    condense_pytest_output, latest_pytest_pass_fail, run_delegated_python_test_check_with_lf,
    should_use_pytest_last_failed,
};
pub(crate) use super::preflight::{
    is_deliverable_alias, unresolved_pytest_conformance_failure,
    unresolved_pytest_conformance_needs_inspection,
};
pub use super::recovery_gates::auto_halt_report_aggregated;
#[cfg(test)]
pub(crate) use super::recovery_gates::veto_pivot_strategy;
pub(crate) use super::recovery_gates::{
    auto_halt_report_gate_pass, strip_read_bodies_for_markers, veto_mandated_pivot_ok,
};

#[path = "strategize_codegen.rs"]
mod strategize_codegen;
pub(super) use strategize_codegen::python_test_file_defects;

#[path = "strategize_boundary.rs"]
mod strategize_boundary;

#[path = "strategize_write_gates.rs"]
mod strategize_write_gates;

#[path = "strategize_coder_recovery.rs"]
mod strategize_coder_recovery;
#[path = "strategize_coverage.rs"]
mod strategize_coverage;
#[path = "strategize_deadlock.rs"]
mod strategize_deadlock;
#[path = "strategize_dispatch.rs"]
mod strategize_dispatch;
#[path = "strategize_halt.rs"]
mod strategize_halt;
#[path = "strategize_halt_fast.rs"]
mod strategize_halt_fast;
#[path = "strategize_locked_hint.rs"]
mod strategize_locked_hint;
#[path = "strategize_needs_read.rs"]
mod strategize_needs_read;
#[path = "strategize_no_hypothesis.rs"]
mod strategize_no_hypothesis;
#[path = "strategize_parse_fault.rs"]
mod strategize_parse_fault;
#[path = "strategize_phase.rs"]
mod strategize_phase;
#[path = "strategize_propose.rs"]
mod strategize_propose;
#[path = "strategize_retry.rs"]
mod strategize_retry;
#[path = "strategize_signals.rs"]
mod strategize_signals;
pub(super) use strategize_signals::stuck_forced_reread_target_in_evidence;
#[path = "strategize_source_ref.rs"]
mod strategize_source_ref;
#[path = "strategize_unread.rs"]
mod strategize_unread;

/// Files a shell strategy only creates. `None` if it runs anything else.
fn scaffold_write_targets(content: &str) -> Option<Vec<&str>> {
    let cmd = content
        .strip_prefix("execute_command")?
        .trim_start_matches([':', ' '])
        .trim_matches(['\'', '`']);
    if cmd.contains([';', '|', '\n']) || cmd.contains("$(") {
        return None;
    }
    let mut targets = Vec::new();
    for segment in cmd.split("&&") {
        let mut words = segment.split_whitespace();
        if !matches!(words.next()?, "mkdir" | "echo" | "printf" | "cat") {
            return None;
        }
        while let Some(word) = words.next() {
            if word == ">" {
                targets.push(words.next()?.trim_matches(['"', '\'']));
            }
        }
    }
    (!targets.is_empty()).then_some(targets)
}

impl CorticalLoop {
    fn retire_completed_hypotheses(&self, session: &mut EpistemicSession) {
        let conditions = &session.contract.conditions;
        let evidence = &session.local_evidence;
        let allow_retire_mutations = !session.compile_remediation.is_active()
            && !artifact_vetoed_after_last_write(evidence)
            && !unresolved_pytest_conformance_failure(evidence);
        let retired = session.graph.retire_spent(|content| {
            use crate::completion_engine::CompletionCondition as C;
            let all_met = |conds: &[&C]| {
                !conds.is_empty()
                    && conds.iter().all(|c| {
                        crate::outcome_verifier::OutcomeVerifier::mission_completion_authorized(
                            evidence,
                            1.0,
                            std::slice::from_ref(*c),
                        )
                    })
            };
            if let Some(path) = content
                .strip_prefix("read_file:")
                .or_else(|| content.strip_prefix("read_file_chunk:"))
            {
                let matching: Vec<&C> = conditions
                    .iter()
                    .filter(|c| {
                        matches!(
                            c,
                            C::ReadPathAcquired { path: p } | C::ReadFullPathAcquired { path: p }
                                if crate::evidence_paths::paths_equivalent(p, path)
                        )
                    })
                    .collect();
                return all_met(&matching);
            }
            if !allow_retire_mutations {
                return false;
            }
            if let Some(targets) = scaffold_write_targets(content) {
                return targets.iter().all(|t| {
                    let matching: Vec<&C> = conditions
                        .iter()
                        .filter(|c| matches!(c, C::WritePathAcquired { path: p } if crate::evidence_paths::paths_equivalent(p, t)))
                        .collect();
                    all_met(&matching)
                });
            }
            if let Some(path) = content.strip_prefix("write_file:") {
                let matching: Vec<&C> = conditions
                    .iter()
                    .filter(|c| matches!(c, C::WritePathAcquired { path: p } if crate::evidence_paths::paths_equivalent(p, path)))
                    .collect();
                return all_met(&matching);
            }
            let patch_path = content
                .strip_prefix("diff_patch:")
                .or_else(|| content.strip_prefix("replace_lines:"))
                .or_else(|| {
                    content
                        .strip_prefix("patch_function:")
                        .and_then(|rest| rest.split_once(':').map(|(p, _)| p).or(Some(rest)))
                });
            if let Some(path) = patch_path {
                let matching: Vec<&C> = conditions
                    .iter()
                    .filter(|c| matches!(c, C::PatchPathAcquired { path: p, .. } if crate::evidence_paths::paths_equivalent(p, path)))
                    .collect();
                return all_met(&matching);
            }
            false
        });
        if retired > 0 {
            self.log(format!(">> [CORTEX] Retired {} finished hypotheses.", retired));
        }
    }

    fn check_terminal_or_refusal(
        &self,
        session: &mut EpistemicSession,
        h_id: uuid::Uuid,
        current_belief: f32,
        status: &ContractStatus,
    ) -> Option<CortexState> {
        if *status == ContractStatus::Satisfied {
            let command_only_contract = session.contract.conditions.len() == 1
                && matches!(
                    session.contract.conditions.first(),
                    Some(
                        crate::completion_engine::CompletionCondition::CommandExecutionVerified { .. }
                    )
                );
            let requires_semantic_verification =
                crate::completion_engine::requires_semantic_verification(
                    &session.contract.objective,
                );
            if command_only_contract && !requires_semantic_verification {
                self.log(
                    "\x1b[1;36m>> [CORTEX TERMINAL] Pure command contract satisfied by physical CMD_OK evidence. No additional model turn required. Node complete.\x1b[0m"
                        .to_string(),
                );
                return Some(CortexState::Complete {
                    belief: current_belief.max(0.95),
                    evidence: session.collect_evidence(h_id),
                });
            }
            self.log(
                "\x1b[1;33m>> [CORTEX] Local contract evidence is satisfied. Continuing through normal completion verification.\x1b[0m"
                    .to_string(),
            );
        }

        let unbindable = session.contract.conditions.iter().any(|c| {
            matches!(
                c,
                crate::completion_engine::CompletionCondition::CommandExecutionVerified { command }
                    if command == crate::contract_status::UNBINDABLE_EFFECTFUL_COMMAND
            )
        });
        if unbindable {
            let clean_ev = strip_read_bodies_for_markers(&session.local_evidence);
            let errs = clean_ev
                .lines()
                .filter(|l| {
                    crate::evidence_markers::starts_with_any(
                        l.trim_start(),
                        &[
                            crate::evidence_markers::tag::ACTION_FAILED,
                            crate::evidence_markers::tag::CMD_ERR,
                            crate::evidence_markers::tag::ACTION_GATE_SECURITY_VIOLATION,
                            crate::evidence_markers::tag::LOOP_VETO,
                        ],
                    )
                })
                .count();
            let has_recon_ok = clean_ev.contains(crate::evidence_markers::tag::READ_OK)
                || clean_ev.contains(crate::evidence_markers::tag::CMD_OK)
                || clean_ev.contains(crate::evidence_markers::tag::SEARCH_CODE_OK);
            let vetoes = clean_ev
                .lines()
                .filter(|l| l.trim_start().starts_with(crate::evidence_markers::tag::CRITIC_VETO))
                .count();
            if errs >= 2 || (has_recon_ok && (errs + vetoes) >= 3) {
                session
                    .local_evidence
                    .push_str("\n[TASK_REFUSED] Unbindable effectful objective.\n");
                self.log(">> [CORTEX REFUSAL] Unbindable objective; failing.".to_string());
                return Some(CortexState::Fail { belief: current_belief });
            }
        }
        None
    }

    pub(super) async fn handle_strategize(
        &mut self,
        turn: u32,
        session: &mut EpistemicSession,
        mission: &str,
        world_context: &str,
    ) -> Result<CortexState> {
        self.retire_completed_hypotheses(session);

        let best_node = match session.graph.select_best_hypothesis().cloned() {
            Some(node) => node,
            None => {
                return self.recover_no_hypothesis(session, mission, world_context).await;
            }
        };

        let h_id = best_node.id;
        let h_content = best_node.content.clone();
        let current_belief = best_node.belief_score;
        let allow_full_rewrite = std::env::var("NEXUS_ALLOW_FULL_REWRITE").as_deref() == Ok("1");
        session.best_hypothesis_id = Some(h_id);

        self.log(format!(
            "\x1b[32m>> [CORTEX] Exploring Strategy (Belief: {:.2}):\x1b[0m {}",
            current_belief, h_content
        ));

        let status =
            ContractEvaluator::evaluate(&session.contract, &session.local_evidence, current_belief);
        if let Some(state) = self.check_terminal_or_refusal(session, h_id, current_belief, &status)
        {
            return Ok(state);
        }

        let raw_ev = session.collect_evidence(h_id);
        let evidence_history = if raw_ev.chars().count() <= 150_000 {
            raw_ev
        } else {
            crate::epistemic_engine::EpistemicEngine::compress_preserving_reads_budget_cap(
                &raw_ev, 16_000, 24_000, 190_000, 55_000,
            )
        };

        let mut phase = match self.prepare_strategy_phase(
            session,
            mission,
            &h_content,
            &status,
            current_belief,
            allow_full_rewrite,
        ) {
            Ok(p) => p,
            Err(state) => return Ok(state),
        };

        let Some(batch) = self
            .acquire_proposal_actions(
                turn,
                session,
                mission,
                world_context,
                &status,
                &evidence_history,
                &mut phase,
            )
            .await
        else {
            return Ok(CortexState::Strategize);
        };

        let (mut actions, raw_proposal, used_coder_recovery) = match self
            .recover_and_escalate_actions(
                session,
                mission,
                world_context,
                h_id,
                current_belief,
                &status,
                &evidence_history,
                allow_full_rewrite,
                &mut phase,
                batch,
            )
            .await?
        {
            strategize_dispatch::PostProposalOutcome::Proceed {
                actions,
                raw_proposal,
                used_coder_recovery,
            } => (actions, raw_proposal, used_coder_recovery),
            strategize_dispatch::PostProposalOutcome::Return(state) => return Ok(state),
        };

        if let Some(state) = self
            .enforce_write_gates(
                session,
                mission,
                &h_content,
                &raw_proposal,
                &mut phase.active_strategy,
                current_belief,
                allow_full_rewrite,
                used_coder_recovery,
                &mut actions,
            )
            .await
        {
            return Ok(state);
        }

        if let Some(state) = self.enforce_strategy_boundary(
            session,
            mission,
            &phase.active_strategy,
            current_belief,
            phase.write_phase_ready,
            &mut actions,
        ) {
            return Ok(state);
        }

        session.active_strategy = Some(phase.active_strategy);
        Ok(CortexState::Critique { actions, proposal: raw_proposal, belief: current_belief })
    }
}

fn objective_requires_execute_command_only(objective: &str) -> bool {
    let lower = objective.to_ascii_lowercase();
    lower.contains("only the execute_command") || lower.contains("only execute_command")
}

#[cfg(test)]
mod command_only_objective_tests {
    #[test]
    fn detects_execute_command_only_directives() {
        assert!(super::objective_requires_execute_command_only(
            "Using ONLY the execute_command tool, create pivot_test.rs"
        ));
        assert!(super::objective_requires_execute_command_only(
            "Step 2: Using ONLY execute_command, use sed"
        ));
        assert!(!super::objective_requires_execute_command_only("Create Counter.svelte"));
    }
}

/// Decides when the harness overwrites the strategist's draft with a synthesized
/// fallback. A full-length draft whose only problem is a contract defect (e.g.
/// diff headers) is left to the strategist to fix, until it has failed 3 times.
fn should_synthesize_fallback(
    incomplete: bool,
    tiny: bool,
    missing_contract: bool,
    prior_truncations: usize,
    collapsed_single_line: bool,
) -> bool {
    ((incomplete || tiny) && prior_truncations >= 1)
        || collapsed_single_line
        || (missing_contract && prior_truncations >= 3)
}

#[cfg(test)]
mod fallback_decision_tests {
    use super::should_synthesize_fallback as f;

    #[test]
    fn full_draft_with_only_contract_defect_is_not_overwritten() {
        // Mission 05 turns 14/16/18: prior=1, full-length, only diff-header defect
        assert!(!f(false, false, true, 1, false));
        assert!(!f(false, false, true, 2, false));
    }
    #[test]
    fn truncated_or_tiny_after_a_rejection_falls_back() {
        assert!(f(true, false, false, 1, false));
        assert!(f(false, true, false, 1, false));
        assert!(!f(true, false, false, 0, false));
    }
    #[test]
    fn collapsed_single_line_always_falls_back() {
        assert!(f(false, false, false, 0, true));
    }
    #[test]
    fn persistent_contract_defect_eventually_falls_back() {
        assert!(f(false, false, true, 3, false));
    }
}

/// True if the latest halt rejection / critic veto has no `[WRITE_OK]` after it.
/// Operates on evidence with read-file bodies stripped, so file contents that
/// quote marker literals cannot fake a rejection or a write.
pub(super) fn rejection_without_later_write(evidence: &str) -> bool {
    let st = strip_read_bodies_for_markers(evidence);
    match st
        .rfind(crate::evidence_markers::tag::HALT_REJECTED_PREFIX)
        .max(st.rfind(crate::evidence_markers::tag::CRITIC_VETO))
    {
        Some(pos) => !st[pos..].contains(crate::evidence_markers::tag::WRITE_OK),
        None => false,
    }
}

fn stripped_rfind_pair(evidence: &str, a: &str, b: &str) -> (Option<usize>, Option<usize>) {
    let st = strip_read_bodies_for_markers(evidence);
    (st.rfind(a), st.rfind(b))
}

#[cfg(test)]
mod marker_site_tests {
    use super::*;

    #[test]
    fn summary_mismatch_counts_as_rejection_without_write() {
        let ev = "[WRITE_OK] r.md\n[HALT_REJECTED_SUMMARY_MISMATCH] x\n";
        assert!(rejection_without_later_write(ev));
        let ev2 = format!("{ev}[WRITE_OK] r.md\n");
        assert!(!rejection_without_later_write(&ev2));
    }

    #[test]
    fn no_rejection_means_not_blocked() {
        assert!(!rejection_without_later_write("[WRITE_OK] r.md\n"));
    }

    #[test]
    fn rfind_pair_finds_both() {
        let (a, b) =
            stripped_rfind_pair("[HALT_REJECTED] x\n[CMD_OK] y\n", "[HALT_REJECTED", "[CMD_OK]");
        assert!(a.is_some() && b.is_some() && b > a);
    }
}

fn mutation_phase_satisfied(
    contract: &crate::completion_engine::SubgoalContract,
    unwritten_targets: &[String],
    evidence: &str,
) -> bool {
    if crate::evidence_markers::has_mutation_marker(evidence) {
        return true;
    }
    if !unwritten_targets.is_empty() {
        return false;
    }
    use crate::completion_engine::CompletionCondition as CC;
    let write_conds: Vec<CC> = contract
        .conditions
        .iter()
        .filter(|c| {
            matches!(
                c,
                CC::WriteMarkerAcquired
                    | CC::WritePathAcquired { .. }
                    | CC::PatchMarkerAcquired
                    | CC::PatchPathAcquired { .. }
            )
        })
        .cloned()
        .collect();
    if write_conds.is_empty() {
        return false;
    }
    crate::outcome_verifier::OutcomeVerifier::unmet_conditions(evidence, 1.0, &write_conds)
        .is_empty()
}

fn unmet_verification_command(
    contract: &crate::completion_engine::SubgoalContract,
    evidence: &str,
) -> Option<String> {
    use crate::completion_engine::CompletionCondition as CC;
    use crate::cortical::contract_advance::condition_is_met;
    if let Some(cmd) = contract.conditions.iter().find_map(|c| match c {
        CC::CommandExecutionVerified { command }
        | CC::MathematicalExecutionVerified { command }
            if !condition_is_met(c, evidence) =>
        {
            Some(command.trim().to_string())
        }
        _ => None,
    }) {
        return Some(cmd);
    }
    contract
        .conditions
        .iter()
        .any(|c| matches!(c, CC::CommandMarkerAcquired) && !condition_is_met(c, evidence))
        .then(String::new)
}

pub(super) fn last_mutation_offset(clean_ev: &str) -> usize {
    crate::evidence_markers::WRITE_OR_PATCH_TAGS
        .iter()
        .filter_map(|m| clean_ev.rfind(m))
        .max()
        .unwrap_or(0)
}

pub(super) fn post_write_cmd_repair_strategy(
    contract: &crate::completion_engine::SubgoalContract,
    clean_ev: &str,
    last_mut: usize,
    h_content: &str,
) -> String {
    let tail = &clean_ev[last_mut..];
    let tb_target =
        crate::cortical::recovery::grounded_patch_target(tail).and_then(|(tb_path, _)| {
            contract
                .required_artifact_paths
                .iter()
                .find(|a| {
                    is_deliverable_alias(&tb_path, &a.path)
                        || crate::evidence_paths::paths_equivalent(&tb_path, &a.path)
                })
                .map(|a| a.path.clone())
        });
    let target = tb_target
        .or_else(|| {
            contract
                .required_artifact_paths
                .iter()
                .find(|a| a.path.ends_with(".py"))
                .map(|a| a.path.clone())
        })
        .or_else(|| {
            contract
                .required_artifact_paths
                .iter()
                .find(|a| crate::cortical::source_ref::is_code_or_test_path(&a.path))
                .map(|a| a.path.clone())
        })
        .or_else(|| contract.required_artifact_paths.first().map(|a| a.path.clone()));
    if let Some(p) = target {
        if p.ends_with(".py") {
            format!("surgical_edit:{}", p)
        } else {
            format!("edit_or_write:{}", p)
        }
    } else if h_content.starts_with("write_file:") {
        "repair failing deliverable or re-run verification command".to_string()
    } else {
        h_content.to_string()
    }
}

fn is_cmd_fail_deliverable_repair(
    active_strategy: &str,
    contract: &crate::completion_engine::SubgoalContract,
    evidence: &str,
    action: &AgentAction,
) -> bool {
    if !(active_strategy.starts_with("surgical_edit")
        || active_strategy.starts_with("edit_or_write:"))
        || contract.required_artifact_paths.is_empty()
    {
        return false;
    }
    let clean_ev = strip_read_bodies_for_markers(evidence);
    let last_mut = last_mutation_offset(&clean_ev);
    let failed = has_actionable_cmd_failure(&clean_ev[last_mut..]);
    if !failed {
        return false;
    }
    let action_path = match action {
        AgentAction::DiffPatch { path, .. }
        | AgentAction::ReplaceLines { path, .. }
        | AgentAction::PatchFunction { path, .. }
        | AgentAction::WriteFile { path, .. } => path.as_str(),
        _ => return false,
    };
    contract.required_artifact_paths.iter().any(|a| {
        is_deliverable_alias(action_path, &a.path)
            || crate::evidence_paths::paths_equivalent(action_path, &a.path)
    })
}

pub(super) fn last_artifact_mutation_offset(evidence: &str, path: &str) -> usize {
    let mut best = 0usize;
    let mut pos = 0usize;
    for line in evidence.split_inclusive('\n') {
        let t = line.trim_start();
        let is_mut =
            crate::evidence_markers::starts_with_any(t, &crate::evidence_markers::MUTATION_TAGS);
        if is_mut && line.contains(path) {
            best = pos;
        }
        pos += line.len();
    }
    best
}

pub(super) fn has_actionable_cmd_failure(tail: &str) -> bool {
    let pos = tail
        .rfind(crate::evidence_markers::tag::CMD_ERR)
        .into_iter()
        .chain(tail.rfind(crate::evidence_markers::tag::ACTION_FAILED))
        .max();
    let Some(i) = pos else {
        return false;
    };
    let block = &tail[i..];
    !(block.contains("execute_command: command not found")
        || block.contains("exit status: 127")
        || block.contains("ACTION_GATE_SECURITY_VIOLATION")
        || (block.contains("couldn't read") && block.contains("No such file or directory")))
}

pub(super) fn write_halt_conditions_satisfied(
    contract: &crate::completion_engine::SubgoalContract,
    evidence: &str,
) -> bool {
    use crate::completion_engine::CompletionCondition as CC;
    use crate::completion_engine::SubgoalCompletionEngine as SCE;
    use crate::cortical::contract_advance::condition_is_met;
    let has_unmet_patch = contract.conditions.iter().any(|c| {
        matches!(c, CC::PatchPathAcquired { .. } | CC::PatchMarkerAcquired)
            && !condition_is_met(c, evidence)
    });
    if has_unmet_patch {
        return false;
    }
    let has_write_condition = contract.conditions.iter().any(|c| {
        matches!(
            c,
            CC::WritePathAcquired { .. }
                | CC::WriteMarkerAcquired
                | CC::PatchPathAcquired { .. }
                | CC::PatchMarkerAcquired
        )
    });
    let no_recon_conditions = contract.conditions.iter().all(|c| match c {
        CC::WritePathAcquired { .. }
        | CC::WriteMarkerAcquired
        | CC::PatchPathAcquired { .. }
        | CC::PatchMarkerAcquired
        | CC::HaltDelivered
        | CC::MinBeliefScore(_)
        | CC::LineageEvidenceAcquired => true,
        CC::CommandMarkerAcquired
        | CC::CommandExecutionVerified { .. }
        | CC::ExpectedFailureEvidenced
        | CC::MathematicalExecutionVerified { .. } => condition_is_met(c, evidence),
        _ => false,
    });
    ((has_write_condition && no_recon_conditions)
        || SCE::reconnaissance_complete(contract, evidence, 1.0))
        && crate::cortical::terminal_gate::post_mutation_contracts_satisfied(contract, evidence)
}

#[cfg(test)]
mod post_write_command_tests {
    use super::{
        mutation_phase_satisfied, unmet_verification_command, write_halt_conditions_satisfied,
    };
    use crate::completion_engine::{ArtifactSpec, CompletionCondition as CC, SubgoalContract};

    fn lib_contract(conds: Vec<CC>) -> SubgoalContract {
        SubgoalContract {
            node_id: "task_1".to_string(),
            objective: "Create src/lib.rs".to_string(),
            conditions: conds,
            is_mutation_task: true,
            read_only: false,
            required_artifact_paths: vec![ArtifactSpec {
                path: "src/lib.rs".to_string(),
                reason: "test".to_string(),
            }],
        }
    }

    #[test]
    fn write_noop_satisfies_write_path_contract_and_advances() {
        let c = lib_contract(vec![
            CC::WritePathAcquired { path: "src/lib.rs".to_string() },
            CC::CommandMarkerAcquired,
        ]);
        let ev = concat!(
            "[WRITE_NOOP] src/lib.rs ",
            "-- content identical to existing file
",
        );
        assert!(mutation_phase_satisfied(&c, &[], ev));
        assert_eq!(unmet_verification_command(&c, ev), Some(String::new()));
        assert!(!write_halt_conditions_satisfied(&c, ev));
    }

    #[test]
    fn strict_write_marker_is_not_satisfied_by_write_noop() {
        let c = lib_contract(vec![
            CC::WriteMarkerAcquired,
            CC::WritePathAcquired { path: "src/lib.rs".to_string() },
        ]);
        let ev = concat!(
            "[WRITE_NOOP] src/lib.rs ",
            "-- content identical to existing file
",
        );
        assert!(!mutation_phase_satisfied(&c, &[], ev));
    }

    #[test]
    fn satisfied_command_marker_unlocks_post_write_halt() {
        let c = lib_contract(vec![
            CC::WritePathAcquired { path: "src/lib.rs".to_string() },
            CC::CommandMarkerAcquired,
        ]);
        let ev = concat!(
            "[WRITE_OK] src/lib.rs
",
            "[CMD_OK] Command: rustc --test src/lib.rs
",
            "Status: exit status: 0
",
        );
        assert!(mutation_phase_satisfied(&c, &[], ev));
        assert_eq!(unmet_verification_command(&c, ev), None);
        assert!(write_halt_conditions_satisfied(&c, ev));
    }

    #[test]
    fn multi_py_cmd_failure_allows_sibling_deliverable_repair() {
        use super::{
            is_cmd_fail_deliverable_repair, last_mutation_offset, post_write_cmd_repair_strategy,
        };
        use crate::agent_protocol::AgentAction;
        let c = SubgoalContract {
            node_id: "a3".into(),
            objective: "Create slugify.py and test_slugify.py".into(),
            conditions: vec![],
            is_mutation_task: true,
            read_only: false,
            required_artifact_paths: vec![
                ArtifactSpec { path: "a3/slugify.py".into(), reason: "s".into() },
                ArtifactSpec { path: "a3/test_slugify.py".into(), reason: "t".into() },
            ],
        };
        let ev = concat!(
            "[WRITE_OK] a3/slugify.py\n[WRITE_OK] a3/test_slugify.py\n",
            "[ACTION FAILED] exit status: 1\n",
            "File \"a3/test_slugify.py\", line 4, in <module>\n"
        );
        let lm = last_mutation_offset(ev);
        let strat = post_write_cmd_repair_strategy(
            &c,
            ev,
            lm,
            "execute_command:python3 a3/test_slugify.py",
        );
        assert_eq!(strat, "surgical_edit:a3/test_slugify.py");
        let edit_impl = AgentAction::DiffPatch {
            _thought_process: None,
            path: "a3/slugify.py".into(),
            search: "x".into(),
            replace: "y".into(),
            reasoning: "fix slugify".into(),
        };
        assert!(is_cmd_fail_deliverable_repair(&strat, &c, ev, &edit_impl));
    }

    #[test]
    fn rust_cmd_failure_selects_edit_or_write_not_execute_command() {
        use super::{last_mutation_offset, post_write_cmd_repair_strategy};
        let c = lib_contract(vec![]);
        let ev = "[WRITE_OK] src/lib.rs\n[ACTION FAILED] exit status: 1\n";
        let lm = last_mutation_offset(ev);
        let strat =
            post_write_cmd_repair_strategy(&c, ev, lm, "execute_command:rustc --test src/lib.rs");
        assert_eq!(strat, "edit_or_write:src/lib.rs");
    }

    #[test]
    fn unmet_patch_condition_blocks_write_halt() {
        let c = lib_contract(vec![
            CC::WritePathAcquired { path: "src/lib.rs".to_string() },
            CC::PatchPathAcquired {
                kind: "DIFF_PATCH_OK".to_string(),
                path: "src/lib.rs".to_string(),
                function_name: None,
            },
        ]);
        let ev = "[WRITE_OK] src/lib.rs\n";
        assert!(!write_halt_conditions_satisfied(&c, ev));
        let ev2 = "[WRITE_OK] src/lib.rs\n[DIFF_PATCH_OK] src/lib.rs\n";
        assert!(write_halt_conditions_satisfied(&c, ev2));
    }

    #[test]
    fn patch_idempotent_satisfies_mutation_phase_without_artifacts() {
        let mut c = lib_contract(vec![CC::PatchPathAcquired {
            kind: "DIFF_PATCH_OK".to_string(),
            path: "tmp/stress/c7/config.toml".to_string(),
            function_name: None,
        }]);
        c.required_artifact_paths.clear();
        let ev = "[READ_OK] tmp/stress/c7/config.toml\n[PATCH_IDEMPOTENT_OK] tmp/stress/c7/config.toml:diff_patch\n";
        assert!(mutation_phase_satisfied(&c, &[], ev));
        assert!(write_halt_conditions_satisfied(&c, ev));
    }

    #[test]
    fn mutation_offset_and_actionable_cmd_failure_checks() {
        let ev = concat!(
            "[WRITE_OK] a.toml\n[READ_OK] a.toml\n",
            "[DIFF_PATCH_OK] Applied changes to a.toml\n"
        );
        let off = super::last_artifact_mutation_offset(ev, "a.toml");
        assert!(ev[off..].starts_with("[DIFF_PATCH_OK]"));
        assert!(!ev[off..].contains("[READ_OK]"));
        let e127 =
            concat!("[ACTION FAILED] exit status: 127\n", "execute_command: command not found");
        assert!(!super::has_actionable_cmd_failure(e127));
        let e1 = "[ACTION FAILED] exit status: 1\nerror[E0308]";
        assert!(super::has_actionable_cmd_failure(e1));
    }
}

#[cfg(test)]
mod scaffold_retire_tests {
    use super::scaffold_write_targets as targets;

    #[test]
    fn finds_targets_only_for_pure_scaffolds() {
        let a4 = r#"execute_command 'mkdir -p d && echo "r = 3" > d/a.toml && echo "{\"r\": 3}" > d/a.json'"#;
        assert_eq!(targets(a4), Some(vec!["d/a.toml", "d/a.json"]));
        assert_eq!(targets("execute_command:python3 x.py > out.txt"), None);
        assert_eq!(targets("execute_command:mkdir -p d"), None);
    }
}
