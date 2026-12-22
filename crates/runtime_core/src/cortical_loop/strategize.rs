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
pub(crate) use super::recovery_gates::{
    auto_halt_report_gate_pass, strip_read_bodies_for_markers, veto_mandated_pivot_ok,
    veto_pivot_strategy,
};

impl CorticalLoop {
    pub(super) async fn handle_strategize(
        &mut self,
        turn: u32,
        session: &mut EpistemicSession,
        mission: &str,
        world_context: &str,
    ) -> Result<CortexState> {
        let best_node = match session.graph.select_best_hypothesis().cloned() {
            Some(node) => node,
            None => {
                // D (no-selectable-hypothesis recovery): a node must not die
                // merely because every hypothesis decayed below the 0.15
                // selection floor. Log the condition (it was previously a
                // silent turn), then attempt ONE regeneration pass. Content
                // identical to any existing hypothesis -- including the dead
                // one that just fell below the floor -- is skipped, so this
                // can never resurrect a poisoned strategy.
                self.log(
                    "\x1b[1;31m>> [CORTEX] No selectable hypothesis (threshold 0.15). Attempting one regeneration.\x1b[0m"
                        .to_string(),
                );
                let rem: Vec<String> = session
                    .contract
                    .required_artifact_paths
                    .iter()
                    .map(|a| a.path.clone())
                    .filter(|p| {
                        !crate::evidence_markers::has_artifact_write(
                            &session.local_evidence, p)
                            && !artifact_denied_by_policy(
                                &session.local_evidence, p)
                    })
                    .collect();
                if let Some(nt) = rem.first() {
                    let cand = format!("write_file:{}", nt);
                    let nm =
                        crate::cortical::util::normalize_strategy(
                            &cand);
                    let has = session.graph.nodes.values().any(|n| {
                        matches!(n.kind, NodeKind::Hypothesis)
                            && crate::cortical::util::normalize_strategy(
                                &n.content) == nm
                    });
                    if !has {
                        let hid = session.graph.add_node(
                            NodeKind::Hypothesis, &cand, 0.51, 100);
                        session.best_hypothesis_id = Some(hid);
                        return Ok(CortexState::Strategize);
                    }
                }
                session.budget.record_call();
                let sig_conds: Vec<String> =
                    session.contract.conditions.iter().map(|c| format!("{:?}", c)).collect();
                let contract_sig = crate::episodic::contract_signature(&sig_conds);
                if let Ok(hyps) = EpistemicEngine::generate_hypotheses_with_signature(
                    &self.client,
                    &self.api_key,
                    mission,
                    world_context,
                    &contract_sig,
                )
                .await
                {
                    let mut existing_candidates = Vec::new();
                    for h in hyps {
                        let h_norm = crate::cortical::util::normalize_strategy(&h);
                        let existing_id = session.graph.find_by_content(&h).or_else(|| {
                            session
                                .graph
                                .nodes
                                .iter()
                                .find(|(_, n)| {
                                    matches!(n.kind, NodeKind::Hypothesis)
                                        && crate::cortical::util::normalize_strategy(&n.content)
                                            == h_norm
                                })
                                .map(|(id, _)| *id)
                        });
                        if let Some(eid) = existing_id {
                            existing_candidates.push((eid, h));
                            continue;
                        }
                        let hid = session.graph.add_node(NodeKind::Hypothesis, &h, 0.51, 100);
                        session.best_hypothesis_id = Some(hid);
                        self.log(format!(
                            "\x1b[1;36m>> [CORTEX HYPOTHESIS REGENERATION]\x1b[0m Injected `{}`.",
                            h
                        ));
                        return Ok(CortexState::Strategize);
                    }
                    let restores = strip_read_bodies_for_markers(&session.local_evidence)
                        .matches("[HYPOTHESIS_FLOOR_RESTORED]")
                        .count();
                    if restores < 2 {
                        for (eid, h) in existing_candidates {
                            let target = h.split_once(':').map(|(_, r)| r.trim()).unwrap_or("");
                            if !target.is_empty()
                                && artifact_denied_by_policy(&session.local_evidence, target)
                            {
                                continue;
                            }
                            session.graph.promote_hypothesis(eid, 0.51);
                            session.best_hypothesis_id = Some(eid);
                            session.local_evidence.push_str(&format!(
                                "\n[HYPOTHESIS_FLOOR_RESTORED] Restored `{}` to 0.51 for self-correction.\n",
                                h
                            ));
                            self.log(format!(
                                "\x1b[1;36m>> [CORTEX HYPOTHESIS RESTORE]\x1b[0m Restored `{}` to 0.51.",
                                h
                            ));
                            return Ok(CortexState::Strategize);
                        }
                    }
                }
                self.log(
                    "\x1b[1;31m>> [CORTEX] Regeneration produced no new hypotheses; failing node.\x1b[0m"
                        .to_string(),
                );
                let best_belief = session.graph.best_hypothesis_belief();
                return Ok(CortexState::Fail { belief: best_belief });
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

        // 1. Evaluate the contract, but NEVER turn artifact existence into
        // unconditional node completion.
        //
        // WRITE_OK means the write action succeeded. The enclosing node may
        // still require reads, searches, source evidence, analysis, and/or
        // epistemic verification.
        let status =
            ContractEvaluator::evaluate(&session.contract, &session.local_evidence, current_belief);

        if status == ContractStatus::Satisfied {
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

                return Ok(CortexState::Complete {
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
            let errs = clean_ev.lines().filter(|l| {
                let t = l.trim_start();
                t.starts_with("[ACTION FAILED]")
                    || t.starts_with("[CMD_ERR]")
                    || t.starts_with("[ACTION_GATE_SECURITY_VIOLATION]")
                    || t.starts_with("[LOOP_VETO]")
            }).count();
            if errs >= 2 {
                session.local_evidence.push_str(
                    "\n[TASK_REFUSED] Unbindable effectful objective.\n",
                );
                self.log(
                    ">> [CORTEX REFUSAL] Unbindable objective; failing."
                        .to_string(),
                );
                return Ok(CortexState::Fail { belief: current_belief });
            }
        }
        let raw_ev = session.collect_evidence(h_id);
        let evidence_history = if raw_ev.chars().count() <= 150_000 {
            raw_ev
        } else {
            crate::epistemic_engine::EpistemicEngine::compress_preserving_reads_budget_cap(
                &raw_ev, 16_000, 24_000, 190_000, 55_000,
            )
        };

        // Phase-aware mandate:
        //
        // A generic recon marker is NOT sufficient to enter the write phase.
        // The deterministic contract must prove every non-output condition
        // first: reads, searches, source evidence, and belief threshold.
        //
        // Only after that gate passes may the strategist be encouraged
        // to produce the required deliverable.

        // Owned strings: this must not borrow `session`, which is passed as
        // `&mut` to the recovery hooks below.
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

        let recon_ready =
            crate::completion_engine::SubgoalCompletionEngine::reconnaissance_complete(
                &session.contract,
                &session.local_evidence,
                current_belief,
            );
        let (recon_ready_for_write, has_recon_conditions_for_write) = if unwritten_targets
            .is_empty()
        {
            (
                recon_ready,
                crate::completion_engine::SubgoalCompletionEngine::has_recon_conditions(
                    &session.contract,
                ),
            )
        } else {
            let mut write_contract = session.contract.clone();
            write_contract.conditions.retain(|c| match c {
                crate::completion_engine::CompletionCondition::CommandExecutionVerified {
                    command,
                }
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
        };

        // An outstanding artifact may enter the write phase only after the
        // deterministic reconnaissance contract is actually satisfied.
        // A single successful command is evidence for that command only; it
        // must never bypass the remaining reconnaissance conditions.
        // Coverage gate: `reconnaissance_complete` returns true as soon as
        // every `ReadPathAcquired` condition has a matching `[READ_OK]` in
        // evidence, even when that read was TRUNCATED (e.g. first read of a
        // 2225-line file returned only the first 1189 lines). Without this
        // gate, the phase transition forces `write_file:<deliverable>` with
        // 53.5% coverage -- the strategist then writes a half-formed report
        // about code it has not read, and the mission burns its turn budget
        // on rewrite loops.
        //
        // `write_phase_ready` means "we have enough information to author
        // the deliverable". The coverage ledger is the only authority on
        // whether the required reads are actually complete.
        let coverage_gaps_closed = session
            .coverage
            .largest_interior_gap()
            .or_else(|| session.coverage.largest_gap())
            .is_none();
        let has_recon_conditions = has_recon_conditions_for_write;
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
        let unread_source_refs: Vec<String> = if !session.contract.read_only
            && !requires_structured_deliverable_early
            && (target_is_code_early || session.contract.is_mutation_task)
            && !crate::evidence_markers::has_mutation_marker(&session.local_evidence)
        {
            let targets: Vec<String> =
                session.contract.required_artifact_paths.iter().map(|a| a.path.clone()).collect();
            let raw_refs = crate::cortical::source_ref::unread_referenced_sources(
                &session.contract.objective,
                &targets,
                &session.local_evidence,
                session.coverage.current_path(),
                !coverage_gaps_closed,
            );
            let needs_existing_read = |p: &str| -> bool {
                let is_write_target = targets.iter().any(|t| is_deliverable_alias(p, t));
                let test_target = is_write_target
                    && (crate::cortical::python_conformance::is_python_test_file(p)
                        || p.to_ascii_lowercase().contains("test_"));
                std::path::Path::new(p).is_file() && !test_target
            };
            let mut refs: Vec<String> =
                raw_refs.into_iter().filter(|r| needs_existing_read(r)).collect();
            for t in &targets {
                if crate::cortical::source_ref::is_code_or_test_path(t)
                    && needs_existing_read(t)
                    && !crate::cortical::source_ref::source_read_satisfied(
                        &session.local_evidence,
                        t,
                    )
                    && !refs.iter().any(|r| crate::evidence_paths::paths_equivalent(r, t))
                {
                    refs.push(t.clone());
                }
            }
            refs
        } else {
            Vec::new()
        };
        let command_only_objective =
            objective_requires_execute_command_only(&session.contract.objective);
        let write_phase_ready = !command_only_objective
            && Self::write_phase_ready(
                &session.contract,
                &unwritten_targets,
                recon_ready_for_write || !has_recon_conditions,
            )
            && unread_source_refs.is_empty()
            && (coverage_gaps_closed || pytest_inspect_pending || pytest_failure_unresolved);

        // DETERMINISTIC PHASE TRANSITION:
        //
        // Once reconnaissance is complete, an outstanding artifact must be
        // produced through the native write boundary. Do not merely tell the
        // Strategist that write_file is available while continuing to pass
        // the old execute_command hypothesis as the authoritative strategy.
        //

        // This is intentionally upstream of EpistemicEngine::propose_action().
        // That function already force-selects the native tool for explicit
        // strategies, so the Cortex must supply the correct strategy here.
        // AUTO-VERIFY: after a report artifact is written, read it back once so the
        // verifier has a READ_OK to pair claims against, before any halt is forced.
        let obj_lower = session.contract.objective.to_ascii_lowercase();
        let verify_read_all = (obj_lower.contains("read_file")
            || obj_lower.contains("read both back")
            || obj_lower.contains("read it back")
            || obj_lower.contains("read back"))
            && (obj_lower.contains("after writing")
                || obj_lower.contains("verify")
                || obj_lower.contains("exist on disk")
                || obj_lower.contains("confirm"));
        let auto_verify_path: Option<String> =
            session.contract.required_artifact_paths.iter().map(|a| a.path.to_string()).find(|p| {
                let is_report = p.ends_with(".md") || p.ends_with(".txt");
                if !is_report && !verify_read_all {
                    return false;
                }
                if !is_report
                    && !crate::evidence_markers::has_artifact_write(&session.local_evidence, p)
                {
                    return false;
                }
                // Look only at evidence AFTER the most recent write of
                // this path, so a rewrite triggers a fresh verification
                // read (the earlier READ_OK is now stale).
                let since_write_start = last_artifact_mutation_offset(&session.local_evidence, p);
                let since_write = &session.local_evidence[since_write_start..];
                !since_write.contains(&format!("[READ_OK] {}", p))
            });

        let read_loop_vetoed_since_edit = {
            let clean = strip_read_bodies_for_markers(&session.local_evidence);
            let lines: Vec<&str> = clean.lines().collect();
            let last_edit_or_fail = lines
                .iter()
                .rposition(|l| {
                    let t = l.trim_start();
                    t.starts_with("[WRITE_CONFORMANCE_FAILED]")
                        || t.starts_with("[REPLACE_LINES_OK]")
                        || t.starts_with("[DIFF_PATCH_OK]")
                        || t.starts_with("[PATCH_FUNCTION_OK]")
                })
                .unwrap_or(0);
            let read_vetoes = lines
                .iter()
                .skip(last_edit_or_fail)
                .filter(|l| {
                    let t = l.trim_start();
                    t.starts_with("[LOOP_VETO]")
                        && (t.contains("read_file_chunk:") || t.contains("read_file:"))
                })
                .count();
            let has_gap = session
                .coverage
                .largest_interior_gap()
                .or_else(|| session.coverage.largest_gap())
                .is_some();
            read_vetoes >= 2 || (read_vetoes >= 1 && !has_gap)
        };
        let stuck_forced_reread_target: Option<String> = {
            let clean = strip_read_bodies_for_markers(&session.local_evidence);
            clean.rfind("[STUCK_FORCED_REREAD]").and_then(|pos| {
                let line = clean[pos..].lines().next().unwrap_or("");
                let target = line
                    .split("read_file:")
                    .nth(1)
                    .and_then(|r| r.split_whitespace().next())
                    .map(|s| s.trim_end_matches('.').to_string());
                target.filter(|t| {
                    let tail = &clean[pos..];
                    !tail.contains(&format!("[READ_OK] {}", t))
                })
            })
        };
        let mutation_satisfied = mutation_phase_satisfied(
            &session.contract,
            &unwritten_targets,
            &session.local_evidence,
        );
        let mutation_satisfied = mutation_satisfied && {
            let paths: Vec<_> = session.contract.conditions.iter()
                .filter(|c| {
                    let d = format!("{:?}", c);
                    d.starts_with("WritePathAcquired") || d.starts_with("PatchPathAcquired")
                })
                .cloned()
                .collect();
            crate::outcome_verifier::OutcomeVerifier::unmet_conditions(
                &session.local_evidence, 1.0, &paths,
            ).is_empty()
        };
        let pending_verify_cmd =
            unmet_verification_command(&session.contract, &session.local_evidence);
        let mut active_strategy = if let Some(ref reread_path) = stuck_forced_reread_target {
            let s = format!("read_file:{}", reread_path);
            self.log(format!(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Honoring [STUCK_FORCED_REREAD]; forcing `{}`.",
                s
            ));
            s
        } else if command_only_objective && !unwritten_targets.is_empty() {
            self.log(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Objective restricts execution to execute_command; forcing `execute_command`."
                    .to_string(),
            );
            "execute_command".to_string()
        } else if write_phase_ready && pytest_inspect_pending {
            let target_existing_multiline = unwritten_targets.first().is_some_and(|target| {
                !target.ends_with(".md")
                    && !target.ends_with(".txt")
                    && std::path::Path::new(target.as_str()).is_file()
                    && std::fs::read_to_string(target.as_str())
                        .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
                        .unwrap_or(false)
            });
            if target_existing_multiline
                && (!requires_structured_deliverable_early
                    || unwritten_targets.first().is_some_and(|t| t.ends_with(".py")))
            {
                let target = &unwritten_targets[0];
                let cleaned_ev = strip_read_bodies_for_markers(&session.local_evidence);
                let slice_attached =
                    cleaned_ev.rfind("[WRITE_CONFORMANCE_FAILED]").is_some_and(|pos| {
                        session.local_evidence[pos..]
                            .contains(&format!("[CONFORMANCE_FILE_SLICE] {}", target))
                    });
                let latest_fail_needs_unread_inspect =
                    cleaned_ev.rfind("[WRITE_CONFORMANCE_FAILED]").is_some_and(|pos| {
                        let tail = &cleaned_ev[pos..];
                        !recon_ready_for_write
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
                    if let Some(failing_fn) =
                        next_failing_python_repair_symbol(&session.local_evidence, Some(target))
                    {
                        format!("patch_function:{}:{}", target, failing_fn)
                    } else if !read_loop_vetoed_since_edit && latest_fail_needs_unread_inspect {
                        format!("surgical_edit_or_inspect:{}", target)
                    } else {
                        format!("surgical_edit:{}", target)
                    }
                } else if slice_attached && !latest_fail_needs_unread_inspect {
                    format!("surgical_edit:{}", target)
                } else {
                    format!("surgical_edit_or_inspect:{}", target)
                };
                self.log(format!(
                    "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Pytest conformance failed on existing file; locking strategy to `{}`.",
                    s
                ));
                s
            } else {
                self.log(
                    "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Pytest conformance failed; allowing inspection (`read_file`/`search_code`) before editing deliverable."
                        .to_string(),
                );
                "inspect imported source modules (via read_file/search_code) to diagnose pytest failure, then fix deliverable".to_string()
            }
        } else if write_phase_ready {
            let target = &unwritten_targets[0];
            let cleaned_ev = strip_read_bodies_for_markers(&session.local_evidence);
            let existing_on_disk = std::path::Path::new(target.as_str()).is_file();
            let existing_multiline = existing_on_disk
                && !target.ends_with(".md")
                && !target.ends_with(".txt")
                && std::fs::read_to_string(target.as_str())
                    .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
                    .unwrap_or(false);
            let prior_attempt = cleaned_ev.contains("[WRITE_CONFORMANCE_FAILED]")
                || artifact_vetoed_after_last_write(&session.local_evidence);
            self.log(format!(
                "[LOCK DEBUG] on_disk={} multiline={} prior={} structured_early={}",
                existing_on_disk,
                existing_multiline,
                prior_attempt,
                requires_structured_deliverable_early
            ));
            let strategy = if existing_multiline
                && prior_attempt
                && (!requires_structured_deliverable_early || target.ends_with(".py"))
            {
                let slice_attached =
                    cleaned_ev.rfind("[WRITE_CONFORMANCE_FAILED]").is_some_and(|pos| {
                        session.local_evidence[pos..]
                            .contains(&format!("[CONFORMANCE_FILE_SLICE] {}", target))
                    });
                if pytest_failure_unresolved && !read_loop_vetoed_since_edit && !slice_attached {
                    format!("surgical_edit_or_inspect:{}", target)
                } else if ast_test_repair_enabled()
                    && !has_multi_name_or_import_fault(&cleaned_ev)
                    && !has_shared_pytest_failure_reason(&cleaned_ev)
                    && pytest_failure_unresolved
                    && slice_attached
                    && !cleaned_ev.contains(&format!("[AST_UNADDRESSABLE_PIVOTED]:{}", target))
                {
                    if let Some(failing_fn) =
                        next_failing_python_repair_symbol(&session.local_evidence, Some(target))
                    {
                        format!("patch_function:{}:{}", target, failing_fn)
                    } else {
                        format!("surgical_edit:{}", target)
                    }
                } else {
                    format!("surgical_edit:{}", target)
                }
            } else if existing_on_disk
                && prior_attempt
                && (!requires_structured_deliverable_early || target.ends_with(".py"))
            {
                format!("edit_or_write:{}", target)
            } else {
                format!("write_file:{}", target)
            };

            self.log(format!(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Reconnaissance verified; forcing native deliverable strategy `{}`.",
                strategy
            ));

            strategy
        } else if !unread_source_refs.is_empty() && (recon_ready_for_write || !has_recon_conditions)
        {
            let ref_path = &unread_source_refs[0];
            let s = format!("read_file:{}", ref_path);
            self.log(format!(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Unread referenced source `{}`; forcing `{}` before write.",
                ref_path, s
            ));
            s
        } else if pytest_failure_unresolved
            && unread_source_refs.is_empty()
            && !requires_structured_deliverable_early
            && session
                .contract
                .required_artifact_paths
                .first()
                .is_some_and(|a| a.path.ends_with(".py") && std::path::Path::new(&a.path).is_file())
        {
            let target = &session.contract.required_artifact_paths[0].path;
            let cleaned_ev = strip_read_bodies_for_markers(&session.local_evidence);
            let slice_attached =
                cleaned_ev.rfind("[WRITE_CONFORMANCE_FAILED]").is_some_and(|pos| {
                    session.local_evidence[pos..]
                        .contains(&format!("[CONFORMANCE_FILE_SLICE] {}", target))
                });
            let prefer_batch = has_multi_name_or_import_fault(&cleaned_ev)
                || has_shared_pytest_failure_reason(&cleaned_ev);
            let s = if ast_test_repair_enabled()
                && !prefer_batch
                && slice_attached
                && !cleaned_ev.contains(&format!("[AST_UNADDRESSABLE_PIVOTED]:{}", target))
            {
                if let Some(failing_fn) =
                    next_failing_python_repair_symbol(&session.local_evidence, Some(target))
                {
                    format!("patch_function:{}:{}", target, failing_fn)
                } else {
                    format!("surgical_edit:{}", target)
                }
            } else if slice_attached {
                format!("surgical_edit:{}", target)
            } else {
                format!("surgical_edit_or_inspect:{}", target)
            };
            self.log(format!(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Unresolved pytest conformance failure on `{}`; forcing `{}`.",
                target, s
            ));
            s
        } else if auto_verify_path.is_some() && unwritten_targets.is_empty() && mutation_satisfied {
            let p = auto_verify_path.clone().unwrap_or_default();
            self.log(format!(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Artifact written; forcing verification read `read_file:{}` before halt.",
                p
            ));
            let since_write_start = last_artifact_mutation_offset(&session.local_evidence, &p);
            if !session.local_evidence[since_write_start..]
                .contains(&format!("[VERIFY_READ_PENDING] {}", p))
            {
                session.local_evidence.push_str(&format!(
                    "\n[VERIFY_READ_PENDING] {}\n[NODE PHASE] The artifact was written. Read it back now so its claims can be paired with READ_OK evidence; halt only after that.\n",
                    p
                ));
            }
            format!("read_file:{}", p)
        } else if session.contract.is_mutation_task
            && !session.contract.required_artifact_paths.is_empty()
            && unwritten_targets.is_empty()
            && mutation_satisfied
            && artifact_vetoed_after_last_write(&session.local_evidence)
            && citation_veto_pending(&session.local_evidence)
            && !grep_evidence_present(&session.local_evidence)
            && session.local_evidence.matches("[CITATION PREFLIGHT]").count() < 2
            && session.contract.required_artifact_paths.first().is_some_and(|a| {
                a.path.ends_with(".md") || a.path.ends_with(".txt")
            })
            && session.contract.conditions.iter().any(|c| match c {
                crate::completion_engine::CompletionCondition::ReadPathAcquired { path } => {
                    path.ends_with(".rs") || std::path::Path::new(path).is_dir()
                }
                _ => false,
            })
        {
            // CITATION PRE-FLIGHT: the report was vetoed for unverified
            // line citations, and no grep -n evidence exists yet. Rather
            // than letting the strategist draft another bad write with
            // different-but-still-unverified line numbers, force one
            // grep -n across all read targets. The next turn's strategist
            // sees CMD_OK grep output and its citations become verifiable.
            let targets: Vec<String> = session
                .contract
                .conditions
                .iter()
                .filter_map(|c| match c {
                    crate::completion_engine::CompletionCondition::ReadPathAcquired { path } => {
                        Some(path.clone())
                    }
                    _ => None,
                })
                .collect();
            let has_dir =
                targets.is_empty() || targets.iter().any(|t| std::path::Path::new(t).is_dir());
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
            session.local_evidence.push_str(&format!(
                "\n[CITATION PREFLIGHT] The prior write was vetoed for unverified line citations and no grep -n evidence exists. Run this exact command to obtain authoritative function line numbers before the next write:\n`{}`\n",
                cmd
            ));
            self.log(format!(
                "\x1b[1;35m>> [CORTEX CITATION PRE-FLIGHT]\x1b[0m Prior write vetoed for unverified citations; forcing `{}`.",
                cmd
            ));
            format!("execute_command:{}", cmd)
        } else if unwritten_targets.is_empty()
            && mutation_satisfied
            && !pytest_inspect_pending
            && !pytest_failure_unresolved
            && crate::evidence_ledger::critic_vetoed_non_halt_after_progress(
                &session.local_evidence,
            ) == Some(true)
        {
            self.log(concat!(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m ",
                "Critic requested command run; forcing `execute_command`."
            ).to_string());
            "execute_command".to_string()
        } else if (session.contract.is_mutation_task
            || !session.contract.required_artifact_paths.is_empty())
            && unwritten_targets.is_empty()
            && mutation_satisfied
            && !session.contract.required_artifact_paths.is_empty()
            && critic_veto_demands_halt(&session.local_evidence)
            && !crate::evidence_ledger::EvidenceLedger::from_evidence(&session.local_evidence)
                .facts(None)
                .mission_verify_failed_after_last_write
            && crate::completion_engine::SubgoalCompletionEngine::reconnaissance_complete(
                &session.contract,
                &session.local_evidence,
                1.0,
            )
        {
            self.log(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Critic demanded halt after anti-redundant-read veto; forcing `halt`."
                    .to_string(),
            );
            session.local_evidence.push_str(
                "\n[NODE PHASE] All required reads and writes are already evidenced. The required next action is `halt` with a complete summary of THIS node's findings.\n",
            );
            "halt".to_string()
        } else if (session.contract.is_mutation_task
            || !session.contract.required_artifact_paths.is_empty())
            && unwritten_targets.is_empty()
            && mutation_satisfied
            && !session.contract.required_artifact_paths.is_empty()
            && (crate::evidence_ledger::EvidenceLedger::from_evidence(&session.local_evidence)
                .facts(None)
                .mission_verify_failed_after_last_write
                || (artifact_vetoed_after_last_write(&session.local_evidence)
                    && !critic_veto_demands_halt(&session.local_evidence)))
            && {
                let target = session
                    .contract
                    .required_artifact_paths
                    .first()
                    .map(|a| a.path.as_str())
                    .unwrap_or("");
                !rejection_requests_more_evidence(&session.local_evidence)
                    && !crate::cortical::source_ref::is_code_or_test_path(target)
                    && artifact_rewrite_available(&session.local_evidence, target)
            }
        {
            // CRITIC ARTIFACT-VETO RECOVERY -- when the Adversarial Critic
            // rejected a just-written artifact, the halt phase is otherwise
            // unescapable: the phase transition keeps re-forcing `halt`
            // (because `[CRITIC_VETO]` is not `[HALT_REJECTED_REPORT]`),
            // the strategist keeps proposing halt, and the critic keeps
            // rejecting it. This branch forces a correction write instead.
            let target = session
                .contract
                .required_artifact_paths
                .first()
                .map(|a| a.path.to_string())
                .unwrap_or_default();
            self.log(format!(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Critic rejected artifact; forcing correction `write_file:{}`.",
                target
            ));
            let (reject_kind, reject_text) = strip_read_bodies_for_markers(&session.local_evidence)
                .lines()
                .rev()
                .map(str::trim_start)
                .find(|l| l.starts_with("[CRITIC_VETO]") || l.starts_with("[HALT_REJECTED"))
                .map(|l| {
                    let kind = if l.starts_with("[CRITIC_VETO]") {
                        "rejected by the Adversarial Critic"
                    } else {
                        "not accepted by deterministic completion verification"
                    };
                    (kind, l.chars().take(6000).collect::<String>())
                })
                .unwrap_or(("rejected", String::new()));
            let since_last_ok = strip_read_bodies_for_markers(&session.local_evidence);
            let last_ok =
                ["[WRITE_OK]", "[READ_OK]", "[READ_CHUNK_OK]", "[CMD_OK]", "[SEARCH_CODE_OK]"]
                    .iter()
                    .filter_map(|m| since_last_ok.rfind(m))
                    .max()
                    .unwrap_or(0);
            let tail_since_ok = &since_last_ok[last_ok..];
            if !tail_since_ok.contains("[NODE PHASE] The artifact") {
                session.local_evidence.push_str(&format!(
                    "\n[NODE PHASE] The artifact `{}` was {}. Reason: {}\nWrite a substantially revised, complete report in `{}` using the newly gathered evidence (do NOT re-emit the previous draft); re-read after rewriting and do NOT propose halt until it is accepted.\n",
                    target, reject_kind, reject_text, target
                ));
            } else if tail_since_ok.contains("[LOOP_VETO]")
                && !tail_since_ok.contains("[WRITE_REWRITE_REQUIRED]")
            {
                session.local_evidence.push_str(&format!(
                    "\n[WRITE_REWRITE_REQUIRED] Your previous `write_file` content for `{}` was identical to an earlier draft and blocked by anti-loop. Synthesize a completely new, detailed report from the [READ_CHUNK_OK]/[READ_OK]/[CMD_OK] evidence now.\n",
                    target
                ));
            }
            format!("write_file:{}", target)
        } else if (session.contract.is_mutation_task
            || !session.contract.required_artifact_paths.is_empty())
            && unwritten_targets.is_empty()
            && mutation_satisfied
            && !pytest_inspect_pending
            && !pytest_failure_unresolved
            && pending_verify_cmd.is_some()
        {
            let clean_ev = strip_read_bodies_for_markers(&session.local_evidence);
            let last_mut = last_mutation_offset(&clean_ev);
            let cmd_failed_since_mut = has_actionable_cmd_failure(&clean_ev[last_mut..]);
            if cmd_failed_since_mut {
                post_write_cmd_repair_strategy(&session.contract, &clean_ev, last_mut, &h_content)
            } else {
                let cmd = pending_verify_cmd.clone().unwrap_or_default();
                let strategy = if cmd.is_empty() {
                    "execute_command".to_string()
                } else {
                    format!("execute_command:{}", cmd)
                };
                self.log(format!(
                    "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Artifact write/conformance complete; forcing verification command `{}`.",
                    strategy
                ));
                let marker = if cmd.is_empty() {
                    "[VERIFY_CMD_PHASE]".to_string()
                } else {
                    format!("[VERIFY_CMD_PHASE] {}", cmd)
                };
                if !session.local_evidence.contains(&marker) {
                    let note = if cmd.is_empty() {
                        "execute the actual shell command from the objective (never emit command='execute_command')"
                    } else {
                        "execute this verification command"
                    };
                    session.local_evidence.push_str(&format!(
                        "\n{} (Deliverable conforms; {} via `execute_command` before halting.)\n",
                        marker, note
                    ));
                }
                strategy
            }
        } else if (session.contract.is_mutation_task
            || !session.contract.required_artifact_paths.is_empty())
            && unwritten_targets.is_empty()
            && !pytest_inspect_pending
            && !pytest_failure_unresolved
            && mutation_satisfied
            && (!halt_rejected_since_last_write(&session.local_evidence)
                || critic_vetoed_halt_reasoning_only(&session.local_evidence))
            && crate::evidence_ledger::critic_vetoed_non_halt_after_progress(
                &session.local_evidence,
            )
            .is_none()
            && write_halt_conditions_satisfied(
                &session.contract, &session.local_evidence,
            )
        {
            // MUTATION COMPLETE -- mutation-phase analog of the read-halt
            // branch below. A write-only contract (e.g. `WritePathAcquired`
            // with no reads or searches) has no recon conditions, so
            // `reconnaissance_complete` cannot fire the read-halt branch.
            // Without this branch, the loop rewrites the same artifact every
            // turn until the cognitive-turn budget exhausts.
            let strategy = "halt".to_string();
            self.log(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Mutation complete; forcing `halt` strategy for synthesis."
                    .to_string(),
            );
            session.local_evidence.push_str(
                "\n[NODE PHASE] Your node's mutation criteria are satisfied. The required next action is `halt`, and the halt text must summarize THIS node's findings only. Do NOT reference any other node's deliverable.\n"
            );
            strategy
        } else if session.coverage.coverage_pct() >= 99.9
            && (!session.contract.is_mutation_task || mutation_satisfied)
            && ((session.contract.read_only && unwritten_targets.is_empty())
                || (unwritten_targets.is_empty()
                    && (!session.contract.is_mutation_task
                        || !session.contract.required_artifact_paths.is_empty())))
            // Full coverage of ONE file does not mean the mission's reconnaissance is
            // done: outstanding path-bound reads/searches must be satisfied first, or
            // the strategist is forced to halt with nothing to report (and the report
            // gate then rejects it forever). Belief is probed at 1.0: no action can
            // advance MinBeliefScore.
            && crate::completion_engine::SubgoalCompletionEngine::reconnaissance_complete(
                &session.contract,
                &session.local_evidence,
                1.0,
            )
            // After a rejected report, suppress halt-forcing for at most 2 turns
            // to let the strategist gather new evidence. After 2+ rejections with
            // NO new evidence (nothing left to read), re-force halt anyway -- the
            // strategist has no other productive action and will loop on duplicate
            // read_file proposals forever. The corrective hints in the rejection
            // text guide the model to reformat its findings.
            && !(halt_rejected_since_last_evidence(&session.local_evidence)
                && halt_rejection_count(&session.local_evidence) < 2)
            && !(!session.contract.required_artifact_paths.is_empty()
                && (!session
                    .contract
                    .required_artifact_paths
                    .iter()
                    .all(|a| std::path::Path::new(&a.path).is_file())
                    || rejection_without_later_write(&session.local_evidence)))
            && !rejection_requests_more_evidence(&session.local_evidence)
            && session
                .coverage
                .largest_interior_gap()
                .or_else(|| session.coverage.largest_gap())
                .is_none()
        {
            let strategy = "halt".to_string();
            self.log(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Reconnaissance complete; forcing `halt` strategy for synthesis."
                    .to_string(),
            );
            session.local_evidence.push_str(
                "\n[NODE PHASE] Your node's read/inspect criteria are satisfied. The required next action is `halt`, and the halt text must summarize THIS node's findings only. Do NOT reference any other node's deliverable; do not say 'the next step is to write X'.\n"
            );
            strategy
        } else if status == ContractStatus::Satisfied
            && unwritten_targets.is_empty()
            && session.coverage.coverage_pct() >= 99.9
            && session
                .coverage
                .largest_interior_gap()
                .or_else(|| session.coverage.largest_gap())
                .is_none()
            && crate::completion_engine::SubgoalCompletionEngine::reconnaissance_complete(
                &session.contract,
                &session.local_evidence,
                1.0,
            )
            && should_reforce_halt_after_rejection(
                &session.local_evidence,
                session.contract.read_only,
            )
        {
            "halt".to_string()
        } else {
            h_content.clone()
        };

        if !session.contract.read_only && stuck_forced_reread_target.is_none() {
            let (read_prefix, raw_ref_opt) =
                if let Some(rest) = active_strategy.strip_prefix("read_file:") {
                    ("read_file:", Some(rest.trim().to_string()))
                } else if let Some(rest) = active_strategy.strip_prefix("read_file_chunk:") {
                    ("read_file_chunk:", Some(rest.trim().to_string()))
                } else {
                    ("", None)
                };
            if let Some(raw_ref) = raw_ref_opt {
                if !raw_ref.is_empty() && !std::path::Path::new(&raw_ref).exists() {
                    let all_targets: Vec<String> = session
                        .contract
                        .required_artifact_paths
                        .iter()
                        .map(|a| a.path.clone())
                        .collect();
                    let resolved =
                        crate::cortical::source_ref::resolve_reference_path(&raw_ref, &all_targets);
                    let next_strat = match resolved {
                        Some(ref r)
                            if !crate::cortical::source_ref::source_read_satisfied(
                                &session.local_evidence,
                                r,
                            ) =>
                        {
                            Some(format!("{}{}", read_prefix, r))
                        }
                        _ if !unread_source_refs.is_empty() => {
                            Some(format!("read_file:{}", unread_source_refs[0]))
                        }
                        _ if pytest_failure_unresolved => all_targets
                            .iter()
                            .find(|p| {
                                p.ends_with(".py") && std::path::Path::new(p.as_str()).is_file()
                            })
                            .map(|p| format!("surgical_edit:{}", p)),
                        _ if !unwritten_targets.is_empty() => {
                            let t = &unwritten_targets[0];
                            let existing_py = !allow_full_rewrite
                                && t.ends_with(".py")
                                && std::fs::read_to_string(t.as_str())
                                    .map(|c| {
                                        c.lines().filter(|l| !l.trim().is_empty()).count() >= 10
                                    })
                                    .unwrap_or(false)
                                && strip_read_bodies_for_markers(&session.local_evidence)
                                    .contains("[WRITE_CONFORMANCE_FAILED]");
                            if existing_py {
                                Some(format!("surgical_edit:{}", t))
                            } else {
                                let needs_patch = session.contract.conditions.iter().any(|c| matches!(c,
                                    crate::completion_engine::CompletionCondition::PatchPathAcquired { path, .. } if path == t));
                                let note = format!("\n[NODE PHASE] {} does not exist yet. If the mission gives initial content, write exactly that now; apply the change later with a targeted edit.\n", t);
                                if needs_patch && !std::path::Path::new(t.as_str()).exists() && !session.local_evidence.contains(&note) {
                                    session.local_evidence.push_str(&note);
                                }
                                Some(format!("write_file:{}", t))
                            }
                        }
                        _ => resolved.map(|r| format!("{}{}", read_prefix, r)),
                    };
                    if let Some(s) = next_strat {
                        if s != active_strategy {
                            self.log(format!(
                                "\x1b[1;35m>> [SOURCE_REF NORMALIZE]\x1b[0m Hypothesis `{}` is not a workspace path; rewriting to `{}`.",
                                active_strategy, s
                            ));
                            active_strategy = s;
                        }
                    }
                }
            }
        }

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
                        "[WRITE_OK]",
                        "[DIFF_PATCH_OK]",
                        "[REPLACE_LINES_OK]",
                        "[PATCH_FUNCTION_OK]",
                    ]
                    .iter()
                    .filter_map(|m| session.local_evidence.rfind(m))
                    .max()
                    .unwrap_or(0);
                    let slice_attached =
                        session.local_evidence.rfind("[WRITE_CONFORMANCE_FAILED]").is_some_and(
                            |_| session.local_evidence[last_mutation_pos..].contains(&slice_marker),
                        );
                    let latest_fail_needs_unread_inspect =
                        cleaned_ev.rfind("[WRITE_CONFORMANCE_FAILED]").is_some_and(|pos| {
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
                        && conformance_fails_since_recovery >= 3
                        && coder_recovery_count_early < 3
                        && !mostly_passing;
                    if stuck_forced_reread_target.is_some() {
                        // Keep the forced read_file:<path> active until [READ_OK] lands.
                    } else if conformance_stalled {
                        deadlock_coder_target = Some(target_path.clone());
                        active_strategy = format!("write_file:{}", target_path);
                        self.log(format!(
                            "\x1b[1;33m>> [CONFORMANCE ESCALATION]\x1b[0m {} consecutive pytest conformance failures without recovery on `{}`; escalating to coder_write.",
                            conformance_fails_since_recovery, target_path
                        ));
                    } else if violation_count >= 3 || vetoes_since_progress >= 3 {
                        if allow_full_rewrite {
                            if target_path.ends_with(".py") {
                                deadlock_coder_target = Some(target_path.clone());
                            }
                            active_strategy = String::new();
                        } else if read_loop_vetoed_since_edit
                            || (slice_attached && !latest_fail_needs_unread_inspect)
                        {
                            active_strategy = format!("surgical_edit:{}", target_path);
                        } else {
                            active_strategy = format!("surgical_edit_or_inspect:{}", target_path);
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
                        if active_strategy != next_strategy {
                            self.log(format!(
                                "\x1b[1;35m>> [CORTEX SURGICAL REPAIR]\x1b[0m Existing deliverable `{}` failed conformance; locking strategy to `{}`.",
                                target_path, next_strategy
                            ));
                        }
                        active_strategy = next_strategy;
                    }
                }
            }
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
            active_strategy = format!("surgical_edit:{}", tp);
            self.log(format!(
                "\x1b[1;33m>> [DEADLOCK BREAKER]\x1b[0m stalled `{}`; unlocking to `{}`.",
                f, active_strategy
            ));
        }
        {
            let clean_ev = strip_read_bodies_for_markers(&session.local_evidence);
            let lines: Vec<&str> = clean_ev.lines().collect();
            let last_ok = lines
                .iter()
                .rposition(|l| {
                    let t = l.trim_start();
                    t.starts_with("[WRITE_OK]")
                        || t.starts_with("[REPLACE_LINES_OK]")
                        || t.starts_with("[DIFF_PATCH_OK]")
                        || t.starts_with("[PATCH_FUNCTION_OK]")
                        || t.starts_with("[READ_OK]")
                        || t.starts_with("[READ_CHUNK_OK]")
                        || t.starts_with("[SEARCH_CODE_OK]")
                        || t.starts_with("[CMD_OK]")
                        || t.starts_with("[CODER_RECOVERY]")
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
                        active_strategy = format!("surgical_edit:{}", tp,);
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
        }

        let patch_function_strategy = active_strategy.starts_with("patch_function:");

        self.log(format!(
            "[CORTEX RECOVERY CHECK] strategy=`{}` patch_function={} write_phase_ready={} evidence_bytes={} coverage={:.1}% gap={:?}",
            active_strategy,
            patch_function_strategy,
            write_phase_ready,
            session.local_evidence.len(),
            session.coverage.coverage_pct(),
            session.coverage.largest_interior_gap().or_else(|| session.coverage.largest_gap())
        ));

        self.apply_ast_unaddressable_recovery(session, &mut active_strategy);

        if !pytest_inspect_pending && !pytest_failure_unresolved {
            if unread_source_refs.is_empty() {
                self.apply_post_read_mutation_pivot(
                    session,
                    &mut active_strategy,
                    mission,
                    write_phase_ready,
                );

                self.apply_patch_command_phase(
                    session,
                    &mut active_strategy,
                    mission,
                    write_phase_ready,
                );
            }

            self.apply_contract_first_recon(session, &mut active_strategy, write_phase_ready);
        }

        if !unread_source_refs.is_empty()
            && !pytest_inspect_pending
            && !read_loop_vetoed_since_edit
            && stuck_forced_reread_target.is_none()
            && active_strategy != "halt"
            && !active_strategy.starts_with("halt:")
            && !crate::cortical::source_ref::is_live_unread_read_strategy(
                &active_strategy,
                &session.local_evidence,
                session.coverage.current_path(),
                coverage_gaps_closed,
            )
            && !active_strategy.starts_with("surgical_edit")
            && !active_strategy.starts_with("patch_function:")
        {
            let src = &unread_source_refs[0];
            if std::path::Path::new(src).is_file() {
                active_strategy = format!("read_file:{}", src);
                self.log(format!(
                    "\x1b[1;35m>> [SOURCE_REF GATE]\x1b[0m Referenced source `{}` unread before mutation; forcing `{}`.",
                    src, active_strategy
                ));
            } else {
                self.log(format!(
                    "\x1b[1;35m>> [SOURCE_REF GATE]\x1b[0m Referenced source `{}` does not exist; skipping.",
                    src
                ));
            }
        }

        let active_cmd_is_mandated_recon = active_strategy
            .strip_prefix("execute_command:")
            .is_some_and(|cmd| {
                let targets_unwritten = unwritten_targets.iter().any(|u| {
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

        if !unwritten_targets.is_empty()
            && active_strategy.starts_with("execute_command:")
            && !active_cmd_is_mandated_recon
            && !session.contract.conditions.iter().any(|c| {
                matches!(
                    c,
                    crate::completion_engine::CompletionCondition::PatchMarkerAcquired
                        | crate::completion_engine::CompletionCondition::PatchPathAcquired { .. }
                )
            })
        {
            let has_any_read = session.local_evidence.contains("[READ_OK]")
                || session.local_evidence.contains("[READ_CHUNK_OK]")
                || session.local_evidence.contains("[READ_FUNCTION_OK]");
            let obj_lower = session.contract.objective.to_lowercase();
            let asks_to_read = obj_lower
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|w| matches!(w, "read" | "inspect" | "examine"));
            if asks_to_read && !has_any_read {
                active_strategy =
                    "read required source and test files before creating the deliverable"
                        .to_string();
            } else {
                let t = &unwritten_targets[0];
                let existing_py = !allow_full_rewrite
                    && t.ends_with(".py")
                    && std::fs::read_to_string(t.as_str())
                        .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
                        .unwrap_or(false)
                    && strip_read_bodies_for_markers(&session.local_evidence)
                        .contains("[WRITE_CONFORMANCE_FAILED]");
                active_strategy = if existing_py {
                    format!("surgical_edit:{}", t)
                } else {
                    format!("write_file:{}", t)
                };
            }
        }

        self.apply_halt_veto_recovery(session);

        if !pytest_inspect_pending && !pytest_failure_unresolved {
            self.apply_post_search_expansion(
                session,
                &mut active_strategy,
                current_belief,
                write_phase_ready,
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

        // COVERAGE GAP ESCAPE: when a gap exists and the strategy is locked
        // to surgical_edit, temporarily allow a read_file_chunk of the gap
        // range so the strategist can close the recon gap before continuing
        // repair. Only fires if the gap hasn't been addressed.
        if !pytest_inspect_pending && !pytest_failure_unresolved {
            if let Some((gap_s, gap_e)) = coverage_gap {
                let gap_target =
                    session.coverage.current_path().map(|p| p.to_string()).unwrap_or_default();
                let is_write_deliverable = session
                    .contract
                    .required_artifact_paths
                    .iter()
                    .any(|a| crate::evidence_paths::paths_equivalent(&a.path, &gap_target));
                if active_strategy.starts_with("surgical_edit")
                    && !gap_target.is_empty()
                    && !is_write_deliverable
                {
                    let already_got_gap = session.local_evidence.contains(&format!(
                        "[READ_CHUNK_OK] File: {} | Lines {}-",
                        gap_target, gap_s
                    ));
                    if !already_got_gap {
                        active_strategy = format!("read_file_chunk:{}", gap_target);
                        self.log(format!(
                            "\x1b[1;33m>> [COVERAGE GAP ESCAPE]\x1b[0m Gap {}-{} of {}; overriding surgical lock to read gap range first.",
                            gap_s, gap_e, gap_target
                        ));
                    }
                }
            }
        }

        // A pinned `read_file:<path>` strategy narrows the strategist's native tool set to
        // read_file only, so a COVERAGE MANDATE that demands read_file_chunk cannot be
        // followed. While a gap is outstanding, pin the chunked read instead.
        if coverage_gap.is_some()
            && active_strategy.starts_with("read_file:")
            && stuck_forced_reread_target.is_none()
        {
            active_strategy = active_strategy.replacen("read_file:", "read_file_chunk:", 1);
        }

        let enhanced_mission = build_enhanced_mission(
            mission,
            session,
            &status,
            write_phase_ready,
            &unwritten_targets,
            coverage_gap,
        );

        // Write-phase prompt template: constrain the output to a fixed
        // structure so there is no room for the model to quote source code
        // verbatim. Prior missions showed the model including multi-line
        // code excerpts in the JSON `content` field, which caused the
        // parser to terminate the field at a source-derived delimiter
        // (e.g. `","reasoning":`) — a 2700-byte stub that was structurally
        // broken every time.
        let requires_structured_deliverable =
            crate::completion_engine::requires_semantic_verification(&session.contract.objective)
                || !deliverable_contract_defects(&session.contract.objective, "").is_empty();
        let target_is_code = session
            .contract
            .required_artifact_paths
            .first()
            .map(|a| [".py", ".rs", ".ts", ".js", ".sh"].iter().any(|e| a.path.ends_with(e)))
            .unwrap_or(false);
        let enhanced_mission = if (write_phase_ready || active_strategy.starts_with("write_file:"))
            && requires_structured_deliverable
            && !target_is_code
        {
            let deliverable = session
                .contract
                .required_artifact_paths
                .first()
                .map(|a| a.path.as_str())
                .unwrap_or("the deliverable");
            let obj_lower = session.contract.objective.to_ascii_lowercase();
            let asks_for_diff = obj_lower.contains("minimal diff")
                || obj_lower.contains("diff design")
                || obj_lower.contains("exact patch");
            let diff_rule = if asks_for_diff {
                "- Keep prose concise; include a short `diff` hunk (max 12 lines, `-`/`+` lines only) in the patch section when reporting a defect, or report `NO_DEFECT` with no diff if all candidates are mitigated."
            } else {
                "- Prose and bullets only. NO code blocks and NO multi-line code excerpts."
            };
            format!(
                "{}\n\n[WRITE PHASE REQUIREMENTS]\nWrite the report to `{}` in ONE write_file call.\nRULES:\n- TARGET LENGTH: CRITICAL -- the ENTIRE report including END OF REPORT must be 2,500-5,000 bytes (hard limit 5,500). Tool arguments above ~8,000 bytes are silently truncated by the substrate mid-sentence. Each section = max 3 concise bullets. No tables. No repeated context. If a section does not fit, cut detail not sections.\n- Format as readable multi-line Markdown using \\n newlines between headings, numbered sections, and bullet points (do NOT collapse the report onto a single line).\n- Include every numbered section and exact ending line (such as END OF REPORT) required by the mission.\n- Finish every sentence and close every section; never end mid-expression.\n{}\n- Use backticks (`) for symbols, file paths, markers, and literal phrases (for example: phrases like `anti-redundant-read`); NEVER emit double quotes (\") inside the report prose, as unescaped double quotes truncate JSON tool arguments.\n- Reference functions by name in backticks only; do NOT quote function bodies.\n- Do NOT include evidence markers like [READ_OK] in the report body.\n- Cite only symbols and line numbers that appear in the evidence you have read.\n",
                enhanced_mission, deliverable, diff_rule,
            )
        } else {
            enhanced_mission
        };

        // P0-a: attach conformance feedback to THIS turn's prompt. Never
        // mutates evidence, so it cannot accumulate or self-match.
        let conf_feedback =
            crate::cortical::prompt_builder::conformance_feedback(&session.local_evidence);
        let locked_target_hint = if let Some(rest) = active_strategy.strip_prefix("patch_function:")
        {
            let mut parts = rest.splitn(2, ':');
            let lpath = parts.next().unwrap_or("").trim();
            let lfn = parts.next().unwrap_or("").trim();
            if !lpath.is_empty() && !lfn.is_empty() {
                let fail_syms = failing_python_repair_symbols(&session.local_evidence, Some(lpath));
                let mut hint = if fail_syms.len() > 1 {
                    let preview: Vec<&str> = fail_syms.iter().take(6).map(|s| s.as_str()).collect();
                    format!(
                        "\n[ACTIVE LOCKED TARGET] Strategy is pinned to `patch_function:{}:{}`. Fix `{}` (or batch up to 5 failing `patch_function` / `diff_patch` fixes on `{}` in one JSON array from: {}). Do NOT edit passing tests!",
                        lpath,
                        lfn,
                        lfn,
                        lpath,
                        preview.join(", ")
                    )
                } else {
                    format!(
                        "\n[ACTIVE LOCKED TARGET] Strategy is pinned to `patch_function:{}:{}`. Edit ONLY `{}` (or a non-`test_` `_ref_*` helper that `{}` calls — `patch_function` permits helper edits under a locked test target). Do NOT inspect or edit skipped earlier tests!",
                        lpath, lfn, lfn, lfn
                    )
                };
                if conf_feedback.contains("NameError:")
                    || conf_feedback.contains("ImportError:")
                    || conf_feedback.contains("ModuleNotFoundError:")
                {
                    hint.push_str(&format!(
                        "\n[MISSING IMPORT HINT] If pytest failed with NameError/ImportError for a missing symbol or stdlib module (e.g. `ast`), either add the import inside the locked test function or use `diff_patch` on the top-level imports of `{}`.",
                        lpath
                    ));
                }
                if !conf_feedback.contains(&format!("def {}(", lfn))
                    && !conf_feedback.contains(&format!("async def {}(", lfn))
                {
                    if let Ok(src) = std::fs::read_to_string(lpath) {
                        let lines: Vec<&str> = src.lines().collect();
                        let p_sync = format!("def {}(", lfn);
                        let p_async = format!("async def {}(", lfn);
                        if let Some(def_idx) = lines.iter().position(|l| {
                            let tr = l.trim_start();
                            tr.starts_with(&p_sync) || tr.starts_with(&p_async)
                        }) {
                            let base_indent =
                                lines[def_idx].len() - lines[def_idx].trim_start().len();
                            let mut end_idx = def_idx + 1;
                            while end_idx < lines.len() {
                                let l = lines[end_idx];
                                let tr = l.trim_start();
                                if !tr.is_empty()
                                    && !tr.starts_with('#')
                                    && (l.len() - tr.len()) <= base_indent
                                {
                                    break;
                                }
                                end_idx += 1;
                            }
                            let rendered: Vec<String> = lines[def_idx..end_idx.min(def_idx + 80)]
                                .iter()
                                .enumerate()
                                .map(|(off, l)| format!("{:4} | {}", def_idx + off + 1, l))
                                .collect();
                            hint.push_str(&format!(
                                "\n[LOCKED_FUNCTION_SOURCE] {}:{}\n{}",
                                lpath,
                                lfn,
                                rendered.join("\n")
                            ));
                        }
                    }
                }
                hint
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        let has_impl = session.contract.required_artifact_paths.iter().any(|a| {
            let p = a.path.to_ascii_lowercase();
            let code = [".py", ".rs", ".ts", ".js"].iter().any(|e| p.ends_with(e));
            let test = p.contains("test_")
                || p.contains("_test.")
                || p.contains(".test.")
                || p.contains("/tests/");
            code && !test
        });
        let edit_tgt = active_strategy
            .strip_prefix("surgical_edit:")
            .or_else(|| active_strategy.strip_prefix("edit_or_write:"))
            .map(str::trim)
            .filter(|p| !p.is_empty());
        let src_preview = if !conf_feedback.contains("[CONFORMANCE_FILE_SLICE]") {
            edit_tgt
                .and_then(|tp| std::fs::read_to_string(tp).ok().map(|c| (tp, c)))
                .map(|(tp, c)| {
                    let ls: Vec<String> = c
                        .lines()
                        .take(120)
                        .enumerate()
                        .map(|(i, l)| format!("{:4} | {}", i + 1, l))
                        .collect();
                    format!("\n[DELIVERABLE_SOURCE] {}\n{}", tp, ls.join("\n"))
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
        let enhanced_mission = if conf_feedback.is_empty() {
            enhanced_mission
        } else {
            self.log("\x1b[1;33m>> [CONFORMANCE FEEDBACK] Attached.\x1b[0m".to_string());
            let rules = if has_impl {
                "[REPAIR RULES] Deliverable implementation modules are \
mutable. Fix the implementation bug to satisfy failing tests or \
checks; do NOT weaken or alter tests to match buggy output."
            } else {
                "[REPAIR RULES] The source modules the tests exercise are \
read-only ground truth. When an assertion fails because the module's \
ACTUAL output differs from the expectation, update the test \
expectation to actual behavior. Do NOT revert an earlier fix when a \
later line fails; batch `diff_patch` or use `patch_function`."
            };
            format!(
                "{}\n{}\n{}{}{}",
                enhanced_mission, conf_feedback, rules, locked_target_hint, src_preview
            )
        };

        if let Some(dpath) = active_strategy
            .strip_prefix("write_file:")
            .map(str::trim)
            .filter(|p| p.ends_with(".py"))
        {
            let targets: Vec<String> =
                session.contract.required_artifact_paths.iter().map(|a| a.path.clone()).collect();
            let open_gap =
                session.coverage.largest_interior_gap().or_else(|| session.coverage.largest_gap());
            if let Some((unread, next_read, _)) = unread_source_ref_for_write(
                session.contract.read_only,
                &session.contract.objective,
                &targets,
                &session.local_evidence,
                session.coverage.current_path(),
                open_gap,
                dpath,
            ) {
                self.log(format!(
                    "\x1b[1;35m>> [PRE-CODER READ GATE]\x1b[0m                     Deferring coder_write on `{}`; reading `{}` first.",
                    dpath, unread
                ));
                active_strategy = next_read;
            }
        }

        let proposal_strategy = veto_pivot_strategy(&active_strategy, session);
        let proposal_strategy = if proposal_strategy.is_empty() {
            "satisfy the mission objective using the evidence gathered so far".to_string()
        } else {
            proposal_strategy
        };

        let direct_coder_py_path: Option<String> = deadlock_coder_target.clone().or_else(|| {
            active_strategy
                .strip_prefix("write_file:")
                .map(str::trim)
                .filter(|p| {
                    if !p.ends_with(".py") {
                        return false;
                    }
                    // Route through coder if the file does not exist OR is large
                    if !std::path::Path::new(p).is_file() {
                        return true;
                    }
                    std::fs::read_to_string(p).map(|c| c.lines().count() > 100).unwrap_or(false)
                })
                .map(str::to_string)
        });
        let mut direct_coder_code: Option<String> = None;
        if let Some(ref dpath) = direct_coder_py_path {
            let esc_defects: Vec<String> = if deadlock_coder_target.is_some() {
                let cln = strip_read_bodies_for_markers(&session.local_evidence);
                let fail: String = cln
                    .rfind("[WRITE_CONFORMANCE_FAILED]")
                    .map(|i| cln[i..].chars().take(16_000).collect())
                    .unwrap_or_default();
                let cur: String = std::fs::read_to_string(dpath)
                    .map(|c| c.chars().take(40_000).collect())
                    .unwrap_or_default();
                vec![format!(
                    concat!(
                        "Output ONLY valid Python source at line 1.\n",
                        "Latest failure:\n{}\nCURRENT FILE:\n{}"
                    ),
                    fail, cur
                )]
            } else {
                Vec::new()
            };
            self.log(format!(
                concat!(
                    "\x1b[1;35m>> [CODER FAST-PATH]\x1b[0m Python ",
                    "deliverable `{}`; generating via coder_write."
                ),
                dpath
            ));
            session.budget.record_call();
            direct_coder_code = self.coder_write(session, mission, dpath, &esc_defects).await;
            if direct_coder_code.is_some() && deadlock_coder_target.is_some() {
                session
                    .local_evidence
                    .push_str(&format!("\n[CODER_RECOVERY] Escalated `{}`.\n", dpath));
            }
        }

        let clean_ev_for_halt = strip_read_bodies_for_markers(&session.local_evidence);
        let conformance_passed_for_halt =
            clean_ev_for_halt.rfind("[CONFORMANCE_PASSED]").is_some_and(|p| {
                clean_ev_for_halt.rfind("[WRITE_CONFORMANCE_FAILED]").is_none_or(|f| p > f)
                    && [
                        "[WRITE_OK]",
                        "[PATCH_FUNCTION_OK]",
                        "[DIFF_PATCH_OK]",
                        "[REPLACE_LINES_OK]",
                    ]
                    .iter()
                    .filter_map(|m| clean_ev_for_halt.rfind(m))
                    .max()
                    .is_none_or(|w| p > w)
            });
        let direct_conformance_halt: Option<String> = if proposal_strategy == "halt"
            && !session.contract.read_only
            && unwritten_targets.is_empty()
            && conformance_passed_for_halt
            && !halt_rejected_since_last_write(&session.local_evidence)
        {
            let digest = auto_halt_report_gate_pass(&session.local_evidence);
            let artifacts = session
                .contract
                .required_artifact_paths
                .iter()
                .map(|a| format!("`{}`", a.path))
                .collect::<Vec<_>>()
                .join(", ");
            let summary = if artifacts.is_empty() {
                format!(
                    "All required artifacts were written, verified against independent requirements, and passed pytest conformance checks.\n\n[VERIFIED COMPLETION DIGEST]\n{}",
                    digest
                )
            } else {
                format!(
                    "Required artifact(s) {} were written, verified against independent requirements, and passed pytest conformance checks.\n\n[VERIFIED COMPLETION DIGEST]\n{}",
                    artifacts, digest
                )
            };
            self.log(format!(
                "\x1b[1;35m>> [HALT FAST-PATH]\x1b[0m Conformance passed cleanly on `{}`; synthesizing `halt` directly ({} chars).",
                active_strategy,
                summary.len()
            ));
            Some(summary)
        } else {
            None
        };

        let (mut raw_proposal, mut actions, mut extract_failed) = match (
            direct_coder_py_path,
            direct_coder_code,
            direct_conformance_halt,
        ) {
            (Some(dpath), Some(code), _) => {
                let synth = vec![AgentAction::WriteFile {
                    _thought_process: None,
                    path: dpath,
                    content: code,
                    reasoning: "Direct coder generation for new Python deliverable.".to_string(),
                    confidence: 0.9,
                }];
                ("[direct coder_write]".to_string(), synth, false)
            }
            (_, _, Some(halt_reasoning)) => {
                let synth =
                    vec![AgentAction::Halt { _thought_process: None, reasoning: halt_reasoning }];
                ("[direct conformance_halt]".to_string(), synth, false)
            }
            _ => {
                session.budget.record_call();

                let raw_proposal = match EpistemicEngine::propose_action(
                    &self.client,
                    &self.api_key,
                    &enhanced_mission,
                    &proposal_strategy,
                    world_context,
                    &evidence_history,
                )
                .await
                {
                    Ok(p) => p,
                    Err(e) => {
                        self.log(format!("\x1b[31m>> [STRATEGIST FAULT]\x1b[0m {}", e));
                        {
                            let msg = e.to_string();
                            if msg.contains("429") || msg.contains("Overloaded") {
                                tokio::time::sleep(std::time::Duration::from_secs(20)).await;
                            }
                        }
                        return Ok(CortexState::Strategize);
                    }
                };

                self.dump_debug(turn, "strategist_output", &raw_proposal);
                self.log(format!("\x1b[35m>> [STRATEGIST PROPOSAL]:\x1b[0m {}", raw_proposal));

                // 3. Immediately Extract Typed Actions from Proposal
                // Strip chat-template control tokens (e.g. `<|end|>`,
                // `<|start|>`, `<|channel|>`, `<|constrain|>`) and repair
                // common JSON escape issues BEFORE handing the proposal to the
                // parser. These tokens leak into the strategist's raw output
                // periodically and cause extract_actions to fail JSON parsing;
                // the whole turn is lost and belief decays. The
                // proposal_sanitize module already handles this shape for
                // parsed JSON values; we strip at the string level here so the
                // JSON parser can even see the structure.
                let raw_proposal = {
                    let stripped: String =
                        crate::proposal_sanitize::strip_control_tokens(&raw_proposal);
                    let sanitized = crate::json_parser::sanitize_json_escapes(&stripped);
                    // The model sometimes echoes the pinned label instead of JSON.
                    // A bare `search_code:<path>:<term>` label is unambiguous, so
                    // expand it deterministically rather than retrying with stale context.
                    let expanded: Option<String> = {
                        let label = sanitized.trim().trim_matches('`');
                        label.strip_prefix("search_code:").and_then(|rest| {
                            let (path, term) = rest.rsplit_once(':')?;
                            let (path, term) = (path.trim(), term.trim());
                            if path.is_empty()
                                || term.is_empty()
                                || label.contains('{')
                                || label.contains('\n')
                            {
                                return None;
                            }
                            Some(
                                serde_json::json!([{
                                    "type": "search_code",
                                    "path": path,
                                    "query": term,
                                    "reasoning": "Deterministic expansion of the pinned search_code strategy."
                                }])
                                .to_string(),
                            )
                        })
                    };
                    expanded.unwrap_or(sanitized)
                };
                let (actions, extract_failed) = match crate::json_parser::extract_actions(
                    &raw_proposal,
                ) {
                    Ok(parsed) => (parsed, false),
                    Err(parse_err) => {
                        self.log(format!(
                                "\x1b[31m>> [CORTEX PARSE] extract_actions rejected proposal: {}\x1b[0m",
                                parse_err
                            ));
                        (Vec::new(), true)
                    }
                };
                (raw_proposal, actions, extract_failed)
            }
        };
        for action in &mut actions {
            if let AgentAction::ExecuteCommand { command, .. } = action {
                if let Some(r) =
                    command.trim_start().strip_prefix("execute_command:")
                {
                    *command = r.trim_start().to_string();
                }
            }
            if let AgentAction::WriteFile { path, content, .. } = action {
                *content = crate::proposal_sanitize::expand_python_semicolons(
                    content.as_str(),
                    path.as_str(),
                );
            }
        }

        if actions.is_empty() {
            if let Some(intercepted) =
                crate::action_intercept::intercept_fallback_action(&raw_proposal)
            {
                let reject = matches!(
                    &intercepted,
                    AgentAction::SearchCode { _thought_process: None, query, .. } if query.trim().is_empty()
                );
                if !reject {
                    actions.push(intercepted);
                }
            }
        }

        if actions.is_empty() && !proposal_was_malformed(&raw_proposal) {
            self.log(
                "\x1b[1;33m>> [FORMAT RETRY] Proposal had no valid JSON action; retrying once with strict JSON-only directive.\x1b[0m"
                    .to_string(),
            );
            let head: String = raw_proposal
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(120)
                .collect();
            let write_hint = if let Some(wp) = active_strategy.strip_prefix("write_file:") {
                format!(
                    r#" For `write_file`, EVERY required key MUST be present: [{{"type":"write_file","path":"{}","content":"<full file text>","reasoning":"<one sentence>"}}]. Never omit `content`."#,
                    wp.trim()
                )
            } else {
                String::new()
            };
            let retry_mission = format!(
                "{}\n\n[CRITICAL FORMAT CORRECTION]\nYour previous response could not be parsed as JSON (started with `{}`). Do NOT output prose, explanations, numbered lists, or \"Let me read...\". Reply ONLY with a raw JSON array starting with `[` invoking one allowed tool (`write_file`, `patch_function`, `diff_patch`, `replace_lines`, `search_code`, `read_file_chunk`, `read_file`, or `execute_command`).{}",
                enhanced_mission, head, write_hint
            );
            session.budget.record_call();
            if let Ok(retry_raw) = EpistemicEngine::propose_action(
                &self.client,
                &self.api_key,
                &retry_mission,
                &proposal_strategy,
                world_context,
                &evidence_history,
            )
            .await
            {
                let cleaned_retry = {
                    let stripped = crate::proposal_sanitize::strip_control_tokens(&retry_raw);
                    crate::json_parser::sanitize_json_escapes(&stripped)
                };
                self.log(format!("\x1b[35m>> [FORMAT RETRY PROPOSAL]:\x1b[0m {}", cleaned_retry));
                raw_proposal = cleaned_retry;
                let (retry_actions, retry_err) = match crate::json_parser::extract_actions(
                    &raw_proposal,
                ) {
                    Ok(parsed) => (parsed, false),
                    Err(e) => {
                        self.log(format!(
                            "\x1b[31m>> [FORMAT RETRY PARSE] extract_actions rejected retry: {}\x1b[0m",
                            e
                        ));
                        (Vec::new(), true)
                    }
                };
                actions = retry_actions;
                extract_failed = retry_err;
                for action in &mut actions {
                    if let AgentAction::WriteFile { path, content, .. } = action {
                        *content = crate::proposal_sanitize::expand_python_semicolons(
                            content.as_str(),
                            path.as_str(),
                        );
                    }
                }
                if actions.is_empty() {
                    if let Some(intercepted) =
                        crate::action_intercept::intercept_fallback_action(&raw_proposal)
                    {
                        let reject = matches!(
                            &intercepted,
                            AgentAction::SearchCode { _thought_process: None, query, .. } if query.trim().is_empty()
                        );
                        if !reject {
                            actions.push(intercepted);
                        }
                    }
                }
            }
        }

        if actions.is_empty() {
            // Synthesize a halt ONLY from prose-only output. A JSON proposal
            // that failed schema validation must fall through to the
            // parse-fault recovery path instead of manufacturing a halt.
            if status == ContractStatus::Satisfied
                && crate::cortical::util::should_synthesize_halt(&raw_proposal)
            {
                actions.push(AgentAction::Halt {
                    _thought_process: None,
                    reasoning: "Model declared task complete".to_string(),
                });
            }
        }

        // RECOVER THE MODEL'S REAL INTENT: after a leaked chat-template token the model
        // often continues in its native tool-call dialect
        // (`assistant to=execute_command ... <rfl:parameter name="command">CMD`). That tail
        // is its latest decision, while the JSON before it is frequently a placeholder
        // (an already-read file, a directory read, a thin halt); dropping it makes the
        // node repeat the placeholder forever. Honour it only for read-only missions,
        // only for commands the read-only gate accepts, and only if that exact command
        // has not been attempted yet.
        if should_recover_leaked_execute_command(
            session.contract.read_only,
            &active_strategy,
            &actions,
        ) {
            if let Some(cmd) = leaked_execute_command(&raw_proposal) {
                if crate::cortical::read_only_gate::is_read_only_safe_command(&cmd) {
                    let leaked = AgentAction::ExecuteCommand {
                        _thought_process: None,
                        command: cmd,
                        reasoning: "Recovered from the strategist's leaked tool-call tail."
                            .to_string(),
                        confidence: 0.9,
                    };
                    let key = crate::cortical::critic_filter::attempt_key(&*session, &leaked);
                    if session.global_action_attempt_count(&key) == 0 {
                        self.log(
                            "\x1b[1;36m>> [CORTEX] Recovered a leaked execute_command tool call from the proposal.\x1b[0m"
                                .to_string(),
                        );
                        actions = vec![leaked];
                    }
                }
            }
        }

        // Strip leaked chat-template control tokens (`<|end|><|start|>...`) from halt text.
        // Also: detect truncated halt reasoning and replace with evidence digest.
        for a in actions.iter_mut() {
            if let AgentAction::Halt { reasoning, .. } = a {
                if let Some(i) = reasoning.find("<|") {
                    reasoning.truncate(i);
                }
                // TRUNCATION AUTO-FIX: halt reasoning cut mid-word/mid-backtick
                // by the ~8KB substrate ceiling always fails the pre-gate.
                let trimmed = reasoning.trim_end();
                let clean_ending = trimmed.ends_with('.')
                    || trimmed.ends_with('!')
                    || trimmed.ends_with('?')
                    || trimmed.ends_with('"')
                    || trimmed.ends_with(')')
                    || trimmed.ends_with('`')
                    || trimmed.ends_with(']')
                    || trimmed.ends_with("END OF REPORT");
                let looks_truncated = trimmed.len() > 300 && !clean_ending;
                let clean_ev = strip_read_bodies_for_markers(&session.local_evidence);
                let conformance_passed_clean =
                    clean_ev.rfind("[CONFORMANCE_PASSED]").is_some_and(|p| {
                        clean_ev.rfind("[WRITE_CONFORMANCE_FAILED]").is_none_or(|f| p > f)
                            && [
                                "[WRITE_OK]",
                                "[PATCH_FUNCTION_OK]",
                                "[DIFF_PATCH_OK]",
                                "[REPLACE_LINES_OK]",
                            ]
                            .iter()
                            .filter_map(|m| clean_ev.rfind(m))
                            .max()
                            .is_none_or(|w| p > w)
                    });
                let claims_stale_failure = conformance_passed_clean
                    && (trimmed.contains("is failing")
                        || trimmed.contains("incorrect assertion")
                        || trimmed.contains("pytest check failed")
                        || trimmed.contains("[WRITE_CONFORMANCE_FAILED]"));
                if conformance_passed_clean && (looks_truncated || claims_stale_failure) {
                    let digest = auto_halt_report_gate_pass(&session.local_evidence);
                    let combined = format!(
                        "All required artifacts were written, verified against independent requirements, and passed pytest conformance checks.\n\n[VERIFIED COMPLETION DIGEST]\n{}",
                        digest
                    );
                    self.log(format!(
                        "\x1b[1;33m>> [HALT TRUNCATION AUTO-FIX]\x1b[0m Conformance already passed cleanly; replacing truncated/stale halt with verified completion digest ({} chars).",
                        combined.len()
                    ));
                    *reasoning = combined;
                } else if looks_truncated {
                    let tail: String = trimmed
                        [trimmed.floor_char_boundary(trimmed.len().saturating_sub(30))..]
                        .to_string();
                    let digest = auto_halt_report_gate_pass(&session.local_evidence);
                    let prefix = &trimmed[..trimmed.floor_char_boundary(trimmed.len().min(200))];
                    let combined = format!("{}\n\n[TRUNCATION DIGEST]\n{}", prefix, digest);
                    self.log(format!(
                        "\x1b[1;33m>> [HALT TRUNCATION AUTO-FIX]\x1b[0m Halt ends with '{}...'; preserving diagnosis prefix + digest ({} chars).",
                        tail,
                        combined.len()
                    ));
                    *reasoning = combined;
                }
            }
        }

        // DIGEST REPLACEMENT: after 2+ pre-gate rejections, replace STILL-DEFECTIVE
        // halt reasoning with deterministic digest — never clobber a clean report
        // that already passes halt_defects, and never replace with a digest that
        // introduces more defects than the Strategist's draft.
        {
            let clean = strip_read_bodies_for_markers(&session.local_evidence);
            let rejections = clean
                .lines()
                .filter(|l| {
                    let t = l.trim_start();
                    t.starts_with("[HALT_REJECTED_REPORT]")
                        || t.starts_with("[HALT_REJECTED_SYMBOLS]")
                        || t.starts_with("[HALT_REJECTED]")
                })
                .count();
            let has_required_artifacts = !session.contract.required_artifact_paths.is_empty();
            let eligible = rejections >= 2
                && !has_required_artifacts
                && (session.contract.read_only
                    || (status == ContractStatus::Satisfied && unwritten_targets.is_empty()));
            if eligible {
                for a in actions.iter_mut() {
                    if let AgentAction::Halt { reasoning, .. } = a {
                        let cur_defects = crate::cortical::halt_claims::halt_defects(
                            reasoning,
                            &session.local_evidence,
                        );
                        if cur_defects.is_empty() {
                            continue;
                        }
                        let digest = auto_halt_report_gate_pass(&session.local_evidence);
                        let digest_defects = crate::cortical::halt_claims::halt_defects(
                            &digest,
                            &session.local_evidence,
                        );
                        if digest_defects.is_empty() || digest_defects.len() < cur_defects.len() {
                            self.log(format!(
                                "\x1b[1;33m>> [DIGEST REPLACEMENT]\x1b[0m {} pre-gate rejections (read_only={} satisfied={} unwritten={}); replacing defective halt ({} defect(s)) with digest ({} chars, {} defect(s)).",
                                rejections,
                                session.contract.read_only,
                                status == ContractStatus::Satisfied,
                                unwritten_targets.is_empty(),
                                cur_defects.len(),
                                digest.len(),
                                digest_defects.len()
                            ));
                            *reasoning = digest;
                        }
                    }
                }
            }
        }

        // True when every proposed action is a repeat of one that already ran in
        // the current workspace state (nothing new is being attempted).
        let all_actions_repeat = actions.iter().all(|a| {
            let key = crate::cortical::critic_filter::attempt_key(&*session, a);
            session.global_action_attempt_count(&key) >= 1
        });

        // Never auto-halt if the objective still requires a read_file that has
        // not yet produced any physical evidence (success or clear error).
        // This prevents the strategist’s proposed read from being overwritten
        // after a single command succeeds on multi-action read-only missions.
        // Never auto-halt while any mission-required file has not yet been
        // read. The old check went false after the FIRST [READ_OK], letting
        // auto-halt overwrite the strategist's correct read_file/write_file
        // proposals with 1 of 8 files read. Extract required paths and
        // require evidence for each before allowing auto-halt.
        let still_needs_read = {
            let obj = session.contract.objective.to_lowercase();
            if !obj.contains("read_file") {
                false
            } else {
                let required: Vec<&str> = session
                    .contract
                    .objective
                    .lines()
                    .filter_map(|line| {
                        let t = line
                            .trim()
                            .trim_start_matches(['-', '*', '`'])
                            .trim_end_matches('`')
                            .trim();
                        if t.contains('/')
                            && t.contains('.')
                            && !t.contains(' ')
                            && !t.contains('(')
                            && (t.ends_with(".rs")
                                || t.ends_with(".toml")
                                || t.ends_with(".md")
                                || t.ends_with(".json")
                                || t.ends_with(".yaml")
                                || t.ends_with(".yml"))
                        {
                            Some(t)
                        } else {
                            None
                        }
                    })
                    .collect();
                if required.is_empty() {
                    !session.local_evidence.contains("[READ_")
                } else {
                    required.iter().any(|path| {
                        !session.local_evidence.contains(&format!("[READ_OK] {}", path))
                            && !session.local_evidence.contains(&format!("File: {}", path))
                    })
                }
            }
        };

        // Auto-halt is suppressed when the proposal failed to parse: parse-fault recovery must run so the model's intent (e.g. a leaked execute_command) is recovered on the next turn.
        if !extract_failed
            && !proposal_was_malformed(&raw_proposal)
            && status == ContractStatus::Satisfied
            && unwritten_targets.is_empty()
            && !actions.iter().any(|a| matches!(a, AgentAction::Halt { .. }))
            && !session.local_evidence.contains("[HALT] Deterministic contract is satisfied.")
            // Auto-halt only when either no rejection has occurred, or
            // fresh [CMD_OK] evidence has accumulated since the last
            // rejection. Mission-level rejection sets [HALT_REJECTED]
            // (not _REPORT), so the previous _REPORT-only check never
            // matched, and the same halt was re-injected every turn --
            // replacing the strategist's proposed commands with a
            // duplicate that anti-loop then vetoed. Each cycle now runs
            // one more command before re-attempting the halt, so
            // successive reports carry progressively more evidence.
            && match stripped_rfind_pair(&session.local_evidence, "[HALT_REJECTED", "[CMD_OK]") {
                (Some(r), Some(o)) => o > r,
                (Some(_), None) => false,
                _ => true,
            }
            // A semantic mission (analysis/audit/report) needs a real report in
            // the halt; the bare auto-halt can never satisfy it and would
            // override a valid recon action. Read-only keeps existing behavior.
            // ...unless the strategist can only repeat an already-satisfied action
            // (a pinned execute_command: strategy cannot emit `halt` itself), in
            // which case the injected halt is the only route to completion.
            && (session.contract.read_only
                || !crate::completion_engine::requires_semantic_verification(
                    &session.contract.objective,
                )
                || all_actions_repeat)
            && !(crate::completion_engine::requires_semantic_verification(
                &session.contract.objective,
            ) && !all_actions_repeat
                && crate::evidence_ledger::EvidenceLedger::from_evidence(
                    &session.local_evidence,
                )
                .facts(None)
                .last_mission_verify_reject
                .is_some())
            // Never auto-halt while the read ledger still has an unread range:
            // a truncated first read satisfies ReadPathAcquired long before the
            // file has actually been read.
            && session
                .coverage
                .largest_interior_gap()
                .or_else(|| session.coverage.largest_gap())
                .is_none()
            && !still_needs_read
            && auto_verify_path.is_none()
        {
            self.log("\x1b[1;36m>> [CORTEX] Contract satisfied; automatically injecting Halt action.\x1b[0m".to_string());
            actions = vec![AgentAction::Halt {
                _thought_process: None,
                reasoning: auto_halt_report_gate_pass(&session.local_evidence),
            }];
        }

        // ── DIGEST REJECTION ESCALATION ──────────────────────────────────
        // When the halt digest is rejected 2+ consecutive times without new
        // evidence, the halt path is exhausted. Escalate:
        //   - read-only contract  -> Complete node with digest as evidence
        //   - mutation contract   -> write digest to a sidecar file, giving
        //                            the verifier a fresh READ_OK to pair
        {
            let streak = halt_rejection_count(&session.local_evidence);
            let only_halt = actions.len() == 1 && matches!(actions[0], AgentAction::Halt { .. });
            let coverage_clean = session
                .coverage
                .largest_interior_gap()
                .or_else(|| session.coverage.largest_gap())
                .is_none();
            if streak >= 3
                && status == ContractStatus::Satisfied
                && unwritten_targets.is_empty()
                && only_halt
                && coverage_clean
            {
                let has_unresolved_epistemic_rejection =
                    crate::evidence_ledger::EvidenceLedger::from_evidence(&session.local_evidence)
                        .facts(None)
                        .mission_verify_failed_after_last_write;
                if has_unresolved_epistemic_rejection {
                    self.log(format!(
                        "\x1b[1;31m>> [EPISTEMIC ESCALATION]\x1b[0m {} consecutive halt rejections with unresolved mission-level verifier failure; failing node instead of completing with digest.",
                        streak
                    ));
                    session.local_evidence.push_str(&format!(
                        "\n[EPISTEMIC_ESCALATION_FAILED] {} consecutive halt rejections with unresolved verifier failure.\n",
                        streak
                    ));
                    return Ok(CortexState::Fail { belief: current_belief.min(0.49) });
                }
                let digest = auto_halt_report_gate_pass(&session.local_evidence);
                if session.contract.read_only && session.contract.required_artifact_paths.is_empty()
                {
                    self.log(format!(
                        "\x1b[1;35m>> [DIGEST ESCALATION]\x1b[0m {} consecutive halt rejections on pure read-only contract; completing node with digest.",
                        streak
                    ));
                    return Ok(CortexState::Complete {
                        belief: current_belief.max(0.90),
                        evidence: session.collect_evidence(h_id),
                    });
                }
                // Mutation contract: write digest to a sidecar evidence file
                // (NOT the deliverable — never overwrite the real report).
                let esc_path = format!(
                    "{}.digest.md",
                    session
                        .contract
                        .required_artifact_paths
                        .first()
                        .map(|a| a.path.clone())
                        .unwrap_or_else(|| "findings".to_string())
                );
                self.log(format!(
                    "\x1b[1;35m>> [DIGEST ESCALATION]\x1b[0m {} consecutive halt rejections; escalating to `write_file:{}`.",
                    streak, esc_path
                ));
                session.local_evidence.push_str(&format!(
                    "\n[DIGEST_ESCALATION] The halt digest was rejected {} consecutive times. Writing the findings to `{}`. After the write, read it back and halt with a one-paragraph confirmation.\n",
                    streak, esc_path
                ));
                active_strategy = format!("write_file:{}", esc_path);
                actions = vec![AgentAction::WriteFile {
                    _thought_process: None,
                    path: esc_path,
                    content: digest,
                    reasoning: "Escalation sidecar write after consecutive halt digest rejections."
                        .to_string(),
                    confidence: 0.9,
                }];
            }
        }

        // CODER RECOVERY: under a surgical lock on a .py deliverable the strategist can
        // loop on prose-only (unparseable) proposals until PARSE_LOOP kills the node.
        // Regenerate the whole file via the coder path with the latest failure and the
        // current file as feedback. Bounded to 3 per node.
        let coder_recovery_count =
            crate::evidence_ledger::EvidenceLedger::from_evidence(&session.local_evidence)
                .facts(None)
                .coder_recovery_count;
        let mut used_coder_recovery = false;
        let deadlock_trigger = deadlock_coder_target.is_some();
        if ((actions.is_empty() && consecutive_parse_faults(&session.local_evidence) >= 2)
            || deadlock_trigger)
            && stuck_forced_reread_target.is_none()
            && coder_recovery_count < 3
            && (allow_full_rewrite || deadlock_trigger)
        {
            if let Some(target) = deadlock_coder_target.clone().or_else(|| {
                active_strategy
                    .strip_prefix("surgical_edit_or_inspect:")
                    .or_else(|| active_strategy.strip_prefix("surgical_edit:"))
                    .map(str::trim)
                    .filter(|p| p.ends_with(".py"))
                    .map(str::to_string)
            }) {
                let cleaned = strip_read_bodies_for_markers(&session.local_evidence);
                let failure: String = cleaned
                    .rfind("[WRITE_CONFORMANCE_FAILED]")
                    .map(|i| cleaned[i..].chars().take(16_000).collect())
                    .unwrap_or_default();
                let current: String = std::fs::read_to_string(&target)
                    .map(|c| c.chars().take(40_000).collect())
                    .unwrap_or_default();
                let defects = vec![format!(
                    "Output ONLY valid Python source starting at line 1 (no prose, no numbered list, no Unicode superscripts).\nLatest conformance failure:\n{}\nCURRENT FILE (keep what passes, fix what fails):\n{}",
                    failure, current
                )];
                if let Some(code) = self.coder_write(session, mission, &target, &defects).await {
                    let trigger_why = if deadlock_trigger {
                        "Deadlock breaker triggered;"
                    } else {
                        "Unparseable strategist proposals;"
                    };
                    self.log(format!(
                        "\x1b[1;36m>> [CODER RECOVERY]\x1b[0m {} regenerated `{}` ({} bytes).",
                        trigger_why,
                        target,
                        code.len()
                    ));
                    session.local_evidence.push_str(&format!(
                        "\n[CODER_RECOVERY] Regenerated `{}` ({}).\n",
                        target, trigger_why
                    ));
                    used_coder_recovery = true;
                    active_strategy = format!("write_file:{}", target);
                    actions = vec![AgentAction::WriteFile {
                        _thought_process: None,
                        path: target,
                        content: code,
                        reasoning: "Coder-path regeneration after surgical repair deadlock or unparseable proposals."
                            .to_string(),
                        confidence: 0.9,
                    }];
                }
            }
        }

        // DETERMINISTIC COVERAGE FALLBACK: after two consecutive parse faults, when
        // the ledger already dictates the next action, issue it directly instead of
        // burning more LLM calls and decaying a healthy hypothesis.
        if actions.is_empty() && consecutive_parse_faults(&session.local_evidence) >= 2 {
            if let (Some((gap_s, gap_e)), Some(gap_path)) =
                (coverage_gap, session.coverage.current_path().map(|p| p.to_string()))
            {
                let clean_fb = strip_read_bodies_for_markers(&session.local_evidence);
                let gap_already_tried = clean_fb
                    .contains(&format!("[READ_CHUNK_OK] File: {} | Lines {}-", gap_path, gap_s))
                    || clean_fb.contains(&format!("read_file_chunk:{}:{}@", gap_path, gap_s));
                if !gap_already_tried {
                    let gap_len = (gap_e as i64 - gap_s as i64 + 1).clamp(1, 400);
                    if let Ok(fallback) = serde_json::from_value::<AgentAction>(serde_json::json!({
                        "type": "read_file_chunk",
                        "path": gap_path,
                        "start_line": gap_s,
                        "max_lines": gap_len,
                        "reasoning": "Deterministic coverage fallback after repeated strategist parse faults."
                    })) {
                        active_strategy = format!("read_file_chunk:{}", gap_path);
                        self.log(format!(
                            "\x1b[1;36m>> [CORTEX] Strategist failed to emit a parsable action twice; issuing the ledger-mandated read_file_chunk {}-{} of `{}` directly.\x1b[0m",
                            gap_s, gap_e, gap_path
                        ));
                        actions.push(fallback);
                    }
                }
            }
        }

        if actions.is_empty() {
            self.log(
                "\x1b[31m>> [CORTEX FAULT] Could not extract valid action from proposal.\x1b[0m"
                    .to_string(),
            );

            // REGRESSION FIX (parse-fault recovery, 2026-09-13):
            // Without this, a malformed proposal has no recovery path. The
            // strategist sees no feedback in local_evidence (the marker never
            // reaches it), the action attempt counter is never incremented
            // (the action was never constructed, so no action_key exists),
            // and the belief on the active hypothesis is never decayed. The
            // result is that the same malformed proposal is re-issued turn
            // after turn until TurnsExhausted -- see the 2026-09-13 audit
            // mission for the observed 51-turn spin on an end_line/max_lines
            // schema mismatch in a read_file_chunk payload.
            //
            // Mirror the anti-loop recovery path: push a diagnosable marker
            // into session evidence so the strategist can see its own failure
            // on the next turn, and decay the current hypothesis belief so
            // select_best_hypothesis (which requires belief_score >= 0.15) is
            // eventually forced to promote a different competing strategy.
            // Identify the action `type` the model attempted, if any, so the
            // corrective message can name the REAL field names for that exact
            // action instead of a generic "try again" -- reused verbatim from
            // crate::tools::schema::all_tool_declarations(), the same schema
            // supplied to the model's tool-calling interface, so this can
            // never drift out of sync with the AgentAction enum.
            //
            // Confirmed root cause of a full node loss (60 turns, both
            // competing hypotheses decayed to 0.00): a model invented
            // nonexistent fields (`offset`/`limit`) for `read_file_chunk`
            // instead of the real schema (`start_line`/`max_lines`), and the
            // prior parse-fault message never told it what the correct field
            // names were -- it repeated the identical wrong shape every turn
            // until the node died with zero successful reads.
            let declared_paths: Vec<String> =
                session.contract.required_artifact_paths.iter().map(|a| a.path.clone()).collect();
            let diag = super::parse_recovery::diagnose(&raw_proposal, &declared_paths);
            let attempted_type = diag.attempted_type;
            let item_hint = diag.item_hint;
            let parse_fault_obs = diag.observation;
            let snippet = diag.snippet;
            let repeats = session.local_evidence.matches(snippet.as_str()).count();
            if repeats >= 2 {
                tracing::error!(
                    "[PARSE_LOOP] identical proposal rejected {} times; failing node",
                    repeats + 1
                );
                return Ok(CortexState::Fail { belief: current_belief });
            }
            {
                let mut pruned = String::with_capacity(session.local_evidence.len());
                let mut in_pf = false;
                for line in session.local_evidence.lines() {
                    if line.starts_with("[PARSE_FAULT]") {
                        in_pf = true;
                        let hash_tag = line
                            .find("[PARSE_FAULT_HASH:")
                            .and_then(|i| line[i..].find(']').map(|j| &line[i..i + j + 1]))
                            .unwrap_or("[PARSE_FAULT_HASH:none]");
                        pruned.push_str(&format!("[PRIOR_PARSE_FAULT] {}\n", hash_tag));
                        continue;
                    }
                    if line.starts_with("[PARSE_FAULT_ACTION]")
                        || line.starts_with("[PARSE_FAULT_ITEM]")
                        || line.starts_with("[PARSE_FAULT_SCHEMA]")
                    {
                        in_pf = false;
                        continue;
                    }
                    if in_pf {
                        if line.starts_with('[') {
                            in_pf = false;
                        } else {
                            continue;
                        }
                    }
                    pruned.push_str(line);
                    pruned.push('\n');
                }
                session.local_evidence = pruned;
            }
            session.local_evidence.push_str(&parse_fault_obs);
            session.local_evidence.push_str(&item_hint);
            session.local_evidence.push('\n');

            let mut belief_after = current_belief;
            if consecutive_parse_faults(&session.local_evidence) >= 5 {
                return Ok(CortexState::Fail { belief: current_belief });
            }
            if let Some(h_id) = session.best_hypothesis_id {
                let live_count = session.graph.live_hypothesis_count();
                if live_count > 1 {
                    if let Some(new_belief) = session.graph.decay(h_id, 0.05) {
                        belief_after = new_belief;
                        self.log(format!(
                            "\x1b[1;31m>> [PARSE_FAULT] Hypothesis belief decayed to {:.2} to force pivot\x1b[0m",
                            new_belief
                        ));
                    }
                } else {
                    let clamped = (current_belief - 0.05).max(crate::cognition_graph::SELECT_FLOOR);
                    session.graph.demote_hypothesis(h_id, clamped);
                    belief_after = clamped;
                    self.log(format!(
                        "\x1b[1;33m>> [PARSE_FAULT] Sole hypothesis clamped at {:.2} (floor guard)\x1b[0m",
                        clamped
                    ));
                }
            }
            crate::journal::append_global(crate::journal::TurnRecord {
                node_id: session
                    .best_hypothesis_id
                    .map(|id| format!("{:?}", id))
                    .unwrap_or_else(|| "none".to_string()),
                turn: 0,
                strategy: active_strategy.clone(),
                action_type: format!(
                    "parse_fault:{}",
                    attempted_type.as_deref().unwrap_or("unknown")
                ),
                evidence_hash: crate::journal::hash_bytes(parse_fault_obs.as_bytes()),
                evidence_len: parse_fault_obs.len(),
                belief_before: current_belief,
                belief_after,
                eval_modifier: -0.05,
                unmet_before: Vec::new(),
                unmet_after: Vec::new(),
                provider: None,
                latency_ms: None,
                prev_hash: String::new(),
                record_hash: String::new(),
            });

            return Ok(CortexState::Strategize);
        }

        // CODER PATH: recover embedded surgical/inspect JSON accidentally placed in write_file.content,
        // and when a .py write is genuinely defective, preserve any existing passing code on disk.
        if let Some(AgentAction::WriteFile { content, .. }) = actions.first() {
            let trimmed = content.trim();
            if trimmed.starts_with("[{\"type\"") || trimmed.starts_with("{\"type\"") {
                let unwrapped = crate::json_parser::extract_actions(trimmed).ok();
                if let Some(parsed) = unwrapped {
                    if !parsed.is_empty()
                        && parsed.iter().all(|a| !matches!(a, AgentAction::WriteFile { .. }))
                    {
                        self.log(format!(
                            "\x1b[1;33m>> [CODER PATH]\x1b[0m Unwrapped {} embedded surgical/inspect action(s) from write_file payload.",
                            parsed.len()
                        ));
                        actions = parsed;
                    }
                }
            }
        }
        if !allow_full_rewrite && !used_coder_recovery {
            if let Some(AgentAction::WriteFile { path, .. }) = actions.first() {
                let cleaned = strip_read_bodies_for_markers(&session.local_evidence);
                let big_existing = path.ends_with(".py")
                    && std::fs::read_to_string(path)
                        .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count() >= 10)
                        .unwrap_or(false);
                if big_existing && cleaned.contains("[WRITE_CONFORMANCE_FAILED]") {
                    if cleaned.matches("[WRITE_REJECTED_EXISTING]").count() >= 4 {
                        return Ok(CortexState::Fail { belief: current_belief });
                    }
                    session.local_evidence.push_str(&format!(
                        "[WRITE_REJECTED_EXISTING] `{}` exists and failed conformance; full rewrites are disabled. Emit `diff_patch` or `replace_lines` for the failing lines only.\n",
                        path
                    ));
                    return Ok(CortexState::Strategize);
                }
            }
        }
        let coder_target: Option<(String, String)> = match actions.first() {
            Some(AgentAction::WriteFile { path, content, .. }) if path.ends_with(".py") => {
                Some((path.clone(), content.clone()))
            }
            _ => None,
        };
        if let Some((cpath, ccontent)) = coder_target {
            let ms = mission.split("\nLINEAGE CONTEXT:").next().unwrap_or(mission);
            let mut defects = crate::cortical::python_conformance::python_conformance_defects(
                ms, &cpath, &ccontent,
            );
            defects.extend(crate::cortical::python_conformance::python_deliverable_stub_defects(
                &cpath, &ccontent,
            ));
            defects.extend(crate::cortical::python_conformance::python_test_reference_defects(
                ms, &cpath, &ccontent,
            ));
            if cpath.contains("test") && !ccontent.contains("def test_") {
                defects
                    .push("test file must define at least one `def test_*` function".to_string());
            }
            if py_ast_check(&ccontent).await.is_err() {
                defects.push("content does not parse as Python".to_string());
            }
            if !defects.is_empty() {
                let cleaned_ev = strip_read_bodies_for_markers(&session.local_evidence);
                if std::path::Path::new(&cpath).is_file()
                    && cleaned_ev.contains("[WRITE_CONFORMANCE_FAILED]")
                {
                    let failure: String = cleaned_ev
                        .rfind("[WRITE_CONFORMANCE_FAILED]")
                        .map(|i| cleaned_ev[i..].chars().take(16_000).collect())
                        .unwrap_or_default();
                    let current: String = std::fs::read_to_string(&cpath)
                        .map(|c| c.chars().take(40_000).collect())
                        .unwrap_or_default();
                    if !current.trim().is_empty() {
                        defects = vec![format!(
                            "Fix ONLY the failing parts below and keep all passing tests/helpers intact.\nLatest conformance failure:\n{}\nCURRENT FILE (keep what passes, fix what fails):\n{}",
                            failure, current
                        )];
                    }
                }
                let targets: Vec<String> = session
                    .contract
                    .required_artifact_paths
                    .iter()
                    .map(|a| a.path.clone())
                    .collect();
                let open_gap = session
                    .coverage
                    .largest_interior_gap()
                    .or_else(|| session.coverage.largest_gap());
                if let Some((unread, next_read, gap_opt)) = unread_source_ref_for_write(
                    session.contract.read_only,
                    &session.contract.objective,
                    &targets,
                    &session.local_evidence,
                    session.coverage.current_path(),
                    open_gap,
                    &cpath,
                ) {
                    self.log(format!(
                        "\x1b[1;35m>> [PRE-CODER READ GATE]\x1b[0m                         Skipping [CODER PATH] on `{}`; reading `{}` first.",
                        cpath, unread
                    ));
                    active_strategy = next_read;
                    let act = if let Some((gs, ge)) = gap_opt {
                        AgentAction::ReadFileChunk {
                            path: unread,
                            start_line: gs as usize,
                            max_lines: ((ge - gs + 1) as usize).max(1),
                            _thought_process: None,
                            reasoning: "Close coverage gap before codegen.".to_string(),
                        }
                    } else {
                        AgentAction::ReadFile {
                            path: unread,
                            _thought_process: None,
                            reasoning: "Read referenced source before codegen.".to_string(),
                        }
                    };
                    actions = vec![act];
                } else {
                    let sum: String = defects.join("; ").chars().take(240).collect();
                    self.log(format!(
                        "\x1b[1;35m>> [CODER PATH]\x1b[0m `{}` defective                         ({}); regenerating via raw completion.",
                        cpath, sum
                    ));
                    if let Some(code) = self.coder_write(session, mission, &cpath, &defects).await {
                        let merged = merge_preserving_passing_tests(&cpath, &code);
                        if let Some(AgentAction::WriteFile { content, .. }) = actions.first_mut() {
                            *content = merged;
                        }
                    }
                }
            }
        }

        // TRUNCATION GATE: a report/audit deliverable (.md/.txt) that is
        // tiny or ends inside an unclosed ``` code fence was almost
        // certainly cut off by the model's output-token limit. Without
        // this gate the truncated stub gets `[WRITE_OK]`, the auto-verify
        // read blesses it, and `[CORTEX TERMINAL]` fires on a deliverable
        // that is ~15% complete (observed: phase1_audit.md ending with
        // `return format!(` on the first mission after the preflight fix).
        //
        // Reject up to twice, then allow through with a warning so a
        // genuinely output-limited model can still terminate.
        if let Some(AgentAction::WriteFile { path, content, .. }) = actions.first_mut() {
            let deliverable = path.ends_with(".md") || path.ends_with(".txt");
            let allowed_deliverable = is_allowed_deliverable_target(session, path);
            if deliverable && allowed_deliverable {
                let norm_content =
                    crate::cortical_loop::write_gate::normalize_diff_hunk_headers(content.as_str());
                *content = norm_content;
                let mut contract_defects =
                    deliverable_contract_defects(&session.contract.objective, content);
                let semantic = crate::completion_engine::requires_semantic_verification(
                    &session.contract.objective,
                ) || !deliverable_contract_defects(&session.contract.objective, "")
                    .is_empty();
                let (mut unclosed_fence, mut truncated_ending, mut tiny) =
                    deliverable_truncation_flags(content, semantic);
                let obj_l = session.contract.objective.to_ascii_lowercase();
                let prose_rep = obj_l.contains("report")
                    || obj_l.contains("audit")
                    || obj_l.contains("summary")
                    || obj_l.contains("findings");
                use crate::completion_engine::CompletionCondition as CC;
                let has_cmd = session.contract.conditions.iter().any(|c| {
                    matches!(
                        c,
                        CC::CommandExecutionVerified { .. }
                            | CC::MathematicalExecutionVerified { .. }
                            | CC::CommandMarkerAcquired
                    )
                });
                if path.ends_with(".txt")
                    && !semantic
                    && !prose_rep
                    && !content.trim().is_empty()
                    && (has_cmd || obj_l.contains("output") || obj_l.contains("stdout"))
                {
                    tiny = false;
                }
                let mut incomplete = unclosed_fence || truncated_ending;
                let mut missing_contract = !contract_defects.is_empty();

                // Strip read-file bodies so the gate's own source text
                // (which contains the literal "[WRITE_TRUNCATION]" marker)
                // cannot poison the counter when strategize.rs itself was
                // read this session.
                let stripped = strip_read_bodies_for_markers(&session.local_evidence);
                let since = stripped
                    .rfind(&format!("[WRITE_OK] {}", path))
                    .or_else(|| stripped.rfind("[WRITE_OK]"))
                    .map(|i| i + 1)
                    .unwrap_or(0);
                let prior = stripped[since..].matches("[WRITE_TRUNCATION]").count();

                let collapsed_single_line =
                    contract_defects.iter().any(|d| d.contains("collapsed onto"));
                if should_synthesize_fallback(
                    incomplete,
                    tiny,
                    missing_contract,
                    prior,
                    collapsed_single_line,
                ) {
                    let mut initial_reasons: Vec<String> = Vec::new();
                    if unclosed_fence {
                        initial_reasons.push("ends inside an unclosed ``` code fence".to_string());
                    }
                    if truncated_ending {
                        initial_reasons.push("ends mid-structure".to_string());
                    }
                    if tiny {
                        initial_reasons.push("too short to be a complete report".to_string());
                    }
                    initial_reasons.extend(contract_defects.clone());
                    let summary: String = initial_reasons.join("; ").chars().take(240).collect();
                    let path_owned = path.clone();
                    let draft_owned = content.clone();
                    self.log(format!(
                        "\x1b[1;35m>> [DELIVERABLE PATH]\x1b[0m `{}` defective ({}); synthesizing via raw completion.",
                        path_owned, summary
                    ));
                    if let Some(doc) = self
                        .deliverable_write(
                            session,
                            &path_owned,
                            &initial_reasons,
                            &draft_owned,
                            semantic,
                        )
                        .await
                    {
                        if let Some(AgentAction::WriteFile { content: dst, .. }) =
                            actions.first_mut()
                        {
                            *dst = doc;
                            contract_defects =
                                deliverable_contract_defects(&session.contract.objective, dst);
                            let flags = deliverable_truncation_flags(dst, semantic);
                            unclosed_fence = flags.0;
                            truncated_ending = flags.1;
                            tiny = flags.2;
                            incomplete = unclosed_fence || truncated_ending;
                            missing_contract = !contract_defects.is_empty();
                        }
                    }
                }

                let max_rejects = if incomplete || tiny { 3 } else { 5 };
                if let Some(AgentAction::WriteFile { path, content, .. }) = actions.first() {
                    if (incomplete || tiny || missing_contract) && prior < max_rejects {
                        let mut reasons: Vec<String> = Vec::new();
                        if unclosed_fence {
                            reasons.push("ends inside an unclosed ``` code fence".to_string());
                        }
                        if truncated_ending {
                            reasons.push(
                            "ends mid-structure (dangling word/punctuation or unbalanced backticks)"
                                .to_string(),
                        );
                        }
                        if tiny {
                            reasons.push("too short to be a complete report".to_string());
                        }
                        reasons.extend(contract_defects.clone());
                        let reason = format!(" ({})", reasons.join("; "));
                        let size_hint = super::write_gate::build_size_hint(content);
                        let obs = super::write_gate::build_rejection_observation(
                            path, content, &reason, &size_hint,
                        );
                        self.log(format!(
                        "\x1b[1;31m>> [WRITE_TRUNCATION]\x1b[0m Rejecting incomplete deliverable `{}` ({} bytes, unclosed_fence={}, truncated_ending={}, missing_contract={}, prior_rejects={})",
                        path, content.len(), unclosed_fence, truncated_ending, missing_contract, prior
                    ));
                        session.local_evidence.push_str(&obs);
                        if let Some(h_id) = session.best_hypothesis_id {
                            Self::decay_hypothesis_belief(session, h_id, 0.05);
                        }
                        return Ok(CortexState::Strategize);
                    } else if incomplete || tiny || missing_contract {
                        session.local_evidence.push_str(&format!(
                        "\n[WRITE_TRUNCATION_TERMINAL] Refused incomplete deliverable '{}' after {} rejections. No WRITE_OK or completion claim is authorized.\n",
                        path, prior
                    ));
                        return Ok(CortexState::Fail { belief: current_belief });
                    }
                }
            } else if path.ends_with(".py")
                || path.ends_with(".rs")
                || path.ends_with(".ts")
                || path.ends_with(".js")
                || path.ends_with(".sh")
            {
                let trimmed = content.trim();
                let line_count = content.lines().count();
                let import_only_stub = (line_count <= 2 && trimmed.len() < 160)
                    && (trimmed.starts_with("from __future__")
                        || trimmed.starts_with("import ")
                        || trimmed.starts_with("from "));
                let has_py_structure = trimmed.contains("def ")
                    || trimmed.contains("class ")
                    || trimmed.contains("import ")
                    || trimmed.contains("from ");
                let is_py_test = path.contains("test") && path.ends_with(".py");
                let missing_test_defs = is_py_test && !content.contains("def test_");
                let prose_not_code =
                    path.ends_with(".py") && !has_py_structure && trimmed.len() > 30;
                let py_defects = if path.ends_with(".py") {
                    let ms = mission.split("\nLINEAGE CONTEXT:").next().unwrap_or(mission);
                    let mut d = crate::cortical::python_conformance::python_conformance_defects(
                        ms, path, content,
                    );
                    d.extend(crate::cortical::python_conformance::python_deliverable_stub_defects(
                        path, content,
                    ));
                    d
                } else {
                    Vec::new()
                };
                if import_only_stub || !py_defects.is_empty() || prose_not_code || missing_test_defs
                {
                    let stripped = strip_read_bodies_for_markers(&session.local_evidence);
                    let since = stripped
                        .rfind(&format!("[WRITE_OK] {}", path))
                        .or_else(|| stripped.rfind("[WRITE_OK]"))
                        .map(|i| i + 1)
                        .unwrap_or(0);
                    let prior = stripped[since..].matches("[WRITE_TRUNCATION]").count()
                        + stripped[since..].matches("[WRITE_CONFORMANCE_FAILED]").count()
                        + stripped[since..].matches("[PRIOR_CONFORMANCE_FAILED]").count();
                    if prior < 2 {
                        let mut reasons: Vec<String> = Vec::new();
                        if import_only_stub {
                            reasons.push(format!(
                                "looks like an incomplete import stub ({} bytes, {} line(s))",
                                trimmed.len(),
                                line_count
                            ));
                        }
                        if prose_not_code {
                            reasons.push(
                                  "content is not valid Python code (no def/class/import found) -- emit ACTUAL SOURCE CODE, not a prose description of code".to_string(),
                              );
                        }
                        if missing_test_defs {
                            reasons.push(
                                "test file must define at least one `def test_*` function"
                                    .to_string(),
                            );
                        }
                        reasons.extend(py_defects.clone());
                        let obs = format!(
                            "[WRITE_TRUNCATION] write_file `{}` rejected: {}.\n\
                             Emit the COMPLETE runnable file in ONE write_file call with real \\n newlines. Never emit a one-line import stub or placeholder.\n",
                            path,
                            reasons.join("; ")
                        );
                        self.log(format!(
                            "\x1b[1;31m>> [WRITE_TRUNCATION]\x1b[0m Rejecting incomplete code write `{}` ({} bytes, lines={}, py_defects={}, prior_rejects={})",
                            path, trimmed.len(), line_count, py_defects.len(), prior
                        ));
                        session.local_evidence.push_str(&obs);
                        if let Some(h_id) = session.best_hypothesis_id {
                            Self::decay_hypothesis_belief(session, h_id, 0.05);
                        }
                        return Ok(CortexState::Strategize);
                    } else {
                        // HARD REJECT + CODER ESCALATION: after 2 prior
                        // rejections, the content is persistently broken
                        // (prose, stub, or defective). Never let it fall
                        // through to a raw write. Record the failure and
                        // escalate to the coder path on the next turn.
                        let mut reasons: Vec<String> = Vec::new();
                        if import_only_stub {
                            reasons.push(format!(
                                "import stub ({} bytes, {} lines)",
                                trimmed.len(),
                                line_count
                            ));
                        }
                        if prose_not_code {
                            reasons.push("content is prose, not source code".to_string());
                        }
                        if missing_test_defs {
                            reasons.push("zero `def test_*` functions".to_string());
                        }
                        reasons.extend(py_defects.clone());
                        self.log(format!(
                            "\x1b[1;31m>> [WRITE_REJECTED_TERMINAL]\x1b[0m Code write `{}` rejected after {} prior attempts: {}. Escalating to coder.",
                            path, prior, reasons.join("; ")
                        ));
                        session.local_evidence.push_str(&format!(
                            "\n[WRITE_REJECTED_TERMINAL] write_file `{}` rejected after {} attempts: {}. \
                             The `content` field must be the actual file source code (valid Python/RS/TS starting with imports or definitions), \
                             NOT a prose description of what you plan to write. \
                             If you cannot emit valid code, respond with {{\"type\":\"coder_write\",\"path\":\"{}\"}} to hand off to the code generator.\n",
                            path, prior, reasons.join("; "), path
                        ));
                        if let Some(h_id) = session.best_hypothesis_id {
                            Self::decay_hypothesis_belief(session, h_id, 0.10);
                        }
                        return Ok(CortexState::Strategize);
                    }
                }
            }
        }

        if let Some(AgentAction::SearchCode { path, query, .. }) = actions
            .iter()
            .find(|a| matches!(a, AgentAction::SearchCode { query, .. } if query.trim().is_empty()))
        {
            let example_hint = if let Some(rest) = active_strategy.strip_prefix("search_code:") {
                if let Some((exp_p, exp_q)) = rest.split_once(':') {
                    format!(
                        " For strategy `{}`, emit {{\"type\":\"search_code\",\"path\":\"{}\",\"query\":\"{}\",\"reasoning\":\"...\"}}.",
                        active_strategy,
                        exp_p.trim(),
                        exp_q.trim()
                    )
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            let msg = format!(
                "[PARSE_FAULT] `search_code` rejected: `query` must be non-empty (got path=`{}` query=`{}`). Put the directory/file scope in `path` and the search term in `query`.{}\n",
                path, query, example_hint
            );
            self.log(format!("\x1b[1;31m>> [SEARCH SCHEMA FAULT]\x1b[0m {}", msg.trim()));
            let snippet: String = raw_proposal.chars().take(500).collect();
            let repeats = session.local_evidence.matches(snippet.as_str()).count();
            if repeats >= 2 {
                return Ok(CortexState::Fail { belief: current_belief });
            }
            session.local_evidence.push_str(&msg);
            if let Some(h_id) = session.best_hypothesis_id {
                Self::decay_hypothesis_belief(session, h_id, 0.02);
            }
            return Ok(CortexState::Strategize);
        }

        // HARD CORTEX BOUNDARY:
        // The first executable action must operationalize the strategy
        // selected by the Cortex. The Strategist is not allowed to silently
        // replace the selected strategy with an independently chosen action.
        //
        // EXPLICIT SEARCHMEMORY CONTRACT:
        // When the original directive explicitly names SearchMemory and
        // contains a semantic target introduced by "recall prior memory
        // specifically about", that target is user-authoritative. The
        // Strategist may choose the native action and provide reasoning,
        // but it must not compress the requested semantic query into a
        // generic substitute such as "host metrics".
        if h_content.starts_with("search_memory:") {
            if let Some(authoritative_query) =
                crate::cortical::util::extract_explicit_search_memory_query(mission)
            {
                if let Some(AgentAction::SearchMemory { _thought_process: None, query, .. }) =
                    actions.first_mut()
                {
                    if query.trim() != authoritative_query {
                        self.log(format!(
                            "[CORTEX] Preserving authoritative SearchMemory query: {}",
                            authoritative_query
                        ));
                        *query = authoritative_query;
                    }
                }
            }
        }

        // Contract-first recon: the forced target is authoritative. Do not let the
        // strategist substitute another path/query.
        if let Some((fpath, fquery)) =
            crate::action_gate::forced_search_from_evidence(&session.local_evidence)
        {
            let ftarget = format!("{}:{}", fpath, fquery);
            if !crate::evidence_markers::search_checked_satisfied(&session.local_evidence, &ftarget)
            {
                if let Some(AgentAction::SearchCode { path, query, .. }) = actions.first_mut() {
                    if path.trim() != fpath || !query.trim().eq_ignore_ascii_case(&fquery) {
                        self.log(format!(
                            "[CORTEX] Rewriting search_code to forced target {}",
                            ftarget
                        ));
                        *path = fpath;
                        *query = fquery;
                    }
                }
            }
        }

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
                        &active_strategy,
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
                actions = matching_unstalled;
            }
        }
        if let Some(first_action) = actions.first() {
            let strategy_ok = crate::cortical::strategy_match::action_matches_strategy(
                &active_strategy,
                first_action,
            );
            let advances_unmet =
                crate::cortical::contract_advance::action_advances_unmet_contract_condition(
                    first_action,
                    session,
                    mission,
                );
            // A critic veto may demand a different RECON action than the pinned
            // strategy (e.g. "run one grep instead of chunked reads"). Without
            // this, the veto and the strategy gate deadlock and the node dies
            // with belief 0.00. Only non-mutating actions are admitted; every
            // mutation still goes through the strict strategy match.
            // A rejected halt report means the strategist has been told its findings are
            // too thin: more non-mutating reconnaissance is then legitimate even when it
            // is outside the pinned strategy and the (possibly under-specified)
            // contract.
            let verify_read_locked = is_locked_artifact_verify_read(&active_strategy, session);
            let veto_recon_ok = !write_phase_ready
                && !verify_read_locked
                && (session.local_evidence.contains("[CRITIC_VETO]")
                    || (session.local_evidence.contains("[HALT_REJECTED_REPORT]")
                        || session.local_evidence.contains("[HALT_REJECTED]")))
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
                };
            let citation_verify_recon_ok = is_citation_verify_recon_action(
                &active_strategy,
                verify_read_locked,
                session,
                first_action,
            );
            let dir_child_read_ok = is_dir_child_read(&active_strategy, first_action);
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
                            &active_strategy,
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

            // Allow pivoting to a different required action type once the
            // current strategy has already produced definitive evidence.
            let cross_action_pivot_ok = {
                let evidence_done = session.local_evidence.contains("PATH_NOT_FOUND")
                    || session.local_evidence.contains("[READ_OK]")
                    || session.local_evidence.contains("[READ_CHUNK_OK]")
                    || session.local_evidence.contains("[CMD_OK]")
                    || session.local_evidence.contains("[PATH_DOES_NOT_EXIST]");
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
                proposed_path
                    .map(|p| {
                        session.local_evidence.contains(&format!("[READ_OK] {}", p))
                            || session
                                .local_evidence
                                .contains(&format!("[READ_CHUNK_OK] File: {}", p))
                    })
                    .unwrap_or(false)
            };

            let veto_pivot_ok =
                !verify_read_locked && veto_mandated_pivot_ok(first_action, session);
            // A surgical-repair lock must still allow running the failing test
            // to read its output; otherwise the lock deadlocks the repair.
            let surgical_pytest_run_ok = active_strategy.starts_with("surgical_edit")
                && matches!(
                    first_action,
                    AgentAction::ExecuteCommand { command, .. } if command.contains("pytest")
                );
            let post_cmd_fail_deliverable_edit_ok = is_cmd_fail_deliverable_repair(
                &active_strategy,
                &session.contract,
                &session.local_evidence,
                first_action,
            );

            let stalled_patch_target = match first_action {
                AgentAction::PatchFunction { path, function_name, .. }
                    if active_strategy.starts_with("patch_function:")
                        || (active_strategy.starts_with("surgical_edit:")
                            && next_failing_python_repair_symbol(
                                &session.local_evidence,
                                Some(path),
                            )
                            .is_some()) =>
                {
                    stalled_python_repair_symbols(&session.local_evidence, Some(path))
                        .contains(function_name.trim())
                }
                _ => false,
            };
            let latest_conf_tail = session
                .local_evidence
                .rfind("[WRITE_CONFORMANCE_FAILED]")
                .map(|pos| &session.local_evidence[pos..])
                .unwrap_or("");
            let top_level_import_diff_ok = active_strategy.starts_with("patch_function:")
                && (latest_conf_tail.contains("NameError:")
                    || latest_conf_tail.contains("ImportError:")
                    || latest_conf_tail.contains("ModuleNotFoundError:"))
                && matches!(
                    first_action,
                    AgentAction::DiffPatch { .. } | AgentAction::ReplaceLines { .. }
                )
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
                                && !stalled_python_repair_symbols(
                                    &session.local_evidence,
                                    Some(path),
                                )
                                .contains(fn_name)
                        }
                        _ => false,
                    }
            });
            let locked_patch_fn_mismatch = active_strategy.starts_with("patch_function:")
                && ((!strategy_ok
                    && !batch_failing_patch_ok
                    && !helper_repair_patch_ok
                    && !top_level_import_diff_ok
                    && !external_module_inspect_ok
                    && !veto_pivot_ok)
                    || stalled_patch_target);
            if matches!(
                first_action,
                AgentAction::ExecuteCommand { command, .. }
                    if command.trim() == "execute_command"
            ) {
                session.local_evidence.push_str(
                    concat!("[STRATEGY_VIOLATION] Never pass literal ",
                        "`execute_command`; emit the real command.\n"),
                );
                return Ok(CortexState::Strategize);
            }
            let violation_decay = if unresolved_pytest_conformance_failure(&session.local_evidence)
            {
                0.05
            } else {
                0.20
            };
            if ((!strategy_ok
                && !batch_failing_patch_ok
                && !helper_repair_patch_ok
                && !top_level_import_diff_ok
                && !external_module_inspect_ok)
                || stalled_patch_target)
                && (locked_patch_fn_mismatch
                    || stalled_patch_target
                    || (!advances_unmet
                        && !veto_recon_ok
                        && !citation_verify_recon_ok
                        && !veto_pivot_ok
                        && !dir_child_read_ok
                        && !mandatory_pivot_ok
                        && !audit_read_pivot_ok
                        && !cross_action_pivot_ok
                        && !post_read_mutation_pivot_ok
                        && !surgical_pytest_run_ok
                        && !post_cmd_fail_deliverable_edit_ok))
                && !active_strategy.is_empty()
            {
                self.log(format!(
                    "\x1b[1;31m>> [STRATEGY VIOLATION]\x1b[0m Selected strategy '{}' produced incompatible action '{:?}'. Rejecting proposal and forcing re-strategy.",
                    active_strategy,
                    first_action
                ));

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

                let violation_obs = if stalled_patch_target {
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
                };

                session.local_evidence.push_str(&violation_obs);
                session.local_evidence.push('\n');

                let (tool_name, _) = action_tool_and_target(first_action);
                crate::journal::append_global(crate::journal::TurnRecord {
                    node_id: session
                        .best_hypothesis_id
                        .map(|id| format!("{:?}", id))
                        .unwrap_or_else(|| "none".to_string()),
                    turn: 0,
                    strategy: active_strategy.clone(),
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

                return Ok(CortexState::Strategize);
            }
        }

        session.active_strategy = Some(active_strategy);
        Ok(CortexState::Critique { actions, proposal: raw_proposal, belief: current_belief })
    }

    /// Produce a complete Python file via raw completion, validate it, and
    /// retry with the real defect text. Escalates down the heavy model list.
    async fn coder_write(
        &self,
        session: &EpistemicSession,
        mission: &str,
        path: &str,
        first_defects: &[String],
    ) -> Option<String> {
        let mut models = Vec::new();
        if let Ok(cm) = std::env::var("NEXUS_CODER_MODEL") {
            for entry in cm.split(',') {
                let entry = entry.trim().to_string();
                if !entry.is_empty() && !models.contains(&entry) {
                    models.push(entry);
                }
            }
        }
        for m in crate::model_config::get_heavy_models() {
            if !models.contains(&m) {
                models.push(m);
            }
        }
        if models.is_empty() {
            return None;
        }
        // Prioritize physical [READ_OK]/[READ_CHUNK_OK]/[SEARCH_CODE_OK] blocks and the latest
        // [CONFORMANCE_FILE_SLICE] so large earlier turn chatter cannot crowd out newly read files.
        let evidence: String = {
            let mut prioritized = String::new();
            let mut in_keep_block = false;
            for line in session.local_evidence.lines() {
                let ts = line.trim_start();
                if ts.starts_with("[READ_OK]")
                    || ts.starts_with("[READ_CHUNK_OK]")
                    || ts.starts_with("[SEARCH_CODE_OK]")
                    || ts.starts_with("[CONFORMANCE_FILE_SLICE]")
                {
                    in_keep_block = true;
                } else if ts.starts_with('[')
                    && ts.find(']').is_some_and(|idx| {
                        idx >= 3
                            && ts[1..idx].chars().all(|c| {
                                c.is_ascii_uppercase()
                                    || c.is_ascii_digit()
                                    || matches!(c, '_' | ' ' | '-')
                            })
                    })
                {
                    in_keep_block = ts.starts_with("[END_CONFORMANCE_FILE_SLICE]");
                }
                if in_keep_block {
                    prioritized.push_str(line);
                    prioritized.push('\n');
                }
            }
            if prioritized.trim().is_empty() {
                session.local_evidence.chars().take(120_000).collect()
            } else if prioritized.chars().count() <= 130_000 {
                prioritized
            } else {
                let tail_slice: String = prioritized
                    .rfind("[CONFORMANCE_FILE_SLICE]")
                    .map(|pos| prioritized[pos..].chars().take(20_000).collect())
                    .unwrap_or_default();
                let head_budget = 130_000usize.saturating_sub(tail_slice.chars().count() + 64);
                let mut head: String = prioritized.chars().take(head_budget).collect();
                if !tail_slice.is_empty() && !head.contains(&tail_slice) {
                    head.push_str("\n\n");
                    head.push_str(&tail_slice);
                }
                head
            }
        };
        // Optional per-project ground truth: nearest `.coder_grounding.md` above the target.
        let grounding: String = {
            let mut found = String::new();
            let mut cur = std::path::absolute(path).ok();
            for _ in 0..5 {
                cur = cur.and_then(|p| p.parent().map(|q| q.to_path_buf()));
                let Some(dir) = cur.clone() else { break };
                if let Ok(t) = std::fs::read_to_string(dir.join(".coder_grounding.md")) {
                    found = format!(
                        "GROUND TRUTH (verified against the code; do not contradict):\n{}\n\n",
                        t.trim()
                    );
                    break;
                }
            }
            found
        };
        let test_quality_rules = if is_python_test_file(path) {
            concat!(
                "PYTHON TEST QUALITY RULES:\n",
                "- Write top-level `def test_*` functions (do NOT wrap tests in `class Test...:` containers) so each test is directly addressable by AST repair.\n",
                "- Write fine-grained single-purpose tests (4-6 separate `def test_*` per component: shape/dtype, math/reference, config/edge cases, `pytest.raises` errors) instead of bundling behaviors.\n",
                "- If the objective asks for independent reference implementations or explicit loops/matmul, define dedicated `def _ref_*` helper functions that compute outputs directly from each module's ACTUAL weights/parameters (never new `torch.randn` weights) and cross-check non-zero seeded inputs (`torch.manual_seed`) via `torch.allclose` in `def test_*` functions.\n",
                "- NEVER rely on `.zero_()` weight tautologies as your only forward-math check for layers/blocks.\n",
                "- Use `with pytest.raises(...):` for error/validation tests rather than `try: ... assert False ... except ...: pass`.\n",
                "- Never replace real model classes under test with ad-hoc `type(...)` / `lambda` mock stubs returning `torch.randn(...)`; instantiate the real classes from the module with small configs.\n",
                "- Audit EVERY exported function and class referenced in any test or `_ref_*` helper against the top-level imports so no test fails with `NameError`.\n",
                "- Match every `_ref_<submodule>` helper's first parameter to the exact leaf submodule class under test (parent container `_ref_*` helpers must pass `block.attention` / `block.mlp` etc. into leaf `_ref_*` helpers, never the parent block itself).\n",
                "- Double-check every import, helper parameter name, tensor dtype (never call `torch.randn_like` on integer tensors), and weight reshape/transpose against the read source (only import symbols verified in the source modules or package exports; NEVER write `from __init__ import *` or `import __init__`).\n",
                "- Assert full shapes with `assert x.shape == (...)` (never only `x.shape[0] ==` or `.ndim`).\n",
                "- Never emit dead shims like `if False else` or `or True`.\n",
                "- Emit each distinct test case ONCE; never repeat or emit multiple renamed waves of tests covering the exact same symbol and assertion.\n\n"
            )
        } else {
            ""
        };
        let mission_block = {
            let m = mission.trim();
            let o = session.contract.objective.trim();
            if m.is_empty() || m == o {
                String::new()
            } else {
                format!(
                    "MISSION BRIEF (exact user requirements & facts):\n{}\n\n",
                    strip_output_format_rules(m).chars().take(12_000).collect::<String>()
                )
            }
        };
        let mut feedback = if first_defects.is_empty() {
            String::new()
        } else {
            format!("The previous attempt had these defects:\n- {}\n", first_defects.join("\n- "))
        };
        #[cfg(feature = "ast-mutation")]
        let lang_label = {
            use nexus_ast_tool::polyglot::SupportedLanguage as SL;
            match SL::from_path(std::path::Path::new(path)) {
                Some(SL::Rust) => "Rust",
                Some(SL::TypeScript) => "TypeScript",
                Some(SL::JavaScript) => "JavaScript",
                Some(SL::Go) => "Go",
                Some(SL::PHP) => "PHP",
                Some(SL::Zig) => "Zig",
                Some(SL::C) => "C",
                Some(SL::Cpp) => "C++",
                _ => "Python",
            }
        };
        #[cfg(not(feature = "ast-mutation"))]
        let lang_label = match std::path::Path::new(path).extension().and_then(|e| e.to_str()) {
            Some("rs") => "Rust",
            Some("ts" | "tsx") => "TypeScript",
            Some("js" | "jsx" | "mjs") => "JavaScript",
            Some("go") => "Go",
            Some("php") => "PHP",
            Some("zig") => "Zig",
            Some("c") => "C",
            Some("cc" | "cpp" | "cxx" | "hpp") => "C++",
            _ => "Python",
        };
        let is_py_test = is_python_test_file(path);
        let max_attempts = if is_py_test { 6usize } else { 3usize };
        let mut target_min_tests = extract_min_test_target(first_defects);
        let mission_scope = mission.split("\nLINEAGE CONTEXT:").next().unwrap_or(mission);
        let mut best_py: Option<String> = None;
        let mut best_py_count: usize = 0;
        let mut cascade_idx = 0usize;
        for attempt in 0..max_attempts {
            let slice = &models[cascade_idx.min(models.len() - 1)..];
            let prompt = if let Some(ref acc) = best_py {
                let (imps, helpers, tnames) = extract_py_preamble_and_names(acc);
                let needed = target_min_tests.saturating_sub(best_py_count).clamp(8, 25);
                let bullet_names = if tnames.trim().is_empty() {
                    "(none)".to_string()
                } else {
                    format!("- {}", tnames.split(", ").collect::<Vec<_>>().join("\n- "))
                };
                format!(
                    "DELTA APPEND MODE for `{path}` ({cnt} valid tests \
                    already saved).\n\
                    OUTPUT RULES: output ONLY raw new {lang} source lines \
                    (any newly needed imports followed by {lo}-{hi} NEW \
                    non-overlapping top-level `def test_*` and needed `_ref_*` \
                    functions). Do NOT repeat existing imports, helpers, or \
                    tests. NEVER emit renamed duplicates (`_math`, \
                    `_reference_match`, `_no_bos`, `_validation`, `_errors`, \
                    `_fixed`, `_check`, `_logic`, `_extended`, `_v2`) of \
                    any test in EXISTING TEST NAMES; focus strictly on \
                    uncovered methods, dtypes, gradients, and error branches. \
                    No prose, no markdown fences.\n\n\
                    EXISTING IMPORTS:\n{imps}\n\n\
                    EXISTING HELPERS:\n{helpers}\n\n\
                    EXISTING TEST NAMES ({cnt} - do NOT repeat or rename):\n\
                    {tnames}\n\n{rules}{mission}OBJECTIVE:\n{obj}\n\n\
                    {grounding}{feedback}\nEVIDENCE:\n{evidence}\n",
                    path = path,
                    cnt = best_py_count,
                    lo = needed,
                    hi = needed + 5,
                    lang = lang_label,
                    imps = imps,
                    helpers = helpers,
                    tnames = bullet_names,
                    rules = test_quality_rules,
                    mission = mission_block,
                    obj = session.contract.objective,
                    grounding = grounding,
                    feedback = feedback,
                    evidence = evidence,
                )
            } else {
                format!(
                    "Write the complete contents of `{path}`.\n\
                    OUTPUT RULES: output ONLY raw {lang_label} source, \
                    starting with the first line of the file. No prose, \
                    no markdown fences, no XML tags, no explanation.\n\n\
                    {test_quality_rules}{mission_block}OBJECTIVE:\n{obj}\
                    \n\n{grounding}{feedback}\nEVIDENCE (source files \
                    already read):\n{evidence}\n",
                    path = path,
                    test_quality_rules = test_quality_rules,
                    mission_block = mission_block,
                    obj = session.contract.objective,
                    feedback = feedback,
                    grounding = grounding,
                    evidence = evidence
                )
            };
            let raw = match EpistemicEngine::coder_complete(
                &self.client,
                &self.api_key,
                slice,
                &prompt,
                if best_py.is_some() { 0.25 } else { 0.2 + 0.15 * attempt as f64 },
            )
            .await
            {
                Ok(r) => r,
                Err(e) => {
                    self.log(format!(
                        "\x1b[1;31m>> [CODER FAULT]\x1b[0m attempt {}: {}",
                        attempt + 1,
                        e
                    ));
                    cascade_idx += 1;
                    continue;
                }
            };
            self.log(format!(
                "\x1b[1;36m>> [CODER]\x1b[0m attempt {} returned {} bytes; \
                head: {}",
                attempt + 1,
                raw.len(),
                raw.chars().take(200).collect::<String>().replace('\n', "\\n")
            ));
            let metadata_response = if !path.ends_with(".json") {
                let t = raw.trim();
                let jb = t
                    .strip_prefix("```json")
                    .and_then(|s| s.strip_suffix("```"))
                    .map(str::trim)
                    .unwrap_or(t);
                serde_json::from_str::<serde_json::Value>(jb)
                    .ok()
                    .is_some_and(|v| v.is_object() || v.is_array())
            } else {
                false
            };
            if metadata_response {
                self.log(format!(
                    "\x1b[1;33m>> [CODER]\x1b[0m attempt {} rejected: \
                    received JSON payload instead of {} source.",
                    attempt + 1,
                    lang_label
                ));
                cascade_idx += 1;
                feedback = format!(
                    "Your previous response was JSON data, not {} source. \
                    Output ONLY raw {} source for `{}` starting at \
                    line 1.\n",
                    lang_label, lang_label, path
                );
                continue;
            }
            let code = {
                let stripped = strip_code_fences(&raw);
                let mut ls: Vec<&str> = stripped.lines().collect();
                while let Some(last) = ls.last().copied() {
                    let c = last.trim().trim_matches(|ch: char| {
                        matches!(ch, '\u{2060}' | '\u{FEFF}' | '\u{200B}')
                    });
                    if c.is_empty()
                        || c == "[EOF]"
                        || c.eq_ignore_ascii_case("eof")
                        || c == "<|eof|>"
                        || c == "<|endoftext|>"
                    {
                        ls.pop();
                    } else {
                        break;
                    }
                }
                let mut s = ls.join("\n");
                s.push('\n');
                s
            };
            let eval_code = if let Some(ref acc) = best_py {
                merge_python_delta_batch(acc, &code)
            } else {
                code.clone()
            };
            let mut defects = Vec::new();
            let mut ast_ok = true;
            let mut stub_ok = true;
            let mut ref_ok = true;
            let prev_src = std::fs::read_to_string(path).unwrap_or_default();
            if path.ends_with(".py") {
                defects.extend(crate::cortical::python_conformance::python_conformance_defects(
                    mission_scope,
                    path,
                    &eval_code,
                ));
                let sd = crate::cortical::python_conformance::python_deliverable_stub_defects(
                    path, &eval_code,
                );
                stub_ok = sd.is_empty();
                defects.extend(sd);
                let rd = crate::cortical::python_conformance::python_test_reference_defects(
                    mission_scope,
                    path,
                    &eval_code,
                );
                ref_ok = rd.is_empty();
                defects.extend(rd);
                if path.contains("test") && !eval_code.contains("def test_") {
                    defects.push("test file must define at least one `def test_*` fn".to_string());
                }
                if let Err(e) = py_ast_check(&eval_code).await {
                    ast_ok = false;
                    defects.push(format!("ast.parse failed: {}", e));
                    cascade_idx += 1;
                }
            }
            #[cfg(feature = "ast-mutation")]
            let rule_defects = nexus_ast_tool::polyglot::validate_code_write(
                std::path::Path::new(path),
                &prev_src,
                &eval_code,
            );
            #[cfg(not(feature = "ast-mutation"))]
            let rule_defects: Vec<String> = {
                let _ = (&prev_src, &eval_code);
                Vec::new()
            };
            let rule_ok = rule_defects.is_empty();
            if rule_defects.iter().any(|d| d.contains("syntax")) {
                ast_ok = false;
                cascade_idx += 1;
            }
            defects.extend(rule_defects);
            if first_defects.iter().any(|d| d.contains("CURRENT FILE")) {
                if let Ok(existing) = std::fs::read_to_string(path) {
                    if existing.trim() == eval_code.trim() {
                        defects.push(
                            "output is byte-identical to failing file on \
                            disk; you MUST fix the failing code"
                                .to_string(),
                        );
                    }
                }
            }
            if is_py_test && ast_ok && stub_ok && ref_ok && rule_ok {
                let tc = crate::cortical::python_conformance::cov_count_real_tests(&eval_code);
                if tc > best_py_count {
                    self.log(format!(
                        "\x1b[1;36m>> [CODER BATCH]\x1b[0m accumulated \
                        {} -> {} real tests",
                        best_py_count, tc
                    ));
                    best_py = Some(eval_code.clone());
                    best_py_count = tc;
                } else if best_py.is_some() {
                    cascade_idx += 1;
                }
            }
            if defects.is_empty() {
                return Some(eval_code);
            }
            target_min_tests = target_min_tests.max(extract_min_test_target(&defects));
            self.log(format!(
                "\x1b[1;33m>> [CODER]\x1b[0m attempt {} rejected: {}",
                attempt + 1,
                defects.join("; ")
            ));
            let draft_ctx = if best_py.is_some() {
                String::new()
            } else if ast_ok && (code.contains("def test_") || !path.ends_with(".py")) {
                format!(
                    "Keep the valid tests in this draft and fix ONLY the \
                    defects above:\n{}\n",
                    code.chars().take(24_000).collect::<String>()
                )
            } else {
                format!(
                    "First 200 chars of it were:\n{}\n",
                    code.chars().take(200).collect::<String>()
                )
            };
            feedback = format!(
                "Your previous output FAILED validation:\n- {}\n{}",
                defects.join("\n- "),
                draft_ctx
            );
        }
        None
    }

    /// Produce a complete Markdown/text deliverable via raw completion (bypassing
    /// JSON tool-argument string escaping) and validate it with the same
    /// contract/truncation gates before accepting it.
    async fn deliverable_write(
        &self,
        session: &EpistemicSession,
        path: &str,
        first_defects: &[String],
        draft: &str,
        semantic: bool,
    ) -> Option<String> {
        let mut models = crate::model_config::get_heavy_models();
        for env_key in ["NEXUS_HEAVY_CASCADE", "NEXUS_PLANNER_CASCADE", "NEXUS_PLANNER_MODEL"] {
            if let Ok(val) = std::env::var(env_key) {
                for entry in val.split(',').map(str::trim).filter(|e| !e.is_empty()) {
                    if !models.iter().any(|m| m == entry) {
                        models.push(entry.to_string());
                    }
                }
            }
        }
        if models.is_empty() {
            return None;
        }

        let stripped_m = strip_read_bodies_for_markers(&session.local_evidence);
        let last_write = stripped_m.rfind(&format!("[WRITE_OK] {path}")).unwrap_or(0);
        let after_write = &stripped_m[last_write..];
        let rej_pos = [
            after_write.rfind("[HALT_REJECTED]"),
            after_write.rfind("[HALT_REJECTED_SUMMARY_MISMATCH]"),
            after_write.rfind("[CRITIC_VETO]"),
        ]
        .into_iter()
        .flatten()
        .max();
        let latest_rejection =
            rej_pos.map(|i| after_write[i..].chars().take(1800).collect::<String>());
        let mut prior_target_bodies: Vec<String> = Vec::new();
        let ev_for_synth = if latest_rejection.is_some() {
            let hdr = format!("[READ_OK] {path}");
            let mut out = String::with_capacity(session.local_evidence.len());
            let mut rest = session.local_evidence.as_str();
            while let Some(pos) = rest.find(&hdr) {
                out.push_str(&rest[..pos]);
                let after_hdr = &rest[pos..];
                let body_start = after_hdr.find('\n').map(|i| i + 1).unwrap_or(after_hdr.len());
                let tail = &after_hdr[body_start..];
                let mut end = tail.len();
                let mut off = 0usize;
                for line in tail.split_inclusive('\n') {
                    let t = line.trim_start();
                    let b = t.starts_with("[READ_OK] ")
                        || t.starts_with("[READ_CHUNK_OK] ")
                        || t.starts_with("[WRITE_OK]")
                        || t.starts_with("[WRITE_ACCEPTED]")
                        || t.starts_with("[WRITE_TRUNCATION]")
                        || t.starts_with("[HALT] ")
                        || t.starts_with("[HALT_REJECTED")
                        || t.starts_with("[CRITIC_VETO")
                        || t.starts_with("[PROPOSITION] ");
                    if b {
                        end = off;
                        break;
                    }
                    off += line.len();
                }
                let raw_b =
                    tail[..end].strip_prefix("FULL FILE CONTENT:\n").unwrap_or(&tail[..end]).trim();
                let norm_b = raw_b.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
                if !norm_b.is_empty() {
                    prior_target_bodies.push(norm_b);
                }
                let adv = end.max(1).min(tail.len());
                rest = &tail[adv..];
            }
            out.push_str(rest);
            out
        } else {
            session.local_evidence.clone()
        };
        let evidence = format_deliverable_evidence(&ev_for_synth, 450_000);

        let mut feedback = if first_defects.is_empty() {
            String::new()
        } else {
            format!(
                "The previous JSON attempt was rejected for:\n- {}\n",
                first_defects.join("\n- ")
            )
        };

        if let Some(ref rej) = latest_rejection {
            feedback.push_str(&format!(
                "\nLATEST REJECTION (do NOT repeat the rejected draft; fix the substance, \
                 or report NO_DEFECT with full per-candidate proof):\n{rej}\n"
            ));
        }
        if !draft.trim().is_empty() {
            let d: String = draft.chars().take(12_000).collect();
            feedback.push_str(&format!(
                "\nSTRATEGIST DRAFT (context only; keep its defect ONLY if the latest \
                 rejection above does not disprove it, otherwise choose a different, \
                 source-proven defect):\n{d}\n"
            ));
        }

        for attempt in 0..3usize {
            let slice = &models[attempt.min(models.len() - 1)..];
            let prompt = format!(
                "Write the COMPLETE contents of `{path}` in clean multi-line Markdown/plain text.\n\
                 OUTPUT RULES:\n\
                 - Output ONLY the file body itself starting with the first heading/line.\n\
                 - Use REAL multi-line newlines (NEVER collapse onto one line and NEVER emit `#n`).\n\
                 - Include EVERY required section heading in exact order and the exact terminator requested in OBJECTIVE.\n\
                 - For `file:line` citations, strip `L` and write `path/file.ext:<number>` from the `L<number>:` line in EVIDENCE.\n\
                 - Distinguish verified STRENGTHS (existing safeguards and passing `#[test]` invariants) from verified DEFECTS. Never reclassify an intentional, unit-tested invariant (or propose rewriting a passing test) as a defect.\n\
                 - If OBJECTIVE asks to find a defect/bug/flaw: report the strongest genuinely verified defect with exact `file:line`, trigger path, and minimal diff. If every evaluated candidate is mitigated and no genuine defect exists in the inspected code, report `NO_DEFECT` with exact `file:line` and passing `#[test]` proof ruling out each candidate, plus verified strengths/observations.\n\
                 - Cite ONLY facts, numbers, paths, and outputs physically present in EVIDENCE.\n\n\
                 OBJECTIVE:\n{obj}\n\n{feedback}\nEVIDENCE:\n{evidence}\n",
                path = path,
                obj = session.contract.objective,
                feedback = feedback,
                evidence = evidence,
            );
            let raw = match EpistemicEngine::coder_complete(
                &self.client,
                &self.api_key,
                slice,
                &prompt,
                0.15 + 0.15 * attempt as f64,
            )
            .await
            {
                Ok(r) => r,
                Err(e) => {
                    self.log(format!(
                        "\x1b[1;31m>> [DELIVERABLE FAULT]\x1b[0m attempt {}: {}",
                        attempt + 1,
                        e
                    ));
                    continue;
                }
            };

            let doc = crate::cortical_loop::write_gate::normalize_diff_hunk_headers(
                &strip_outer_markdown_fence(&raw),
            );
            let mut defects = deliverable_contract_defects(&session.contract.objective, &doc);
            let (fence, ending, tiny) = deliverable_truncation_flags(&doc, semantic);
            if fence {
                defects.push("ends inside an unclosed ``` code fence".to_string());
            }
            if ending {
                defects.push("ends mid-structure".to_string());
            }
            if tiny {
                defects.push("too short to be a complete deliverable".to_string());
            }
            {
                let norm_doc = doc.trim().lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
                if prior_target_bodies.iter().any(|b| b == &norm_doc) {
                    defects.push(
                        "output duplicates a previously rejected draft; choose a materially \
                         different defect or report NO_DEFECT"
                            .to_string(),
                    );
                }
            }
            if defects.is_empty() {
                self.log(format!(
                    "\x1b[1;32m>> [DELIVERABLE PATH]\x1b[0m attempt {} synthesized clean deliverable ({} bytes, {} lines).",
                    attempt + 1,
                    doc.len(),
                    doc.lines().count()
                ));
                return Some(doc);
            }
            self.log(format!(
                "\x1b[1;33m>> [DELIVERABLE PATH]\x1b[0m attempt {} rejected: {}",
                attempt + 1,
                defects.join("; ")
            ));
            feedback = format!(
                "Your previous output FAILED validation:\n- {}\nFix ALL listed defects.\n",
                defects.join("\n- ")
            );
        }
        None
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
fn rejection_without_later_write(evidence: &str) -> bool {
    let st = strip_read_bodies_for_markers(evidence);
    match st.rfind("[HALT_REJECTED").max(st.rfind("[CRITIC_VETO]")) {
        Some(pos) => !st[pos..].contains("[WRITE_OK]"),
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
    if contract.required_artifact_paths.is_empty() || !unwritten_targets.is_empty() {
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

fn last_mutation_offset(clean_ev: &str) -> usize {
    ["[WRITE_OK]", "[WRITE_NOOP]", "[DIFF_PATCH_OK]", "[REPLACE_LINES_OK]", "[PATCH_FUNCTION_OK]"]
        .iter()
        .filter_map(|m| clean_ev.rfind(m))
        .max()
        .unwrap_or(0)
}

fn post_write_cmd_repair_strategy(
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

fn last_artifact_mutation_offset(evidence: &str, path: &str) -> usize {
    let mut best = 0usize;
    let mut pos = 0usize;
    for line in evidence.split_inclusive('\n') {
        let t = line.trim_start();
        let is_mut = t.starts_with("[WRITE_OK]")
            || t.starts_with("[DIFF_PATCH_OK]")
            || t.starts_with("[REPLACE_LINES_OK]")
            || t.starts_with("[PATCH_FUNCTION_OK]");
        if is_mut && line.contains(path) {
            best = pos;
        }
        pos += line.len();
    }
    best
}

fn has_actionable_cmd_failure(tail: &str) -> bool {
    let pos = tail
        .rfind("[CMD_ERR]")
        .into_iter()
        .chain(tail.rfind("[ACTION FAILED]"))
        .max();
    let Some(i) = pos else {
        return false;
    };
    let block = &tail[i..];
    !(block.contains("execute_command: command not found")
        || block.contains("exit status: 127")
        || block.contains("ACTION_GATE_SECURITY_VIOLATION"))
}

fn write_halt_conditions_satisfied(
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
    let has_write_condition = contract
        .conditions
        .iter()
        .any(|c| matches!(c, CC::WritePathAcquired { .. } | CC::WriteMarkerAcquired));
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
        && crate::cortical::terminal_gate::post_mutation_contracts_satisfied(
            contract, evidence,
        )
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
    fn mutation_offset_and_actionable_cmd_failure_checks() {
        let ev = concat!("[WRITE_OK] a.toml\n[READ_OK] a.toml\n",
            "[DIFF_PATCH_OK] Applied changes to a.toml\n");
        let off = super::last_artifact_mutation_offset(ev, "a.toml");
        assert!(ev[off..].starts_with("[DIFF_PATCH_OK]"));
        assert!(!ev[off..].contains("[READ_OK]"));
        let e127 = concat!("[ACTION FAILED] exit status: 127\n",
            "execute_command: command not found");
        assert!(!super::has_actionable_cmd_failure(e127));
        let e1 = "[ACTION FAILED] exit status: 1\nerror[E0308]";
        assert!(super::has_actionable_cmd_failure(e1));
    }
}
