//! Phase resolution, recovery overrides, and coverage gating for `handle_strategize`.

use super::super::preflight::*;
use super::super::recovery_gates::*;
use super::super::write_gate::deliverable_contract_defects;
use super::super::*;
use super::{
    mutation_phase_satisfied, objective_requires_execute_command_only, strategize_signals,
    unmet_verification_command,
};

pub(super) struct StrategyPhaseState {
    pub(super) active_strategy: String,
    pub(super) unwritten_targets: Vec<String>,
    pub(super) write_phase_ready: bool,
    pub(super) auto_verify_path: Option<String>,
    pub(super) stuck_forced_reread_target: Option<String>,
    pub(super) deadlock_coder_target: Option<String>,
    pub(super) coverage_gap: Option<(u32, u32)>,
}

struct WritePhaseInputs {
    coverage_gaps_closed: bool,
    pytest_inspect_pending: bool,
    pytest_failure_unresolved: bool,
    requires_structured_deliverable_early: bool,
    unread_source_refs: Vec<String>,
    command_only_objective: bool,
    write_phase_ready: bool,
}

struct PhaseScratch {
    active_strategy: String,
    unwritten_targets: Vec<String>,
    write_phase_ready: bool,
    auto_verify_path: Option<String>,
    stuck_forced_reread_target: Option<String>,
    deadlock_coder_target: Option<String>,
    unread_source_refs: Vec<String>,
    coverage_gaps_closed: bool,
    pytest_inspect_pending: bool,
    pytest_failure_unresolved: bool,
    read_loop_vetoed_since_edit: bool,
}

impl CorticalLoop {
    pub(super) fn prepare_strategy_phase(
        &mut self,
        session: &mut EpistemicSession,
        mission: &str,
        h_content: &str,
        status: &ContractStatus,
        current_belief: f32,
        allow_full_rewrite: bool,
    ) -> std::result::Result<StrategyPhaseState, CortexState> {
        let mut scratch = self.compute_initial_strategy_phase(
            session,
            h_content,
            status.clone(),
            current_belief,
            allow_full_rewrite,
        )?;
        Ok(self.apply_recovery_and_coverage_phase(
            session,
            mission,
            current_belief,
            allow_full_rewrite,
            &mut scratch,
        ))
    }

