use anyhow::Result;
use nexus_substrate::episode::{EpisodeContext, RecallScope};
use reqwest::Client;
use std::fs;
use std::io::Write;
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex};

use crate::action_gate::ActionGate;
use crate::agent_protocol::AgentAction;
use crate::anti_loop::{score_search_relevance, should_raise_belief};
use crate::cognition::epistemic_session::EpistemicSession;
use crate::cognition_graph::{EdgeRelation, NodeKind};
use crate::contract_status::{ContractEvaluator, ContractStatus};
use crate::cortical::capability::capability_for;
use crate::cortical::compiler_reconciler::CompilerVerificationOutcome;
use crate::cortical::critic_filter::AntiLoopOutcome;
use crate::cortical::prompt_builder::build_enhanced_mission;
use crate::cortical::python_conformance::{python_conformance_defects, python_syntax_error};
use crate::cortical::terminal_gate::TerminalGate;
use crate::distributed_scheduler::DistributedScheduler;
use crate::epistemic_engine::EpistemicEngine;
use crate::executor::RoboticExecutor;
use crate::intent_contract::IntentContract;
use crate::memory_cortex::MemoryCortex;
use crate::motor_cortex::MotorCortex;
use crate::policy::Capability;
use crate::shared_state::VmoState;
use crate::world_model::WorldModel;

mod critic;
mod evaluate;
mod evaluate_calibration;
mod evaluate_halt;
mod execute;
mod parse_recovery;
mod phase_transition;
mod preflight;
mod recovery_gates;
pub(crate) mod strategize;
mod write_gate;

