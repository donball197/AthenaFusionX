//! CorticalLoop::ignite and CorticalLoop::ignite_with_evidence session lifecycle.

use super::*;
use nexus_substrate::episode::{EpisodeContext, RecallScope};

impl CorticalLoop {
    pub async fn ignite(&mut self, mission: &str) -> Result<CortexOutcome> {
        self.ignite_with_evidence(mission, None).await
    }

    pub async fn ignite_with_evidence(
        &mut self,
        mission: &str,
        ancestor_evidence: Option<&str>,
    ) -> Result<CortexOutcome> {
        self.log("\x1b[1;36m>> [CORTEX] Igniting Epistemic Reasoning Session\x1b[0m".to_string());

        // Mint the epistemic session first so its session_id is
        // available to the episode-scoped recall gate below. The
        // session is not moved or borrowed until after the recall
        // completes.
        let mut session = EpistemicSession::new(mission);
        let (world_context, critic_context) =
            self.prepare_ignition_contexts(mission, &mut session, ancestor_evidence).await;

        self.initialize_hypotheses(&mut session, mission, &world_context).await?;

        let mut state = CortexState::Strategize;
        let mut turn = 0;
        let mut shift_rx = self.dist.file_shift_tx.subscribe();

        loop {
            turn += 1;
            self.log(format!(
                "\n\x1b[1;33m>> [CORTEX] Cognitive Turn {} / {}\x1b[0m",
                turn, session.budget.max_turns
            ));

            self.drain_external_code_shifts(&mut session, &mut shift_rx);

            if let Some(outcome) = self.check_pre_turn_termination(&mut session, turn, &state).await
            {
                return Ok(outcome);
            }

            state = match state {
                CortexState::Strategize => {
                    self.handle_strategize(turn, &mut session, mission, &world_context).await?
                }
                CortexState::Critique { actions, proposal, belief } => {
                    self.handle_critic(
                        turn,
                        &mut session,
                        mission,
                        &critic_context,
                        CriticInput { actions, proposal, belief },
                    )
                    .await?
                }
                CortexState::Execute { actions, proposal, belief } => {
                    self.handle_execute(&mut session, actions, proposal, belief).await?
                }
                CortexState::Evaluate {
                    evidence,
                    executed_action,
                    belief,
                    is_halt_action,
                    mutation_path,
                    typed_evidence,
                } => {
                    self.handle_evaluate(
                        &mut session,
                        mission,
                        EvaluationInput {
                            evidence,
                            executed_action,
                            belief,
                            is_halt_action,
                            mutation_path,
                            typed_evidence,
                        },
                    )
                    .await?
                }
                CortexState::Complete { belief, evidence } => {
                    return Ok(CortexOutcome::CompletionProposed { belief, evidence });
                }
                CortexState::Fail { belief, .. } => {
                    return Ok(self.handle_fail_state(&mut session, belief));
                }
            };
        }
    }

    async fn prepare_ignition_contexts(
        &self,
        mission: &str,
        session: &mut EpistemicSession,
        ancestor_evidence: Option<&str>,
    ) -> (String, String) {
        let session_episode = EpisodeContext {
            session_id: Some(session.session_id.to_string()),
            plan_id: self.episode.plan_id.clone(),
            task_id: self.episode.task_id.clone(),
            mission_id: self.episode.mission_id.clone(),
        };

        let stage_start = std::time::Instant::now();
        let mut context_chunks = self.world_model.semantic_query(mission).await;
        self.log(format!(
            "[TIMING] WORLD_MODEL semantic_query={}ms",
            stage_start.elapsed().as_millis()
        ));

        let stage_start = std::time::Instant::now();
        context_chunks.push(Self::resolve_workspace_paths().await);
        self.log(format!(
            "[TIMING] WORKSPACE_PATHS cargo_metadata={}ms",
            stage_start.elapsed().as_millis()
        ));

        if let Some(memory_context) =
            self.recall_advisory_experience(mission, &session_episode).await
        {
            context_chunks.push(memory_context);
        }

        if let Some(evidence) = ancestor_evidence {
            if !evidence.trim().is_empty() {
                let (clean_anc, _) = inherit_physical_evidence(evidence.trim());
                if !clean_anc.trim().is_empty() {
                    context_chunks.push(format!("\n[ANCESTOR NODE EVIDENCE]\n{}", clean_anc));
                }
            }
        }
        let world_context =
            crate::cortical::util::compress_context(&context_chunks.join("\n"), 6000);
        let critic_context =
            crate::cortical::util::compress_context(&context_without_recall(&context_chunks), 6000);

        if let Some(evidence) = ancestor_evidence {
            self.inherit_ancestor_lineage(session, mission, evidence);
        }

        (world_context, critic_context)
    }