    fn compute_initial_strategy_phase(
        &mut self,
        session: &mut EpistemicSession,
        h_content: &str,
        status: ContractStatus,
        current_belief: f32,
        allow_full_rewrite: bool,
    ) -> std::result::Result<PhaseScratch, CortexState> {
        let unwritten_targets: Vec<String> = session
            .contract
            .required_artifact_paths
            .iter()
            .map(|a| a.path.clone())
            .filter(|p| {
                !crate::evidence_markers::has_artifact_write(&session.local_evidence, p)
                    && !artifact_denied_by_policy(&session.local_evidence, p)
            })
            .collect();

        let (recon_ready_for_write, has_recon_conditions) =
            compute_recon_readiness_for_write(session, &unwritten_targets, current_belief);
        let inputs = self.collect_write_phase_inputs(
            session,
            &unwritten_targets,
            recon_ready_for_write,
            has_recon_conditions,
        );

        let auto_verify_path = strategize_signals::auto_verify_path(session);
        let read_loop_vetoed_since_edit = strategize_signals::read_loop_vetoed_since_edit(session);
        let stuck_forced_reread_target = strategize_signals::stuck_forced_reread_target(session);
        let mutation_satisfied = compute_mutation_satisfied(session, &unwritten_targets);
        let pending_verify_cmd =
            unmet_verification_command(&session.contract, &session.local_evidence);
        let decision = super::phase_transition::decide_phase_strategy(
            &super::phase_transition::PhaseContext {
                contract: &session.contract,
                evidence: &session.local_evidence,
                h_content,
                status,
                coverage_complete: session.coverage.coverage_pct() >= 99.9,
                has_interior_gap: session.coverage.largest_interior_gap().is_some(),
                has_gap: session.coverage.largest_gap().is_some(),
                unwritten_targets: &unwritten_targets,
                recon_ready_for_write,
                has_recon_conditions,
                pytest_inspect_pending: inputs.pytest_inspect_pending,
                pytest_failure_unresolved: inputs.pytest_failure_unresolved,
                requires_structured_deliverable_early: inputs.requires_structured_deliverable_early,
                unread_source_refs: &inputs.unread_source_refs,
                command_only_objective: inputs.command_only_objective,
                write_phase_ready: inputs.write_phase_ready,
                auto_verify_path: &auto_verify_path,
                read_loop_vetoed_since_edit,
                stuck_forced_reread_target: &stuck_forced_reread_target,
                mutation_satisfied,
                pending_verify_cmd: &pending_verify_cmd,
                compile_resolved: !session.compile_remediation.is_active(),
            },
            &super::phase_transition::RealFsProbe,
        );
        for msg in decision.logs {
            self.log(msg);
        }
        for note in decision.evidence_notes {
            session.local_evidence.push_str(&note);
        }
        let mut active_strategy = decision.active_strategy;

        if !session.contract.read_only && stuck_forced_reread_target.is_none() {
            self.normalize_source_ref(
                session,
                &mut active_strategy,
                &inputs.unread_source_refs,
                &unwritten_targets,
                inputs.pytest_failure_unresolved,
                allow_full_rewrite,
            );
        }

        let deadlock_coder_target = self.apply_deliverable_lock(
            session,
            &mut active_strategy,
            inputs.requires_structured_deliverable_early,
            recon_ready_for_write,
            inputs.pytest_inspect_pending,
            inputs.pytest_failure_unresolved,
            allow_full_rewrite,
            read_loop_vetoed_since_edit,
            stuck_forced_reread_target.is_some(),
        );

        self.check_and_apply_deadlock_breakers(session, &mut active_strategy, current_belief)?;

        let patch_function_strategy = active_strategy.starts_with("patch_function:");
        self.log(format!(
            "[CORTEX RECOVERY CHECK] strategy=`{}` patch_function={} write_phase_ready={} evidence_bytes={} coverage={:.1}% gap={:?}",
            active_strategy,
            patch_function_strategy,
            inputs.write_phase_ready,
            session.local_evidence.len(),
            session.coverage.coverage_pct(),
            session.coverage.largest_interior_gap().or_else(|| session.coverage.largest_gap())
        ));
        Ok(PhaseScratch {
            active_strategy,
            unwritten_targets,
            write_phase_ready: inputs.write_phase_ready,
            auto_verify_path,
            stuck_forced_reread_target,
            deadlock_coder_target,
            unread_source_refs: inputs.unread_source_refs,
            coverage_gaps_closed: inputs.coverage_gaps_closed,
            pytest_inspect_pending: inputs.pytest_inspect_pending,
            pytest_failure_unresolved: inputs.pytest_failure_unresolved,
            read_loop_vetoed_since_edit,
        })
    }