/// Recalled experience describes past runs, not current files.
fn context_without_recall(chunks: &[String]) -> String {
    chunks
        .iter()
        .filter(|c| !c.starts_with("\n[RECALLED EXPERIENCE"))
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod recall_filter_tests {
    #[test]
    fn recall_filter() {
        let chunks = vec![
            "workspace".to_string(),
            "\n[RECALLED EXPERIENCE — ADVISORY ONLY]\n{\"retries\": 5}\n".to_string(),
            "\n[ANCESTOR NODE EVIDENCE]\nok".to_string(),
        ];
        let out = super::context_without_recall(&chunks);
        assert!(!out.contains("retries"));
        assert!(out.contains("workspace") && out.contains("ANCESTOR"));
    }
}

#[cfg(test)]
mod incident_regressions;

#[derive(Debug)]
pub enum CortexOutcome {
    CompletionProposed { belief: f32, evidence: String },
    TurnsExhausted { best_belief: f32, evidence: String },
}

struct CriticInput {
    actions: Vec<AgentAction>,
    proposal: String,
    belief: f32,
}

struct EvaluationInput {
    evidence: String,
    executed_action: String,
    belief: f32,
    is_halt_action: bool,
    mutation_path: Option<String>,
    typed_evidence: Vec<crate::evidence_adapter::TypedEvidenceRecord>,
}

enum CortexState {
    Strategize,
    Critique {
        actions: Vec<AgentAction>,
        proposal: String,
        belief: f32,
    },
    Execute {
        actions: Vec<AgentAction>,
        proposal: String,
        belief: f32,
    },
    Evaluate {
        evidence: String,
        executed_action: String,
        belief: f32,
        is_halt_action: bool,
        mutation_path: Option<String>,
        typed_evidence: Vec<crate::evidence_adapter::TypedEvidenceRecord>,
    },
    Complete {
        belief: f32,
        evidence: String,
    },
    Fail {
        belief: f32,
    },
}

pub struct CorticalLoop {
    client: Client,
    api_key: String,
    world_model: Arc<WorldModel>,
    memory: Arc<MemoryCortex>,
    vmo_state: Arc<Mutex<VmoState>>,
    dist: Arc<DistributedScheduler>,
    tx: broadcast::Sender<String>,
    action_gate: ActionGate,
    /// Episode context for memory provenance and automatic recall
    /// scoping. Defaults to all-None ("episode unknown"), which
    /// makes automatic recall return zero results. Set by the
    /// caller (task_manager.rs) before ignite.
    episode: EpisodeContext,
}

impl CorticalLoop {
    /// Revert the active mutation set without losing remediation state when
    /// any individual checkout fails. A failed revert means the source may
    /// still be broken, so the compile-remediation episode must remain active.
    fn rollback_active_mutations(session: &mut EpistemicSession) -> bool {
        let mut all_succeeded = true;

        for path in &session.active_mutation_paths {
            let res = crate::revert::revert_mutation_path(path);
            let ok = res.is_ok();
            if !ok {
                all_succeeded = false;
            }
            let label = if ok { "revert:active_ok" } else { "revert:active_failed" };
            let detail = match &res {
                Ok(()) => format!("reverted {path}"),
                Err(e) => format!("revert failed for {path}: {e}"),
            };
            if let crate::journal::PersistState::Failed(err) =
                crate::journal::try_append_global_state(crate::journal::audit_event_record(
                    "cortical_loop",
                    label,
                    "rollback_active_mutations",
                    path,
                    0.0,
                    &detail,
                ))
            {
                session
                    .local_evidence
                    .push_str(&format!("[JOURNAL_PERSIST_FAILED] {}: {}\n", label, err));
            }
        }

        if all_succeeded {
            session.compile_remediation.reset();
            session.active_mutation_paths.clear();
        } else {
            session.local_evidence.push_str(
                "[COMPILE_REVERT_FAILED] One or more active-mutation reverts failed. \
                 Source may still be broken; compile remediation remains active.\n",
            );
        }

        all_succeeded
    }

    pub fn new(
        api_key: String,
        world_model: Arc<WorldModel>,
        memory: Arc<MemoryCortex>,
        vmo_state: Arc<Mutex<VmoState>>,
        dist: Arc<DistributedScheduler>,
        tx: broadcast::Sender<String>,
    ) -> Self {
        Self {
            client: Client::new(),
            api_key,
            world_model,
            memory,
            vmo_state,
            dist,
            tx,
            action_gate: ActionGate::with_capabilities(vec![
                Capability::ReadSubstrate,
                Capability::WriteSubstrate,
                Capability::HaltCognition,
                Capability::ExecuteSystemCall,
            ]),
            episode: EpisodeContext::default(),
        }
    }

    /// Set the episode context for this loop. Automatic recall first
    /// tries `RecallScope::CurrentMission` (same plan_id), then falls
    /// back to `RecallScope::ExplicitCrossEpisode` to leverage prior
    /// mission experience. The session_id is minted inside
    /// ignite_with_evidence and recorded on every memory this loop
    /// writes.
    pub fn set_episode(&mut self, episode: EpisodeContext) {
        self.episode = episode;
    }

    pub(crate) fn log(&self, msg: String) {
        let _ = self.tx.send(
            serde_json::json!({"type": "NEURAL_STREAM", "payload": format!("{}\n", msg)})
                .to_string(),
        );
    }

    fn dump_debug(&self, turn: u32, phase: &str, payload: &str) {
        let dir = ".nexus_debug";
        let _ = fs::create_dir_all(dir);
        let filepath = format!("{}/turn_{}_{}.txt", dir, turn, phase);
        if let Ok(mut file) = fs::File::create(&filepath) {
            let _ = file.write_all(payload.as_bytes());
        }
    }

    async fn resolve_workspace_paths() -> String {
        match tokio::process::Command::new("cargo")
            .args(["metadata", "--no-deps", "--format-version=1"])
            .output()
            .await
        {
            Ok(output) if output.status.success() => {
                match serde_json::from_slice::<serde_json::Value>(&output.stdout) {
                    Ok(meta) => {
                        let workspace_root = meta
                            .get("workspace_root")
                            .and_then(|v| v.as_str())
                            .unwrap_or("<unresolved>");
                        let target_dir = meta
                            .get("target_directory")
                            .and_then(|v| v.as_str())
                            .unwrap_or("<unresolved>");
                        format!("WORKSPACE FACTS: workspace_root={workspace_root} | target_dir={target_dir}.")
                    }
                    Err(e) => format!("WORKSPACE FACTS: cargo metadata parse failed ({e})."),
                }
            }
            Ok(output) => {
                format!("WORKSPACE FACTS: cargo metadata exited non-zero ({}).", output.status)
            }
            Err(e) => format!("WORKSPACE FACTS: cargo metadata failed to run ({e})."),
        }
    }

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
                        &session_episode,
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
                                &session_episode,
                                nexus_substrate::taint::FlowPolicy::INTERNAL_SINK,
                            )
                            .await
                    }
                };
                match recall_result {
                    Ok(recall) if !recall.memories.is_empty() => {
                        let mut memory_context =
                            String::from("\n[RECALLED EXPERIENCE — ADVISORY ONLY]\n");

                        for memory in recall.memories {
                            memory_context
                                .push_str(&format!("- [{}] {}\n", memory.source, memory.content));
                        }

                        memory_context.push_str("[END RECALLED EXPERIENCE]\n");

                        context_chunks.push(memory_context);

                        self.log(format!(
                            "[FUSION] Recalled prior experience; relevance confidence {:.2}",
                            recall.confidence
                        ));
                    }

                    Ok(_) => {
                        self.log(
                            "[FUSION] No prior experience relevant to this mission.".to_string(),
                        );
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
                    }
                }

                self.log(format!(
                    "[TIMING] MEMORY_RECALL completed in {}ms",
                    stage_start.elapsed().as_millis()
                ));
            }

            Err(error) => {
                self.log(format!(
                    "[FUSION] Memory query embedding unavailable; continuing without recalled experience: {}",
                    error
                ));
            }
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
        let critic_context = crate::cortical::util::compress_context(
            &context_without_recall(&context_chunks),
            6000,
        );

        if let Some(evidence) = ancestor_evidence {
            if !evidence.trim().is_empty() {
                use sha2::{Digest, Sha256};
                let trimmed = evidence.trim();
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
                        {
                            let raw = inherited_raw.as_str();
                            let cut = raw.floor_char_boundary(raw.len().min(40_000));
                            (raw[..cut].to_string(), k, p)
                        }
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
        }

        self.log("\x1b[36m>> [CORTEX] Generating competing strategies...\x1b[0m".to_string());
        session.budget.record_call();
        let sig_conds: Vec<String> =
            session.contract.conditions.iter().map(|c| format!("{:?}", c)).collect();
        let contract_sig = crate::episodic::contract_signature(&sig_conds);
        let hypotheses = EpistemicEngine::generate_hypotheses_with_signature(
            &self.client,
            &self.api_key,
            mission,
            &world_context,
            &contract_sig,
        )
        .await?;
        // FILTER: drop hypotheses that re-read files already fully read
        // in this node's evidence. The strategist should explore NEW files.
        let hypotheses: Vec<String> = hypotheses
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

        let mut state = CortexState::Strategize;
        let mut turn = 0;
        let mut shift_rx = self.dist.file_shift_tx.subscribe();

        loop {
            turn += 1;
            self.log(format!(
                "\n\x1b[1;33m>> [CORTEX] Cognitive Turn {} / {}\x1b[0m",
                turn, session.budget.max_turns
            ));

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

            if let Some(best_node) = session.graph.select_best_hypothesis().cloned() {
                let current_belief = best_node.belief_score;

                // Deterministic physical evidence is authoritative.
                // Check the completion contract before allowing the cognitive
                // budget guard to terminate an already-completed subgoal.
                let term_gate = TerminalGate::evaluate(&session, current_belief);

                if term_gate.contract_satisfied && !term_gate.compile_remediation_resolved {
                    self.log(
                        "\x1b[1;33m>> [CORTEX] Contract satisfied by static evidence, but an unresolved compile failure is active. Continuing remediation.\x1b[0m"
                            .to_string(),
                    );
                }

                if term_gate.is_autonomous_completion_satisfied() {
                    self.log(
                        "\x1b[1;36m>> [CORTEX TERMINAL] Physical success contract already satisfied. No additional cognitive turn required.\x1b[0m"
                            .to_string(),
                    );

                    // Journal the terminal-gate completion so replay can reconstruct
                    // completions that never reached handle_evaluate. The action_type
                    // marker distinguishes this from evaluator-judged turns; eval_modifier
                    // is 0.0 because no LLM judgment occurred.
                    crate::journal::append_global(crate::journal::TurnRecord {
                        node_id: format!("{:?}", best_node.id),
                        turn: 0,
                        strategy: session.graph.content_of(best_node.id).to_string(),
                        action_type: "terminal_gate".into(),
                        evidence_hash: crate::journal::hash_bytes(
                            session.local_evidence.as_bytes(),
                        ),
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
                        &session.graph.content_of(best_node.id),
                        &session.local_evidence,
                    );
                    if !strat_label.is_empty() {
                        let conds: Vec<String> = session
                            .contract
                            .conditions
                            .iter()
                            .map(|c| format!("{:?}", c))
                            .collect();
                        crate::episodic::record_outcome_with_signature(
                            &self.client,
                            "http://127.0.0.1:9380/v1/embeddings",
                            &session.contract.objective,
                            &conds,
                            &strat_label,
                            crate::episodic::EpisodeOutcome::Completed,
                            &format!("{:?}", best_node.id),
                        )
                        .await;
                    }
                    return Ok(CortexOutcome::CompletionProposed {
                        belief: current_belief.max(0.95),
                        evidence: session.collect_evidence(best_node.id),
                    });
                }

                if session.budget.is_exhausted(turn)
                    && !matches!(state, CortexState::Execute { .. })
                {
                    let active_pytest_repair =
                        crate::cortical_loop::strategize::unresolved_pytest_conformance_failure(
                            &session.local_evidence,
                        ) && session.local_evidence.contains("[PATCH_FUNCTION_OK]")
                            && turn < 60;
                    if (current_belief >= 0.80 || active_pytest_repair)
                        && session.consecutive_mutation_vetoes < 2
                        && turn < 160
                    {
                        self.log(format!("\x1b[1;35m>> [COGNITIVE MOMENTUM] Call limit reached with high belief ({:.2}). Extending budget.\x1b[0m", current_belief));
                        session.budget.max_turns += 15;
                        session.budget.max_model_calls += 45;
                    } else {
                        self.log("\x1b[1;31m>> [SUBGOAL_BUDGET_EXHAUSTED] Cognitive call limit reached. Node finalized.\x1b[0m".to_string());
                        if session.compile_remediation.is_active() {
                            Self::rollback_active_mutations(&mut session);
                        }

                        self.log_turns_exhausted(&session, current_belief);
                        return Ok(CortexOutcome::TurnsExhausted {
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
                if Self::evidence_satisfies_contract(&session)
                    && !session.local_evidence.contains("[EPISTEMIC_ESCALATION_FAILED]")
                {
                    self.log(
                        "\x1b[1;36m>> [CORTEX TERMINAL] No hypothesis survived, but accumulated physical evidence already satisfies the contract. Node complete.\x1b[0m"
                            .to_string(),
                    );
                    return Ok(CortexOutcome::CompletionProposed {
                        belief: 0.95,
                        evidence: session.local_evidence.clone(),
                    });
                }

                if session.compile_remediation.is_active() {
                    Self::rollback_active_mutations(&mut session);
                }

                return Ok(CortexOutcome::TurnsExhausted {
                    best_belief: 0.0,
                    evidence: "No viable hypotheses left.".to_string(),
                });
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
                    return Ok(CortexOutcome::CompletionProposed { belief, evidence })
                }
                CortexState::Fail { belief, .. } => {
                    // A successful rollback deletes or restores the mutated
                    // files, so evidence recorded for those mutations (e.g.
                    // [WRITE_OK]) no longer describes the disk. It must not
                    // be used to declare the node complete.
                    let mut reverted_mutations = false;
                    let expects_failure = crate::cortical::contract_advance::
                        has_expected_failure_intent(
                            &session.contract.conditions,
                            &session.contract.objective,
                        );
                    if session.compile_remediation.is_active() && !expects_failure {
                        // Read before the call: a successful rollback clears it.
                        let had_paths = !session.active_mutation_paths.is_empty();
                        let rollback_ok = Self::rollback_active_mutations(&mut session);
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
                    if Self::evidence_satisfies_contract(&session)
                        && !reverted_mutations
                        && !session.local_evidence.contains("[EPISTEMIC_ESCALATION_FAILED]")
                    {
                        self.log(
                            "\x1b[1;36m>> [CORTEX TERMINAL] No hypothesis survived, but accumulated physical evidence already satisfies the contract. Node complete.\x1b[0m"
                                .to_string(),
                        );
                        return Ok(CortexOutcome::CompletionProposed {
                            belief: belief.max(0.95),
                            evidence: session.local_evidence.clone(),
                        });
                    }

                    // Always return the full accumulated evidence. A bare
                    // diagnostic string (e.g. "No viable hypotheses left.")
                    // is not evidence for any completion condition, and
                    // passing it up to the DAG verifier causes every
                    // criterion to fail even when the physical work was
                    // actually completed successfully.
                    self.log_turns_exhausted(&session, belief);
                    return Ok(CortexOutcome::TurnsExhausted {
                        best_belief: belief,
                        evidence: session.local_evidence.clone(),
                    });
                }
            };
        }
    }

    /// True when accumulated physical evidence already satisfies the
    /// deterministic contract and no semantic verification is required.
    /// Belief is probed at 1.0 so a decayed MinBeliefScore cannot circularly
    /// block the check.
    fn evidence_satisfies_contract(session: &EpistemicSession) -> bool {
        TerminalGate::is_evidence_halt_ready(session)
    }

    fn log_turns_exhausted(&self, session: &EpistemicSession, belief: f32) {
        let g = TerminalGate::evaluate(session, belief);
        self.log(format!(
            "\x1b[1;35m>> [CORTEX DIAG] TurnsExhausted: contract_satisfied={} compile_resolved={} semantic_required={} belief={:.2} evidence_bytes={}\x1b[0m",
            g.contract_satisfied,
            g.compile_remediation_resolved,
            crate::completion_engine::requires_semantic_verification(&session.contract.objective),
            belief,
            session.local_evidence.len()
        ));
    }

    /// The write phase may be entered only when a declared artifact is
    /// outstanding, reconnaissance is complete, and the mission is not
    /// read-only. The `!contract.read_only` term is currently redundant
    /// with artifact suppression in `infer_contract`, but keeping it
    /// explicit makes the invariant self-documenting: a read-only
    /// mission never enters the write phase, regardless of how artifact
    /// extraction behaves in the future.
    pub(crate) fn write_phase_ready(
        contract: &crate::completion_engine::SubgoalContract,
        unwritten_targets: &[String],
        recon_ready: bool,
    ) -> bool {
        if unwritten_targets.is_empty() || !recon_ready {
            return false;
        }
        if !contract.read_only {
            return true;
        }
        // FOREVER FIX: under read_only, only non-.rs report artifacts can
        // enter the write phase. A .rs write under read_only is a contract
        // violation and must not reach execute.rs. A .md/.txt/.json report
        // is the audit deliverable and must.
        unwritten_targets.iter().all(|p| !p.trim().ends_with(".rs"))
    }
}

/// Classification of a single `PatchFunction` action against the on-disk
/// source.
///
/// Pure: no logging, no session mutation, no file writes.
///
/// This is the canonical definition of what "mutation vs idempotent" means
/// for a `PatchFunction`. The inline classification block inside the Critic
/// path performs the same computation; the intent is that any future refactor
/// routes through this function so the semantics live in one place.
///
pub(crate) use crate::cortical::patch_classification::{classify_patch_action, PatchClass};

#[cfg(test)]
#[path = "cortical/loop_tests.rs"]
mod tests;

/// Keep physical-evidence blocks (marker line AND the body that follows it);
/// drop critic/halt/recon chatter. Capped to bound prompt size.
fn inherit_physical_evidence(evidence: &str) -> (String, InheritStats) {
    // Includes the real executor patch markers. The old list carried
    // "[PATCH_OK]" -- a marker the executor never emits -- so
    // [PATCH_FUNCTION_OK], [PATCH_IDEMPOTENT_OK], and [DIFF_PATCH_OK]
    // were silently filtered out of inherited lineage evidence.
    // [WRITE_NOOP] is included for symmetry with [WRITE_OK]: both
    // prove the requested end-state exists on disk.
    use crate::evidence_markers::LINEAGE_KEEP_TAGS as KEEP;
    // Uppercase-only bracket tags are harness markers; "[dependencies]" etc. are file content.
    fn is_marker(t: &str) -> bool {
        t.starts_with('[')
            && t.find(']').is_some_and(|i| {
                i >= 4
                    && t[1..i].chars().all(|c| {
                        c.is_ascii_uppercase()
                            || c.is_ascii_digit()
                            || matches!(c, '_' | ' ' | '-' | ':')
                    })
            })
    }
    // Group lines into blocks: [marker_line, body_lines...].
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    let mut cur: Option<Vec<&str>> = None;
    for line in evidence.lines() {
        let t = line.trim_start();
        if KEEP.iter().any(|p| t.starts_with(p)) {
            if let Some(b) = cur.take() {
                blocks.push(b);
            }
            cur = Some(vec![line]);
        } else if !t.starts_with("[CMD_HASH]") && is_marker(t) {
            if let Some(b) = cur.take() {
                blocks.push(b);
            }
        } else if let Some(b) = cur.as_mut() {
            b.push(line);
        }
    }
    if let Some(b) = cur.take() {
        blocks.push(b);
    }

    const PER_BLOCK_CAP: usize = 160_000;
    const AGGREGATE_CAP: usize = 1_000_000;

    // Deduplicate identical (header, body) blocks, keeping the latest occurrence
    // so repeated reads of the same chunk do not consume double context budget.
    let mut seen_blocks: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut keep_idx = vec![false; blocks.len()];
    for (idx, block) in blocks.iter().enumerate().rev() {
        if block.is_empty() {
            continue;
        }
        let sig = block.join("\n");
        if seen_blocks.insert(sig) {
            keep_idx[idx] = true;
        }
    }
    let blocks: Vec<Vec<&str>> = blocks
        .into_iter()
        .enumerate()
        .filter_map(|(idx, b)| if keep_idx[idx] { Some(b) } else { None })
        .collect();

    let mut result = String::new();
    let mut stats = InheritStats { total_blocks: blocks.len(), ..Default::default() };

    for block in &blocks {
        if block.is_empty() {
            continue;
        }
        let header = block[0];
        if result.len() + header.len() + 300 > AGGREGATE_CAP {
            result.push_str(header);
            result.push('\n');
            result.push_str(
                "[INHERITED_EVIDENCE_BODY_OMITTED]\n\
                 Body omitted (aggregate inheritance cap reached). \
                 Re-read the file directly if its content is required.\n",
            );
            stats.dropped += 1;
            continue;
        }
        result.push_str(header);
        result.push('\n');
        let mut used = 0usize;
        let mut truncated = false;
        for line in &block[1..] {
            if used + line.len() + 1 > PER_BLOCK_CAP {
                truncated = true;
                break;
            }
            result.push_str(line);
            result.push('\n');
            used += line.len() + 1;
        }
        if truncated {
            result.push_str(
                "[INHERITED_EVIDENCE_BODY_CAPPED]\n\
                 Body exceeded the per-file inheritance cap. \
                 Re-read the file directly if its full content is required.\n",
            );
            stats.truncated += 1;
        }
    }

    stats.total_chars = result.len();
    (result, stats)
}

pub(crate) fn filter_claim_bound_lineage(
    inherited: &str,
    mission: &str,
    conditions: &[crate::completion_engine::CompletionCondition],
) -> (String, usize, usize) {
    use crate::completion_engine::CompletionCondition as CC;

    if inherited.trim().is_empty() {
        return (String::new(), 0, 0);
    }

    // Scope strictly to the node-local portion (before ROOT DIRECTIVE CONTEXT / LINEAGE CONTEXT).
    let local_mission = mission
        .find("\nROOT DIRECTIVE CONTEXT:")
        .or_else(|| mission.find("\nLINEAGE CONTEXT:"))
        .map(|i| &mission[..i])
        .unwrap_or(mission);
    let local_lower = local_mission.to_ascii_lowercase();

    let mut claimed_paths: Vec<String> = Vec::new();
    let mut claimed_cmds: Vec<String> = Vec::new();
    for cond in conditions {
        match cond {
            CC::ReadPathAcquired { path }
            | CC::WritePathAcquired { path }
            | CC::PatchPathAcquired { path, .. }
            | CC::ReadFunctionMarkerAcquired { path, .. } => claimed_paths.push(path.clone()),
            CC::CommandExecutionVerified { command }
            | CC::MathematicalExecutionVerified { command } => {
                claimed_cmds.push(crate::cmd_match::normalize_cmd(command));
            }
            CC::SearchTermAcquired { term } | CC::SearchCheckedAcquired { target: term } => {
                let path_part = term.split(':').next().unwrap_or(term).trim();
                if !path_part.is_empty() {
                    claimed_paths.push(path_part.to_string());
                }
            }
            _ => {}
        }
    }

    // Mine path-like tokens from the node-local objective for INHERIT_ONLY / prose nodes.
    for tok in local_mission.split_whitespace() {
        let cleaned =
            tok.trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | ',' | '.' | ';' | ':'));
        if !cleaned.is_empty() && (cleaned.contains('/') || cleaned.contains('.')) {
            claimed_paths.push(cleaned.to_string());
        }
    }

    use crate::evidence_markers::LINEAGE_KEEP_TAGS as HEADERS;

    let mut blocks: Vec<Vec<&str>> = Vec::new();
    let mut cur: Option<Vec<&str>> = None;
    for line in inherited.lines() {
        let t = line.trim_start();
        if HEADERS.iter().any(|h| t.starts_with(h)) {
            if let Some(b) = cur.take() {
                blocks.push(b);
            }
            cur = Some(vec![line]);
        } else if let Some(b) = cur.as_mut() {
            b.push(line);
        }
    }
    if let Some(b) = cur.take() {
        blocks.push(b);
    }

    let has_write_deliverable = conditions
        .iter()
        .any(|c| matches!(c, CC::WritePathAcquired { .. } | CC::WriteMarkerAcquired));
    let has_patch_deliverable = conditions
        .iter()
        .any(|c| matches!(c, CC::PatchPathAcquired { .. } | CC::PatchMarkerAcquired));
    let write_or_patch_consumer = has_write_deliverable || has_patch_deliverable;
    let pure_synthesis_node = has_write_deliverable
        && !conditions.iter().any(|c| {
            matches!(
                c,
                CC::ReadPathAcquired { .. }
                    | CC::ReadFunctionMarkerAcquired { .. }
                    | CC::CommandExecutionVerified { .. }
                    | CC::MathematicalExecutionVerified { .. }
                    | CC::SearchTermAcquired { .. }
                    | CC::SearchCheckedAcquired { .. }
            )
        });
    let report_synthesis_node = has_write_deliverable
        && (pure_synthesis_node
            || local_lower.contains("synthesize")
            || local_lower.contains("audit")
            || local_lower.contains("report"));

    let block_overlaps = |header: &str| -> bool {
        let h = header.trim_start();
        if let Some(rest) = h.strip_prefix(crate::evidence_markers::tag::CMD_OK) {
            let cmd = rest.trim().strip_prefix("Command:").unwrap_or(rest).trim();
            let stripped_cd = crate::cmd_match::strip_workspace_cd_prefix(cmd);
            let norm = crate::cmd_match::normalize_cmd(stripped_cd);
            if norm.is_empty() {
                return false;
            }
            if claimed_cmds.iter().any(|c| *c == norm || c.contains(&norm) || norm.contains(c)) {
                return true;
            }
            let first_tok = norm.split_whitespace().next().unwrap_or("");
            if !first_tok.is_empty() && local_lower.contains(first_tok) {
                return true;
            }
            return pure_synthesis_node || (has_write_deliverable && claimed_cmds.is_empty());
        }
        if let Some(rest) = h.strip_prefix(crate::evidence_markers::tag::SEARCH_CODE_OK) {
            if pure_synthesis_node {
                return true;
            }
            let search_path = rest
                .split("| Query:")
                .next()
                .and_then(|p| p.trim().strip_prefix("Path:"))
                .map(str::trim)
                .unwrap_or("");
            if search_path.is_empty() {
                return false;
            }
            return claimed_paths.iter().any(|cp| {
                crate::evidence_paths::paths_equivalent(search_path, cp)
                    || crate::evidence_paths::normalize_path(search_path)
                        == crate::evidence_paths::normalize_path(cp)
            }) || local_lower.contains(&search_path.to_ascii_lowercase());
        }

        let block_path = if let Some(p) = crate::evidence_markers::parse_read_path(h) {
            p
        } else if let Some(p) = crate::evidence_markers::parse_write_ok_path(h) {
            p
        } else if let Some(r) = h.strip_prefix(crate::evidence_markers::tag::WRITE_NOOP) {
            r.trim()
                .strip_suffix("-- content identical to existing file")
                .map(str::trim_end)
                .unwrap_or(r.trim())
        } else {
            h.split(']')
                .nth(1)
                .unwrap_or("")
                .split_whitespace()
                .find(|t| t.contains('/') || t.contains('.'))
                .unwrap_or("")
        };

        if block_path.is_empty() {
            return false;
        }
        let basename_matches = std::path::Path::new(block_path)
            .file_name()
            .and_then(|f| f.to_str())
            .map(|fname| {
                let fname_lower = fname.to_ascii_lowercase();
                claimed_paths.iter().any(|cp| !cp.contains('/') && cp.eq_ignore_ascii_case(fname))
                    || local_lower.contains(&fname_lower)
            })
            .unwrap_or(false);
        let is_read_evidence =
            crate::evidence_markers::starts_with_any(h, &crate::evidence_markers::READ_TAGS);
        claimed_paths.iter().any(|cp| {
            crate::evidence_paths::paths_equivalent(block_path, cp)
                || crate::evidence_paths::normalize_path(block_path)
                    == crate::evidence_paths::normalize_path(cp)
        }) || local_lower.contains(&block_path.to_ascii_lowercase())
            || basename_matches
            || ((report_synthesis_node || write_or_patch_consumer) && is_read_evidence)
    };

    let mut out = String::new();
    let mut kept = 0usize;
    let mut pruned = 0usize;
    for b in blocks {
        if block_overlaps(b[0]) {
            kept += 1;
            for line in b {
                out.push_str(line);
                out.push('\n');
            }
        } else {
            pruned += 1;
        }
    }
    (out, kept, pruned)
}

#[derive(Debug, Default)]
pub(crate) struct InheritStats {
    pub total_blocks: usize,
    pub truncated: usize,
    pub dropped: usize,
    pub total_chars: usize,
}

#[cfg(test)]
mod claim_bound_lineage_tests {
    use super::filter_claim_bound_lineage;
    use crate::completion_engine::CompletionCondition as CC;

    #[test]
    fn write_deliverable_with_read_req_retains_predecessor_cmd_evidence() {
        let inherited = "[CMD_OK] Command: uname -m && git --version\nStatus: exit status: 0\naarch64\ngit version 2.47.3\n[READ_OK] Cargo.toml\n[workspace]\n";
        let mission = "OBJECTIVE: Write verified acquisition results to /root/athena-research/ACQUISITION_MANIFEST.md.\nROOT DIRECTIVE CONTEXT:\nRecord toolchain and repo verification.\n";
        let conds = vec![
            CC::ReadPathAcquired { path: "Cargo.toml".into() },
            CC::WritePathAcquired { path: "/root/athena-research/ACQUISITION_MANIFEST.md".into() },
        ];
        let (out, kept, pruned) = filter_claim_bound_lineage(inherited, mission, &conds);
        assert_eq!(kept, 2);
        assert_eq!(pruned, 0);
        assert!(out.contains("uname -m && git --version"));
        assert!(out.contains("Cargo.toml"));
    }

    #[test]
    fn prunes_unrelated_paths_and_commands_while_keeping_overlapping_claims() {
        let inherited = "[READ_OK] src/unrelated.rs
fn noop() {}
[READ_OK] src/target.rs
fn real() {}
[CMD_OK] Command: cargo test
Status: exit status: 0
[CMD_OK] Command: git status
Status: exit status: 0
";
        let mission = "OBJECTIVE: Inspect src/target.rs and run git status
ROOT DIRECTIVE CONTEXT:
Read src/unrelated.rs and run cargo test";
        let conds = vec![
            CC::ReadPathAcquired { path: "src/target.rs".into() },
            CC::CommandExecutionVerified { command: "git status".into() },
        ];
        let (out, kept, pruned) = filter_claim_bound_lineage(inherited, mission, &conds);
        assert_eq!(kept, 2);
        assert_eq!(pruned, 2);
        assert!(out.contains("src/target.rs"));
        assert!(out.contains("git status"));
        assert!(!out.contains("src/unrelated.rs"));
        assert!(!out.contains("cargo test"));
    }

    #[test]
    fn pure_synthesis_node_retains_predecessor_read_and_cd_cmd_evidence() {
        let inherited = "[READ_OK] crates/runtime_core/src/podman.rs\nfn execute() {}\n[CMD_OK] Command: cd /root/AthenaFusionX && cargo tree --duplicates\nStatus: exit status: 0\n";
        let mission =
            "Write a concise report to build_hygiene_report.md summarizing the inspection outputs.";
        let conds = vec![CC::WritePathAcquired { path: "build_hygiene_report.md".into() }];
        let (out, kept, pruned) = filter_claim_bound_lineage(inherited, mission, &conds);
        assert_eq!(kept, 2);
        assert_eq!(pruned, 0);
        assert!(out.contains("podman.rs"));
        assert!(out.contains("cargo tree --duplicates"));
    }

    #[test]
    fn report_synthesis_node_retains_optional_ancestor_reads_alongside_core_reads() {
        let inherited = "[READ_OK] crates/runtime_core/src/completion_engine.rs\nfn a() {}\n[READ_OK] crates/runtime_core/src/epistemic_engine.rs\nfn b() {}\n";
        let mission = "OBJECTIVE: Synthesize gathered evidence into the report mission_01_completion_audit.md.\nROOT DIRECTIVE CONTEXT:\naudit\n";
        let conds = vec![
            CC::ReadPathAcquired { path: "crates/runtime_core/src/completion_engine.rs".into() },
            CC::WritePathAcquired { path: "mission_01_completion_audit.md".into() },
        ];
        let (out, kept, pruned) = filter_claim_bound_lineage(inherited, mission, &conds);
        assert_eq!(kept, 2);
        assert_eq!(pruned, 0);
        assert!(out.contains("epistemic_engine.rs"));
    }

    #[test]
    fn write_deliverable_node_retains_predecessor_source_reads() {
        let inherited = concat!(
            "[READ_OK] pkg/vision.py\nclass Encoder: pass\n",
            "[READ_OK] pkg/tests/test_vision.py\ndef test_ok(): pass\n",
        );
        let mission = "OBJECTIVE: Create pkg/tests/test_vision_unit.py covering Encoder.\nROOT DIRECTIVE CONTEXT:\nRead pkg/vision.py";
        let conds = vec![CC::WritePathAcquired { path: "pkg/tests/test_vision_unit.py".into() }];
        let (out, kept, pruned) = filter_claim_bound_lineage(inherited, mission, &conds);
        assert_eq!(kept, 2);
        assert_eq!(pruned, 0);
        assert!(out.contains("pkg/vision.py"));
        assert!(out.contains("test_vision.py"));
    }
}

#[cfg(test)]
mod inherit_evidence_tests {
    use super::inherit_physical_evidence;

    #[test]
    fn keeps_read_body_and_drops_chatter() {
        let ev = "[READ_OK] a.rs\nFULL FILE CONTENT:\nfn main() {}\n[dependencies]\n[CRITIC_VETO] no\nchatter\n[CMD_OK] Command: ls\nSTDOUT:\nx";
        let out = inherit_physical_evidence(ev).0;
        assert!(out.contains("fn main() {}"));
        assert!(out.contains("[dependencies]"));
        assert!(out.contains("STDOUT:"));
        assert!(!out.contains("CRITIC_VETO"));
        assert!(!out.contains("chatter"));
    }

    #[test]
    fn lineage_hash_matches_filtered_payload_verified_by_consumer() {
        use sha2::{Digest, Sha256};

        let ancestor = "[READ_OK] src/main.rs\nFULL FILE CONTENT:\nfn main() {}\n[CRITIC_VETO] discarded chatter\nchatter";
        let filtered = inherit_physical_evidence(ancestor.trim()).0;
        let payload = filtered.trim();

        // Reproduce the former producer behavior: hashing the unfiltered
        // ancestor evidence must not validate the filtered envelope.
        let old_digest = format!("{:x}", Sha256::digest(ancestor.trim().as_bytes()));
        let old_envelope = format!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:{}]\n{}\n[DAG LINEAGE COMPLETE sha256:{}]",
            old_digest, payload, old_digest
        );
        assert!(
            !crate::outcome_verifier::verify_lineage_provenance(&old_envelope),
            "unfiltered ancestor hash must not validate a filtered payload"
        );

        // The corrected producer hashes the exact payload placed in the
        // envelope, matching the verifier's extraction and trim behavior.
        let digest = format!("{:x}", Sha256::digest(payload.as_bytes()));
        let envelope = format!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:{}]\n{}\n[DAG LINEAGE COMPLETE sha256:{}]",
            digest, payload, digest
        );

        assert!(
            crate::outcome_verifier::verify_lineage_provenance(&envelope),
            "filtered payload and declared SHA-256 must agree"
        );
    }

    #[test]
    fn keeps_patch_markers_from_inherited_evidence() {
        // Regression: the old KEEP list contained "[PATCH_OK]" (never
        // emitted by the executor) and omitted the real patch markers,
        // so [PATCH_FUNCTION_OK], [PATCH_IDEMPOTENT_OK], and
        // [DIFF_PATCH_OK] were silently dropped from inherited lineage.
        // A downstream node with a PATCH_FUNCTION_OK: criterion then
        // failed closed on evidence its ancestor had physically produced.
        let ev = concat!(
            "[PATCH_FUNCTION_OK] src/math.rs:add\n",
            "Updated function 'add' in src/math.rs\n",
            "[DIFF_PATCH_OK] Applied changes to src/lib.rs\n",
            "[PATCH_IDEMPOTENT_OK] src/other.rs:noop\n",
            "PatchFunction already satisfied; source unchanged.\n",
            "[WRITE_NOOP] out.md -- content identical to existing file\n",
            "[CRITIC_VETO] filtered out\n",
        );
        let out = inherit_physical_evidence(ev).0;
        assert!(out.contains("[PATCH_FUNCTION_OK] src/math.rs:add"));
        assert!(out.contains("[DIFF_PATCH_OK] Applied changes to src/lib.rs"));
        assert!(out.contains("[PATCH_IDEMPOTENT_OK] src/other.rs:noop"));
        assert!(out.contains("[WRITE_NOOP] out.md"));
        assert!(!out.contains("[CRITIC_VETO]"));
    }

    #[test]
    fn all_blocks_present_under_per_block_cap() {
        // Regression for the 2026-11-13 synthesis-node failure: four
        // files, each ~2K, total well under any cap. Every header MUST
        // appear. The pre-fix code capped the aggregate at 120K, silently
        // dropping the fourth file from synthesis nodes' lineage and making
        // every halt proposal citing it rejected by the pre-gate.
        let mut ev = String::new();
        for name in ["a.rs", "b.rs", "c.rs", "d.rs"] {
            ev.push_str(&format!("[READ_OK] {}\nFULL FILE CONTENT:\n", name));
            ev.push_str(&"x\n".repeat(1000));
        }
        let (out, stats) = inherit_physical_evidence(&ev);
        for name in ["a.rs", "b.rs", "c.rs", "d.rs"] {
            assert!(
                out.contains(&format!("[READ_OK] {}", name)),
                "block for {} was dropped from inheritance: stats={:?}",
                name,
                stats
            );
        }
        assert_eq!(stats.dropped, 0);
    }

    #[test]
    fn large_block_truncated_but_visible() {
        // A block over PER_BLOCK_CAP must retain its header plus a visible
        // truncation marker. Prior behavior silently dropped content past
        // the aggregate cap, so downstream synthesis could cite a file it
        // had no evidence for.
        let mut ev = String::from("[READ_OK] big.rs\nFULL FILE CONTENT:\n");
        ev.push_str(&"y\n".repeat(90_000));
        let (out, stats) = inherit_physical_evidence(&ev);
        assert!(out.contains("[READ_OK] big.rs"), "header must be present");
        assert!(
            out.contains("[INHERITED_EVIDENCE_BODY_CAPPED]"),
            "truncation marker must be present"
        );
        assert_eq!(stats.truncated, 1);
        assert_eq!(stats.dropped, 0);
    }

    #[test]
    fn inherit_physical_evidence_retains_cmd_ok_stdout_past_cmd_hash() {
        let ev = "\
[CMD_OK] Command: wc -l crates/terminal_core/src/*.rs
Status: exit status: 0
[CMD_HASH] a71d5ac82613f54470accdec9c7a56d14403f7e472e86cc8c7ca79c1dc0bc79c
STDOUT:
    87 crates/terminal_core/src/color.rs
  3272 total
[EVENT] done
";
        let (out, stats) = inherit_physical_evidence(ev);
        assert_eq!(stats.total_blocks, 1);
        assert!(out.contains("STDOUT:"), "STDOUT header was dropped: {out}");
        assert!(out.contains("87 crates/terminal_core/src/color.rs"), "STDOUT body dropped: {out}");
        assert!(out.contains("3272 total"), "STDOUT tail dropped: {out}");
    }
}

/// True only if the latest read of `path` has no mutation of `path` after it.
fn read_is_fresh(evidence: &str, path: &str) -> bool {
    let marker = format!("[READ_OK] {}", path);
    let Some(pos) = evidence.rfind(&marker) else { return false };
    let tail =
        crate::cortical::util::strip_read_bodies_for_markers(&evidence[pos + marker.len()..]);
    const MUT: [&str; 5] = [
        "[WRITE_OK]",
        "[DIFF_PATCH_OK]",
        "[REPLACE_LINES_OK]",
        "[PATCH_FUNCTION_OK]",
        "[ATOMIC_PATCH_OK]",
    ];
    !tail
        .lines()
        .map(str::trim_start)
        .any(|l| MUT.iter().any(|m| l.starts_with(m)) && l.contains(path))
}