    async fn recall_advisory_experience(
        &self,
        mission: &str,
        session_episode: &EpisodeContext,
    ) -> Option<String> {
        // ============================================================
        // V5 FUSION: AUTOMATIC EXPERIENCE RECALL
        // ============================================================
        //
        // Prior verified experience is supplied to reasoning as ADVISORY
        // context. It cannot authorize completion or bypass verification.
        let stage_start = std::time::Instant::now();
        self.log("[TIMING] MEMORY_RECALL start".to_string());

        match nexus_substrate::vector_bridge::get_embedding(&self.api_key, mission).await {
            Ok(query_embedding) => {
                // two_tier_recall: first try same-mission memories,
                // then fall back to cross-episode (all prior experiences)
                let recall_result = match self
                    .memory
                    .recall_semantic_context_scoped(
                        &query_embedding,
                        mission,
                        6,
                        RecallScope::CurrentMission,
                        session_episode,
                        nexus_substrate::taint::FlowPolicy::INTERNAL_SINK,
                    )
                    .await
                {
                    Ok(r) if !r.memories.is_empty() => Ok(r),
                    _ => {
                        self.memory
                            .recall_semantic_context_scoped(
                                &query_embedding,
                                mission,
                                6,
                                RecallScope::ExplicitCrossEpisode,
                                session_episode,
                                nexus_substrate::taint::FlowPolicy::INTERNAL_SINK,
                            )
                            .await
                    }
                };
                let recalled = match recall_result {
                    Ok(recall) if !recall.memories.is_empty() => {
                        let mut memory_context =
                            String::from("\n[RECALLED EXPERIENCE — ADVISORY ONLY]\n");

                        for memory in recall.memories {
                            memory_context
                                .push_str(&format!("- [{}] {}\n", memory.source, memory.content));
                        }

                        memory_context.push_str("[END RECALLED EXPERIENCE]\n");

                        self.log(format!(
                            "[FUSION] Recalled prior experience; relevance confidence {:.2}",
                            recall.confidence
                        ));
                        Some(memory_context)
                    }

                    Ok(_) => {
                        self.log(
                            "[FUSION] No prior experience relevant to this mission.".to_string(),
                        );
                        None
                    }

                    Err(error) => {
                        self.log(format!(
                            "[TIMING] MEMORY_RECALL failed after {}ms",
                            stage_start.elapsed().as_millis()
                        ));

                        // Memory is never a hard dependency for execution.
                        self.log(format!(
                            "[FUSION] Memory recall unavailable; continuing without recalled experience: {}",
                            error
                        ));
                        None
                    }
                };

                self.log(format!(
                    "[TIMING] MEMORY_RECALL completed in {}ms",
                    stage_start.elapsed().as_millis()
                ));
                recalled
            }

            Err(error) => {
                self.log(format!(
                    "[FUSION] Memory query embedding unavailable; continuing without recalled experience: {}",
                    error
                ));
                None
            }
        }
    }

    fn inherit_ancestor_lineage(
        &self,
        session: &mut EpistemicSession,
        mission: &str,
        evidence: &str,
    ) {
        let trimmed = evidence.trim();
        if trimmed.is_empty() {
            return;
        }
        use sha2::{Digest, Sha256};
        // Hash exactly the payload that the verifier will extract.
        let (inherited_raw, inherit_stats) = inherit_physical_evidence(trimmed);
        let (inherited, kept_blocks, pruned_blocks) = {
            let (f, k, p) = filter_claim_bound_lineage(
                inherited_raw.trim(),
                mission,
                &session.contract.conditions,
            );
            // Read-only analysis nodes that name no paths would otherwise lose
            // everything their dependencies read, and could not cite verified symbols.
            if k == 0 && p > 0 && session.contract.read_only {
                let raw = inherited_raw.as_str();
                let cut = raw.floor_char_boundary(raw.len().min(40_000));
                (raw[..cut].to_string(), k, p)
            } else {
                (f.to_string(), k, p)
            }
        };
        let inherited = inherited.trim();

        self.log(format!(
            "[FUSION] Evidence inheritance: {} blocks, {} truncated, {} dropped, claim-bound kept={} pruned={}, {} chars emitted",
            inherit_stats.total_blocks,
            inherit_stats.truncated,
            inherit_stats.dropped,
            kept_blocks,
            pruned_blocks,
            inherited.len()
        ));

        if !inherited.is_empty() {
            let digest = format!("{:x}", Sha256::digest(inherited.as_bytes()));
            session.local_evidence.push_str(&format!(
                "\n[DAG LINEAGE INHERITED EVIDENCE sha256:{}]\n{}\n[DAG LINEAGE COMPLETE sha256:{}]\n",
                digest,
                inherited,
                digest
            ));
        }
    }