    fn collect_write_phase_inputs(
        &mut self,
        session: &mut EpistemicSession,
        unwritten_targets: &[String],
        recon_ready_for_write: bool,
        has_recon_conditions: bool,
    ) -> WritePhaseInputs {
        // Coverage gate: `reconnaissance_complete` returns true once every
        // `ReadPathAcquired` has a `[READ_OK]` even if truncated. The coverage
        // ledger is the authority on whether required reads are complete.
        let coverage_gaps_closed = session
            .coverage
            .largest_interior_gap()
            .or_else(|| session.coverage.largest_gap())
            .is_none();
        let pytest_inspect_pending =
            unresolved_pytest_conformance_needs_inspection(&session.local_evidence);
        let pytest_failure_unresolved =
            unresolved_pytest_conformance_failure(&session.local_evidence);
        let target_is_code_early = session
            .contract
            .required_artifact_paths
            .iter()
            .any(|a| crate::cortical::source_ref::is_code_or_test_path(&a.path));
        let requires_structured_deliverable_early = !target_is_code_early
            && (crate::completion_engine::requires_semantic_verification(
                &session.contract.objective,
            ) || !deliverable_contract_defects(&session.contract.objective, "").is_empty());
        let unread_source_refs = self.collect_unread_source_refs(
            session,
            requires_structured_deliverable_early,
            target_is_code_early,
            coverage_gaps_closed,
            pytest_failure_unresolved,
        );

        let command_only_objective =
            objective_requires_execute_command_only(&session.contract.objective);
        let cmd_before_data_artifact = !target_is_code_early
            && !unwritten_targets.is_empty()
            && unmet_verification_command(&session.contract, &session.local_evidence).is_some()
            && {
                let ol = session.contract.objective.to_ascii_lowercase();
                ol.contains("run ")
                    || ol.contains("execute ")
                    || ol.contains("python")
                    || ol.contains("output")
            };
        let write_phase_ready = !command_only_objective
            && !cmd_before_data_artifact
            && Self::write_phase_ready(
                &session.contract,
                unwritten_targets,
                recon_ready_for_write || !has_recon_conditions,
            )
            && unread_source_refs.is_empty()
            && (coverage_gaps_closed || pytest_inspect_pending || pytest_failure_unresolved);

        WritePhaseInputs {
            coverage_gaps_closed,
            pytest_inspect_pending,
            pytest_failure_unresolved,
            requires_structured_deliverable_early,
            unread_source_refs,
            command_only_objective,
            write_phase_ready,
        }
    }

    fn check_and_apply_deadlock_breakers(
        &mut self,
        session: &mut EpistemicSession,
        active_strategy: &mut String,
        current_belief: f32,
    ) -> std::result::Result<(), CortexState> {
        let stall_vetoes =
            crate::evidence_ledger::EvidenceLedger::from_evidence(&session.local_evidence)
                .facts(None)
                .vetoes_since_progress;
        if stall_vetoes >= 10 {
            session
                .local_evidence
                .push_str("\n[REPAIR_STALLED] Too many vetoes without progress; failing node.\n");
            self.log(format!(
                ">> [CORTEX HARD STOP] {} vetoes without progress; failing node.",
                stall_vetoes
            ));
            return Err(CortexState::Fail { belief: current_belief.min(0.49) });
        }

        let stalled_unlock = active_strategy
            .strip_prefix("patch_function:")
            .and_then(|r| r.rsplit_once(':'))
            .and_then(|(tp, fn_name)| {
                let f = fn_name.trim();
                let stalled = stalled_python_repair_symbols(&session.local_evidence, Some(tp));
                stalled.contains(f).then(|| (tp.to_string(), f.to_string()))
            });
        if let Some((tp, f)) = stalled_unlock {
            *active_strategy = format!("surgical_edit:{}", tp);
            self.log(format!(
                "\x1b[1;33m>> [DEADLOCK BREAKER]\x1b[0m stalled `{}`; unlocking to `{}`.",
                f, active_strategy
            ));
        }

        let clean_ev = strip_read_bodies_for_markers(&session.local_evidence);
        let lines: Vec<&str> = clean_ev.lines().collect();
        let last_ok = lines
            .iter()
            .rposition(|l| {
                let t = l.trim_start();
                crate::evidence_markers::starts_with_any(
                    t,
                    &[
                        crate::evidence_markers::tag::WRITE_OK,
                        crate::evidence_markers::tag::REPLACE_LINES_OK,
                        crate::evidence_markers::tag::DIFF_PATCH_OK,
                        crate::evidence_markers::tag::PATCH_FUNCTION_OK,
                        crate::evidence_markers::tag::READ_OK,
                        crate::evidence_markers::tag::READ_CHUNK_OK,
                        crate::evidence_markers::tag::SEARCH_CODE_OK,
                        crate::evidence_markers::tag::CMD_OK,
                        crate::evidence_markers::tag::CODER_RECOVERY,
                    ],
                )
            })
            .unwrap_or(0);
        let since_ok = lines[last_ok..].join("\n");
        let v_count = strategy_violation_count(&since_ok);
        let protected_phase_strategy = active_strategy == "halt"
            || active_strategy.starts_with("write_file:")
            || active_strategy == "execute_command"
            || active_strategy.starts_with("execute_command:");
        if v_count >= 3 && !active_strategy.is_empty() && !protected_phase_strategy {
            if let Some(rest) = active_strategy.strip_prefix("patch_function:") {
                if let Some((tp, _)) = rest.rsplit_once(':') {
                    *active_strategy = format!("surgical_edit:{}", tp);
                } else {
                    active_strategy.clear();
                }
            } else {
                active_strategy.clear();
            }
            self.log(format!(
                concat!(
                    "\x1b[1;33m>> [DEADLOCK BREAKER]\x1b[0m ",
                    "{} strategy violations since progress; ",
                    "new strategy=`{}`",
                ),
                v_count, active_strategy
            ));
        }
        Ok(())
    }