    async fn initialize_hypotheses(
        &self,
        session: &mut EpistemicSession,
        mission: &str,
        world_context: &str,
    ) -> Result<()> {
        self.log("\x1b[36m>> [CORTEX] Generating competing strategies...\x1b[0m".to_string());
        session.budget.record_call();
        let sig_conds: Vec<String> =
            session.contract.conditions.iter().map(|c| format!("{:?}", c)).collect();
        let contract_sig = crate::episodic::contract_signature(&sig_conds);
        let hypotheses = EpistemicEngine::generate_hypotheses_with_signature(
            &self.client,
            &self.api_key,
            mission,
            world_context,
            &contract_sig,
        )
        .await?;
        // FILTER: drop hypotheses that re-read files already fully read
        // in this node's evidence. The strategist should explore NEW files.
        let mut hypotheses: Vec<String> = hypotheses
            .into_iter()
            .filter(|h| {
                if let Some(path) = h.strip_prefix("read_file:") {
                    let already_read = read_is_fresh(&session.local_evidence, path.trim());
                    if already_read {
                        self.log(format!("\x1b[90m  -> Skipped already-read: {}\x1b[0m", h));
                        return false;
                    }
                }
                true
            })
            .collect();

        for cond in &session.contract.conditions {
            use crate::completion_engine::CompletionCondition as CC;
            let candidate = match cond {
                CC::WritePathAcquired { path } => Some(format!("write_file:{}", path.trim())),
                CC::PatchPathAcquired { kind, path, .. } if kind == "DIFF_PATCH_OK" => {
                    Some(format!("diff_patch:{}", path.trim()))
                }
                CC::CommandExecutionVerified { command }
                | CC::MathematicalExecutionVerified { command } => {
                    Some(format!("execute_command:{}", command))
                }
                CC::ExpectedFailureEvidenced => Some("execute_command".to_string()),
                CC::ReadPathAcquired { path }
                    if !read_is_fresh(&session.local_evidence, path.trim()) =>
                {
                    Some(format!("read_file:{}", path.trim()))
                }
                CC::ReadFullPathAcquired { path }
                    if !crate::coverage::CoverageLedger::file_fully_covered(
                        &session.local_evidence,
                        path.trim(),
                    ) =>
                {
                    if crate::coverage::CoverageLedger::file_has_gap(
                        &session.local_evidence,
                        path.trim(),
                    ) {
                        Some(format!("read_file_chunk:{}", path.trim()))
                    } else {
                        Some(format!("read_file:{}", path.trim()))
                    }
                }
                _ => None,
            };
            if let Some(c) = candidate {
                if !hypotheses.iter().any(|h| h == &c) {
                    hypotheses.push(c);
                }
            }
        }

        // HYPOTHESIS SELECTION DETERMINISM:
        //
        // generate_hypotheses returns its hypotheses in a deliberate
        // order (the compound READ_OK: + SEARCH_CODE_OK: block emits
        // search first, then read). Adding them all with equal belief
        // 0.5 lets select_best_hypothesis tie-break arbitrarily over
        // a UUID-keyed graph, so the turn-1 strategy can be any of the
        // equal-belief hypotheses. Give the first one a marginally
        // higher initial belief so the intended order is authoritative.
        //
        // Confirmed root cause of the task_failed_source_retention
        // abort at 8/12: search_code:rollback was generated first but
        // read_file was selected for turn 1, and every subsequent
        // search_code proposal was rejected as a STRATEGY VIOLATION.
        // The node exhausted its turns without ever executing the
        // action required by its mandatory SEARCH_CODE_OK criterion.
        //
        // Belief is only the initial tiebreak; subsequent evidence
        // updates move the hypotheses freely.
        for (index, h) in hypotheses.into_iter().enumerate() {
            let initial_belief = if index == 0 { 0.51 } else { 0.5 };
            let hid = session.graph.add_node(NodeKind::Hypothesis, &h, initial_belief, 100);
            if session.best_hypothesis_id.is_none() {
                session.best_hypothesis_id = Some(hid);
            }
            self.log(format!("\x1b[90m  -> Strategy: {}\x1b[0m", h));
        }

        self.log(format!(
            "\x1b[90m  -> Contract: read_only={} mutation={} artifacts={:?}\n  -> Conditions: {:?}\x1b[0m",
            session.contract.read_only,
            session.contract.is_mutation_task,
            session.contract
                .required_artifact_paths
                .iter()
                .map(|a| &a.path)
                .collect::<Vec<_>>(),
            session.contract.conditions,
        ));
        Ok(())
    }

    fn drain_external_code_shifts(
        &self,
        session: &mut EpistemicSession,
        shift_rx: &mut broadcast::Receiver<crate::distributed_scheduler::FileShiftEvent>,
    ) {
        // Active code-shift listener
        while let Ok(event) = shift_rx.try_recv() {
            // Ignore code shifts caused by actions performed within this session
            // BUG-17: keys are opaque hashes, so substring-matching
            // them never matched hash-keyed variants (ReadFile/
            // WriteFile/DiffPatch/...). Use the canonical predicate
            // against the stored actions instead.
            if session
                .executed_action_log
                .iter()
                .any(|a| crate::cortical::action_identity::action_touches_path(a, &event.path))
            {
                continue;
            }
            self.log(format!(
                "\x1b[1;33m>> [CODE-SHIFT] Concurrent mutation detected on `{}` via {}. Invalidating session cache.\x1b[0m",
                event.path, event.modifier
            ));
            let shift_obs = format!(
                "[CODE_SHIFT_ALERT] File `{}` was just modified externally. You MUST re-read this file before proposing edits.",
                event.path
            );
            session.local_evidence.push_str(&format!("\n{}\n", shift_obs));
            if let Some(h_id) = session.best_hypothesis_id {
                session.graph.observe_contradiction(&shift_obs, h_id, 85, 0.40);
            }
        }
    }

    async fn complete_autonomous_terminal(
        &self,
        session: &EpistemicSession,
        best_node_id: uuid::Uuid,
        current_belief: f32,
    ) -> CortexOutcome {
        self.log(
            "\x1b[1;36m>> [CORTEX TERMINAL] Physical success contract already satisfied. No additional cognitive turn required.\x1b[0m"
                .to_string(),
        );

        // Journal the terminal-gate completion so replay can reconstruct
        // completions that never reached handle_evaluate. The action_type
        // marker distinguishes this from evaluator-judged turns; eval_modifier
        // is 0.0 because no LLM judgment occurred.
        crate::journal::append_global(crate::journal::TurnRecord {
            node_id: format!("{:?}", best_node_id),
            turn: 0,
            strategy: session.graph.content_of(best_node_id).to_string(),
            action_type: "terminal_gate".into(),
            evidence_hash: crate::journal::hash_bytes(session.local_evidence.as_bytes()),
            evidence_len: session.local_evidence.len(),
            belief_before: current_belief,
            belief_after: current_belief.max(0.95),
            eval_modifier: 0.0,
            unmet_before: Vec::new(),
            unmet_after: Vec::new(),
            provider: None,
            latency_ms: None,
            prev_hash: String::new(),
            record_hash: String::new(),
        });

        let strat_label = crate::episodic::canonical_strategy_label(
            &session.graph.content_of(best_node_id),
            &session.local_evidence,
        );
        if !strat_label.is_empty() {
            let conds: Vec<String> =
                session.contract.conditions.iter().map(|c| format!("{:?}", c)).collect();
            crate::episodic::record_outcome_with_signature(
                &self.client,
                "http://127.0.0.1:9380/v1/embeddings",
                &session.contract.objective,
                &conds,
                &strat_label,
                crate::episodic::EpisodeOutcome::Completed,
                &format!("{:?}", best_node_id),
            )
            .await;
        }
        CortexOutcome::CompletionProposed {
            belief: current_belief.max(0.95),
            evidence: session.collect_evidence(best_node_id),
        }
    }