    fn apply_unread_source_ref_gate(
        &mut self,
        session: &EpistemicSession,
        scratch: &mut PhaseScratch,
    ) {
        if !scratch.unread_source_refs.is_empty()
            && !scratch.pytest_inspect_pending
            && !scratch.read_loop_vetoed_since_edit
            && scratch.stuck_forced_reread_target.is_none()
            && scratch.active_strategy != "halt"
            && !scratch.active_strategy.starts_with("halt:")
            && !crate::cortical::source_ref::is_live_unread_read_strategy(
                &scratch.active_strategy,
                &session.local_evidence,
                session.coverage.current_path(),
                scratch.coverage_gaps_closed,
            )
            && !scratch.active_strategy.starts_with("surgical_edit")
            && !scratch.active_strategy.starts_with("patch_function:")
        {
            let src = &scratch.unread_source_refs[0];
            if std::path::Path::new(src).is_file() {
                scratch.active_strategy = format!("read_file:{}", src);
                self.log(format!(
                    "\x1b[1;35m>> [SOURCE_REF GATE]\x1b[0m Referenced source `{}` unread before mutation; forcing `{}`.",
                    src, scratch.active_strategy
                ));
            } else {
                self.log(format!(
                    "\x1b[1;35m>> [SOURCE_REF GATE]\x1b[0m Referenced source `{}` does not exist; skipping.",
                    src
                ));
            }
        }
    }