    async fn check_pre_turn_termination(
        &self,
        session: &mut EpistemicSession,
        turn: u32,
        state: &CortexState,
    ) -> Option<CortexOutcome> {
        if let Some(best_node) = session.graph.select_best_hypothesis().cloned() {
            let current_belief = best_node.belief_score;

            // Deterministic physical evidence is authoritative.
            // Check the completion contract before allowing the cognitive
            // budget guard to terminate an already-completed subgoal.
            let term_gate = TerminalGate::evaluate(session, current_belief);

            if term_gate.contract_satisfied && !term_gate.compile_remediation_resolved {
                self.log(
                    "\x1b[1;33m>> [CORTEX] Contract satisfied by static evidence, but an unresolved compile failure is active. Continuing remediation.\x1b[0m"
                        .to_string(),
                );
            }

            if term_gate.is_autonomous_completion_satisfied() {
                return Some(
                    self.complete_autonomous_terminal(session, best_node.id, current_belief).await,
                );
            }

            if session.budget.is_exhausted(turn) && !matches!(state, CortexState::Execute { .. }) {
                let active_pytest_repair =
                    crate::cortical_loop::strategize::unresolved_pytest_conformance_failure(
                        &session.local_evidence,
                    ) && crate::evidence_ledger::EvidenceLedger::from_evidence(
                        &session.local_evidence,
                    )
                    .events()
                    .iter()
                    .any(|ev| {
                        matches!(
                            ev,
                            crate::evidence_ledger::EvidenceEvent::PatchOk {
                                kind: crate::evidence_ledger::PatchKind::PatchFunction,
                                ..
                            }
                        )
                    }) && turn < 60;
                if (current_belief >= 0.80 || active_pytest_repair)
                    && session.consecutive_mutation_vetoes < 2
                    && turn < 160
                {
                    self.log(format!("\x1b[1;35m>> [COGNITIVE MOMENTUM] Call limit reached with high belief ({:.2}). Extending budget.\x1b[0m", current_belief));
                    session.budget.max_turns += 15;
                    session.budget.max_model_calls += 45;
                } else {
                    self.log("\x1b[1;31m>> [SUBGOAL_BUDGET_EXHAUSTED] Cognitive call limit reached. Node finalized.\x1b[0m".to_string());
                    if !session.compile_remediation.is_active()
                        && session.active_mutation_paths.is_empty()
                        && only_pass_count_rejected(&session.local_evidence)
                        && Self::evidence_satisfies_contract(session)
                    {
                        self.log(">> [CORTEX TERMINAL] Contract satisfied; only the halt's pass count was rejected. Node complete.".to_string());
                        return Some(CortexOutcome::CompletionProposed {
                            belief: 0.95,
                            evidence: session.local_evidence.clone(),
                        });
                    }
                    if session.compile_remediation.is_active()
                        || !session.active_mutation_paths.is_empty()
                    {
                        Self::rollback_active_mutations(session);
                    }

                    self.log_turns_exhausted(session, current_belief);
                    return Some(CortexOutcome::TurnsExhausted {
                        best_belief: current_belief,
                        evidence: session.collect_evidence(best_node.id),
                    });
                }
            }
        } else if session.budget.is_exhausted(turn) {
            // No hypothesis survived belief decay (e.g. every candidate
            // strategy was falsified and dropped below the 0.15
            // selection floor), but accumulated evidence in
            // session.local_evidence is independent of hypothesis
            // survival. Check the deterministic contract directly
            // before declaring failure -- otherwise a mission whose
            // evidence already satisfies its contract (e.g. a
            // confirmed-absent inspection target) can never complete
            // once its sole hypothesis decays to death, even though
            // physical proof of completion already exists. Confirmed
            // root cause of the reflection_test.rs mission's task_1
            // stall: ReadPathAcquired was satisfied by evidence at
            // turn 3, but the hypothesis decayed below 0.15 by turn 6
            // and the node was declared failed with belief 0.0 and no
            // contract check. Belief is passed as 1.0, matching
            // condition_is_met's probing convention, so a
            // MinBeliefScore condition -- the very thing that just
            // decayed to death -- cannot circularly block this check.
            if Self::evidence_satisfies_contract(session)
                && !crate::evidence_ledger::EvidenceLedger::from_evidence(&session.local_evidence)
                    .events()
                    .iter()
                    .any(|ev| {
                        matches!(
                            ev,
                            crate::evidence_ledger::EvidenceEvent::Signal {
                                signal: crate::evidence_ledger::ControlSignal::EpistemicEscalationFailed,
                                ..
                            }
                        )
                    })
            {
                self.log(
                    "\x1b[1;36m>> [CORTEX TERMINAL] No hypothesis survived, but accumulated physical evidence already satisfies the contract. Node complete.\x1b[0m"
                        .to_string(),
                );
                return Some(CortexOutcome::CompletionProposed {
                    belief: 0.95,
                    evidence: session.local_evidence.clone(),
                });
            }

            if session.compile_remediation.is_active()
                || !session.active_mutation_paths.is_empty()
            {
                Self::rollback_active_mutations(session);
            }

            return Some(CortexOutcome::TurnsExhausted {
                best_belief: 0.0,
                evidence: "No viable hypotheses left.".to_string(),
            });
        }
        None
    }

    fn handle_fail_state(&self, session: &mut EpistemicSession, belief: f32) -> CortexOutcome {
        // A successful rollback deletes or restores the mutated
        // files, so evidence recorded for those mutations (e.g.
        // [WRITE_OK]) no longer describes the disk. It must not
        // be used to declare the node complete.
        let mut reverted_mutations = false;
        let expects_failure = crate::cortical::contract_advance::has_expected_failure_intent(
            &session.contract.conditions,
            &session.contract.objective,
        );
        if (session.compile_remediation.is_active()
            || !session.active_mutation_paths.is_empty())
            && !expects_failure
        {
            // Read before the call: a successful rollback clears it.
            let had_paths = !session.active_mutation_paths.is_empty();
            let rollback_ok = Self::rollback_active_mutations(session);
            reverted_mutations = had_paths && rollback_ok;
            if reverted_mutations {
                self.log(
                    "\x1b[1;33m>> [CORTEX] Fail branch reverted active mutations; accumulated evidence for them is stale and cannot satisfy the contract.\x1b[0m"
                        .to_string(),
                );
            }
        }

        // handle_strategize's own no-hypothesis branch routes
        // here directly with an unconditional return, bypassing
        // the equivalent contract check at the top of this loop
        // (which only fires when the budget is already
        // exhausted before dispatch). Fail is reached the turn
        // immediately AFTER the sole hypothesis decays below
        // the 0.15 selection floor, regardless of remaining
        // budget, so the same evidence-based check must be
        // repeated here. Confirmed root cause of the
        // reflection_test.rs mission's task_1 stall persisting
        // even after the top-of-loop fix: Strategize -> Fail ->
        // TurnsExhausted happens entirely inside this match
        // block and never revisits the top-of-loop guard.
        if Self::evidence_satisfies_contract(session)
            && !reverted_mutations
            && !crate::evidence_ledger::EvidenceLedger::from_evidence(&session.local_evidence)
                .events()
                .iter()
                .any(|ev| {
                    matches!(
                        ev,
                        crate::evidence_ledger::EvidenceEvent::Signal {
                            signal:
                                crate::evidence_ledger::ControlSignal::EpistemicEscalationFailed,
                            ..
                        }
                    )
                })
        {
            self.log(
                "\x1b[1;36m>> [CORTEX TERMINAL] No hypothesis survived, but accumulated physical evidence already satisfies the contract. Node complete.\x1b[0m"
                    .to_string(),
            );
            return CortexOutcome::CompletionProposed {
                belief: belief.max(0.95),
                evidence: session.local_evidence.clone(),
            };
        }

        // Always return the full accumulated evidence. A bare
        // diagnostic string (e.g. "No viable hypotheses left.")
        // is not evidence for any completion condition, and
        // passing it up to the DAG verifier causes every
        // criterion to fail even when the physical work was
        // actually completed successfully.
        self.log_turns_exhausted(session, belief);
        CortexOutcome::TurnsExhausted {
            best_belief: belief,
            evidence: session.local_evidence.clone(),
        }
    }
}

/// True when the latest rejection is only a pass-count mismatch against a real test run.
pub(crate) fn only_pass_count_rejected(evidence: &str) -> bool {
    use crate::evidence_markers::tag;
    evidence
        .lines()
        .rev()
        .find(|l| l.starts_with(tag::HALT_REJECTED_PREFIX) || l.starts_with(tag::CRITIC_VETO))
        .and_then(|l| l.strip_prefix(tag::HALT_REJECTED_SUMMARY_MISMATCH))
        .is_some_and(|r| {
            r.starts_with(" claimed ")
                && (r.contains("command output shows [")
                    || r.contains("did not appear in command output"))
        })
}