    fn apply_unwritten_target_write_fallback(
        &mut self,
        session: &EpistemicSession,
        allow_full_rewrite: bool,
        scratch: &mut PhaseScratch,
    ) {
        let target_is_code_in_recovery = session
            .contract
            .required_artifact_paths
            .iter()
            .any(|a| crate::cortical::source_ref::is_code_or_test_path(&a.path));
        let defer_data_write_for_cmd = !target_is_code_in_recovery
            && !scratch.unwritten_targets.is_empty()
            && scratch.unread_source_refs.is_empty()
            && {
                let ol = session.contract.objective.to_ascii_lowercase();
                ol.contains("run ")
                    || ol.contains("execute ")
                    || ol.contains("python")
                    || ol.contains("output")
            };
        if defer_data_write_for_cmd {
            if let Some(cmd) =
                unmet_verification_command(&session.contract, &session.local_evidence)
            {
                scratch.active_strategy = if cmd.is_empty() {
                    "execute_command".to_string()
                } else {
                    format!("execute_command:{}", cmd)
                };
            }
        }

        let active_cmd_is_mandated_recon = scratch.active_strategy
            .strip_prefix("execute_command:")
            .is_some_and(|cmd| {
                let targets_unwritten = scratch.unwritten_targets.iter().any(|u| {
                    cmd.contains(u.as_str())
                        || std::path::Path::new(u)
                            .file_name()
                            .and_then(|f| f.to_str())
                            .is_some_and(|fname| cmd.contains(fname))
                });
                !targets_unwritten
                    && session.contract.conditions.iter().any(|c| {
                        matches!(
                            c,
                            crate::completion_engine::CompletionCondition::CommandExecutionVerified { command }
                                | crate::completion_engine::CompletionCondition::MathematicalExecutionVerified { command }
                                if command.trim() == cmd.trim()
                        ) && !crate::cortical::contract_advance::condition_is_met(
                            c,
                            &session.local_evidence,
                        )
                    })
            });

        if !scratch.unwritten_targets.is_empty()
            && scratch.active_strategy.starts_with("execute_command:")
            && !active_cmd_is_mandated_recon
            && !(defer_data_write_for_cmd
                && unmet_verification_command(&session.contract, &session.local_evidence).is_some())
            && !session.contract.conditions.iter().any(|c| {
                matches!(
                    c,
                    crate::completion_engine::CompletionCondition::PatchMarkerAcquired
                        | crate::completion_engine::CompletionCondition::PatchPathAcquired { .. }
                )
            })
        {
            let has_any_read = session
                .local_evidence
                .contains(crate::evidence_markers::tag::READ_OK)
                || session.local_evidence.contains(crate::evidence_markers::tag::READ_CHUNK_OK)
                || session.local_evidence.contains(crate::evidence_markers::tag::READ_FUNCTION_OK);
            let obj_lower = session.contract.objective.to_lowercase();
            let asks_to_read = obj_lower
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|w| matches!(w, "read" | "inspect" | "examine"));
            if asks_to_read && !has_any_read {
                scratch.active_strategy =
                    "read required source and test files before creating the deliverable"
                        .to_string();
            } else {
                let t = &scratch.unwritten_targets[0];
                let existing_py = !allow_full_rewrite
                    && t.ends_with(".py")
                    && std::fs::read_to_string(t.as_str())
                        .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
                        .unwrap_or(false)
                    && strip_read_bodies_for_markers(&session.local_evidence)
                        .contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED);
                scratch.active_strategy = if existing_py {
                    format!("surgical_edit:{}", t)
                } else {
                    format!("write_file:{}", t)
                };
            }
        }
    }

    fn apply_completion_fast_halt(
        &mut self,
        session: &EpistemicSession,
        scratch: &mut PhaseScratch,
    ) {
        use crate::completion_engine::CompletionCondition as C;
        let conds = &session.contract.conditions;
        let command_only = scratch.unwritten_targets.is_empty()
            && conds.iter().any(|c| matches!(c, C::CommandMarkerAcquired))
            && conds.iter().all(|c| matches!(c, C::CommandMarkerAcquired | C::HaltDelivered));
        let expected_failure_only = scratch.unwritten_targets.is_empty()
            && conds.iter().any(|c| matches!(c, C::ExpectedFailureEvidenced))
            && conds.iter().all(|c| {
                matches!(
                    c,
                    C::ExpectedFailureEvidenced | C::HaltDelivered | C::MinBeliefScore(_)
                )
            });
        let last_exit_ok = session
            .local_evidence
            .rsplit_once("Status: exit status: ")
            .is_some_and(|(_, rest)| rest.lines().next().map(str::trim) == Some("0"));
        if command_only
            && last_exit_ok
            && crate::outcome_verifier::OutcomeVerifier::unmet_conditions(
                &session.local_evidence,
                1.0,
                &[C::CommandMarkerAcquired],
            )
            .is_empty()
        {
            scratch.active_strategy = "halt".to_string();
            self.log(">> [CORTEX] Command succeeded; forcing `halt`.".to_string());
        } else if expected_failure_only
            && crate::outcome_verifier::OutcomeVerifier::unmet_conditions(
                &session.local_evidence,
                1.0,
                &[C::ExpectedFailureEvidenced],
            )
            .is_empty()
        {
            scratch.active_strategy = "halt".to_string();
            self.log(">> [CORTEX] Expected failure evidenced; forcing `halt`.".to_string());
        }
    }

    fn apply_recovery_and_coverage_phase(
        &mut self,
        session: &mut EpistemicSession,
        mission: &str,
        current_belief: f32,
        allow_full_rewrite: bool,
        scratch: &mut PhaseScratch,
    ) -> StrategyPhaseState {
        self.apply_ast_unaddressable_recovery(session, &mut scratch.active_strategy);

        if !scratch.pytest_inspect_pending && !scratch.pytest_failure_unresolved {
            if scratch.unread_source_refs.is_empty() {
                self.apply_post_read_mutation_pivot(
                    session,
                    &mut scratch.active_strategy,
                    mission,
                    scratch.write_phase_ready,
                );

                self.apply_patch_command_phase(
                    session,
                    &mut scratch.active_strategy,
                    mission,
                    scratch.write_phase_ready,
                );
            }

            self.apply_contract_first_recon(
                session,
                &mut scratch.active_strategy,
                scratch.write_phase_ready,
            );
        }

        self.apply_unread_source_ref_gate(session, scratch);
        self.apply_unwritten_target_write_fallback(session, allow_full_rewrite, scratch);

        self.apply_halt_veto_recovery(session);

        if !scratch.pytest_inspect_pending && !scratch.pytest_failure_unresolved {
            self.apply_post_search_expansion(
                session,
                &mut scratch.active_strategy,
                current_belief,
                scratch.write_phase_ready,
            );
        }

        // [COVERAGE MANDATE] precedence: any remaining unread range outranks
        // the completion/halt mandate -- the strategist must read the gap
        // before summarizing or halting (the deliverable verifier gates the
        // halt's line claims on this same ledger). Write-phase and
        // critic-veto recovery mandates keep precedence so an in-flight
        // deliverable is never interrupted by a read directive.
        let coverage_gap =
            session.coverage.largest_interior_gap().or_else(|| session.coverage.largest_gap());

        self.apply_coverage_overrides(
            session,
            &mut scratch.active_strategy,
            coverage_gap,
            scratch.pytest_inspect_pending,
            scratch.pytest_failure_unresolved,
            scratch.stuck_forced_reread_target.is_some(),
        );
        self.apply_completion_fast_halt(session, scratch);

        StrategyPhaseState {
            active_strategy: std::mem::take(&mut scratch.active_strategy),
            unwritten_targets: std::mem::take(&mut scratch.unwritten_targets),
            write_phase_ready: scratch.write_phase_ready,
            auto_verify_path: scratch.auto_verify_path.take(),
            stuck_forced_reread_target: scratch.stuck_forced_reread_target.take(),
            deadlock_coder_target: scratch.deadlock_coder_target.take(),
            coverage_gap,
        }
    }
}

fn compute_recon_readiness_for_write(
    session: &EpistemicSession,
    unwritten_targets: &[String],
    current_belief: f32,
) -> (bool, bool) {
    let recon_ready = crate::completion_engine::SubgoalCompletionEngine::reconnaissance_complete(
        &session.contract,
        &session.local_evidence,
        current_belief,
    );
    if unwritten_targets.is_empty() {
        (
            recon_ready,
            crate::completion_engine::SubgoalCompletionEngine::has_recon_conditions(
                &session.contract,
            ),
        )
    } else {
        let mut write_contract = session.contract.clone();
        write_contract.conditions.retain(|c| match c {
            crate::completion_engine::CompletionCondition::CommandExecutionVerified { command }
            | crate::completion_engine::CompletionCondition::MathematicalExecutionVerified {
                command,
            } => !unwritten_targets.iter().any(|u| {
                command.contains(u.as_str())
                    || std::path::Path::new(u)
                        .file_name()
                        .and_then(|f| f.to_str())
                        .is_some_and(|fname| command.contains(fname))
            }),
            _ => true,
        });
        (
            crate::completion_engine::SubgoalCompletionEngine::reconnaissance_complete(
                &write_contract,
                &session.local_evidence,
                current_belief,
            ),
            crate::completion_engine::SubgoalCompletionEngine::has_recon_conditions(
                &write_contract,
            ),
        )
    }
}

fn compute_mutation_satisfied(session: &EpistemicSession, unwritten_targets: &[String]) -> bool {
    let base_satisfied =
        mutation_phase_satisfied(&session.contract, unwritten_targets, &session.local_evidence);
    if !base_satisfied {
        return false;
    }
    let paths: Vec<_> = session
        .contract
        .conditions
        .iter()
        .filter(|c| {
            let d = format!("{:?}", c);
            d.starts_with("WritePathAcquired") || d.starts_with("PatchPathAcquired")
        })
        .cloned()
        .collect();
    crate::outcome_verifier::OutcomeVerifier::unmet_conditions(&session.local_evidence, 1.0, &paths)
        .is_empty()
}
