//! CorticalLoop::handle_critic and deterministic critic orchestration.

use super::*;

#[path = "critic_bypass.rs"]
mod critic_bypass;
#[path = "critic_evidence.rs"]
mod critic_evidence;
#[path = "critic_gates.rs"]
mod critic_gates;
#[path = "critic_halt.rs"]
mod critic_halt;
#[path = "critic_override.rs"]
mod critic_override;

#[cfg(test)]
pub(super) use critic_evidence::condense_critic_evidence;
pub(crate) use critic_evidence::is_write_phase_citation_lookup;
pub(crate) use critic_halt::critic_prose_signals_unverified;
use critic_evidence::{
    build_critic_evidence, has_physical_read_in_own_evidence, is_required_verification_command,
    post_failure_code_repair_pending, readonly_cat_target, verification_read_pending,
};
use critic_override::{
    critic_override_signals, critic_unavailable_must_re_strategize,
    sanitize_ungrounded_citation_veto,
};

impl CorticalLoop {
    pub(super) fn veto_and_strategize(
        session: &mut EpistemicSession,
        actions: &[AgentAction],
        msg: impl AsRef<str>,
    ) -> CortexState {
        session.last_critic_rejected_actions = Some(
            actions
                .iter()
                .map(crate::cortical::action_identity::action_key)
                .collect(),
        );
        session.last_critic_rejected_at_evidence_len = Some(session.local_evidence.len());
        let m = msg.as_ref();
        session.local_evidence.push_str(m);
        if !m.ends_with('\n') {
            session.local_evidence.push('\n');
        }
        CortexState::Strategize
    }

    pub(super) async fn handle_critic(
        &mut self,
        turn: u32,
        session: &mut EpistemicSession,
        mission: &str,
        world_context: &str,
        input: CriticInput,
    ) -> Result<CortexState> {
        let CriticInput { actions, proposal, belief } = input;

          // PROTECTED_PATH_GATE (deterministic)
          if let Some(state) = self.protected_path_gate(session, &actions) {
              return Ok(state);
          }

          // SOURCE_REF_READ_GATE (deterministic)
          if let Some(state) = self.source_ref_read_gate(session, &actions) {
              return Ok(state);
          }

        let status =
            ContractEvaluator::evaluate(&session.contract, &session.local_evidence, belief);

        if status == ContractStatus::Satisfied
            && !session.contract.is_mutation_task
            && session.contract.required_artifact_paths.is_empty()
        {
            self.log(
                "\x1b[1;33m>> [SUBGOAL_COMPLETE] Non-mutating subgoal satisfied. Mission remains active.\x1b[0m"
                    .to_string(),
            );
        }

        let h_content = if let Some(h_id) = session.best_hypothesis_id {
            session.graph.content_of(h_id)
        } else {
            String::new()
        };

        let (actions, substituted) =
            crate::cortical::recovery::substitute_forced_read(&session.local_evidence, actions);
        if let Some(note) = substituted {
            self.log(format!("\x1b[1;36m{}\x1b[0m", note));
        }
        let mut actions = match self.filter_anti_loop(session, actions) {
            AntiLoopOutcome::Proceed(acts) => acts,
            AntiLoopOutcome::NeedsStrategize => return Ok(CortexState::Strategize),
            AntiLoopOutcome::StuckNodeFailed { belief, .. } => {
                return Ok(CortexState::Fail { belief });
            }
        };

        // NEXUS_FIX_LEDGER_BYPASS: next unread chunk is deterministic pagination; skip the critic.
        // Applies to both read_only and mutation contracts: a chunk read at the coverage
        // gap start is deterministic pagination in either case. Without this, mutation
        // missions call the critic 3-4x per file just to say "yes, read the next chunk".
        if actions.len() == 1 {
            if let Some((gap_start, _)) =
                session.coverage.largest_interior_gap().or_else(|| session.coverage.largest_gap())
            {
                let is_next_chunk = matches!(
                    &actions[0],
                    AgentAction::ReadFileChunk { _thought_process: None, start_line, .. }
                        if (*start_line as u64) == (gap_start as u64)
                );
                // conformance_guard: in repair mode, skip anti-redundant-read veto so
                // the strategist can re-read source to understand APIs
                let stripped_ev =
                    crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence);
                if stripped_ev.contains("CORTEX SURGICAL REPAIR")
                    || stripped_ev.contains("Pytest conformance failed")
                {
                    // In surgical repair mode, allow re-reading source files
                    // to understand APIs for test fixes
                } else if stripped_ev.contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED) {
                    self.log("\x1b[1;33m>> [CRITIC FORCED] Previous write failed conformance; LLM critic review required.\x1b[0m".to_string());
                    // fall through to LLM critic
                } else if is_next_chunk {
                    self.log(
                        "\x1b[1;36m>> [CRITIC BYPASS] Ledger-authoritative pagination; critic skipped.\x1b[0m"
                            .to_string(),
                    );
                    session.last_critic_rejected_actions = None;
                    return Ok(CortexState::Execute { actions, proposal, belief });
                }
            }
        }

        // REPORT_GROUNDING_GATE (deterministic)
        if let Some(state) =
            self.report_grounding_gate(session, &actions, mission)
        {
            return Ok(state);
        }

        // REPORT_CONTENT_CONSISTENCY_GATE (extracted)
        if let Some(state) = self.report_content_consistency_gate(session, &actions) {
            return Ok(state);
        }

        // FORBIDDEN REMOVAL GATE (deterministic extraction)
        if let Some(state) = self.forbidden_removal_gate(session, &actions) {
            return Ok(state);
        }

        // PATH GROUNDING GATE (deterministic extraction)
        if let Some(state) = self.path_grounding_gate(session, &actions) {
            return Ok(state);
        }

        // SEMANTIC SUPPORT GATE (extracted async helper)
        if let Some(state) = self.semantic_support_gate(session, &actions).await {
            return Ok(state);
        }

        // REQUIRED-COMMAND BYPASS: the exact command the directive requires is
        // mission-authoritative. Once every other condition is met (e.g. the patch
        // landed) the LLM critic has nothing left to judge, and it has been observed
        // vetoing this command on a stale reading of the evidence. The repeat-veto
        // latch then makes the identical (correct) proposal unrecoverable.
        if actions.len() == 1
            && is_required_verification_command(
                &session.contract.conditions,
                &session.local_evidence,
                &actions[0],
            )
        {
            self.log(
                "\x1b[1;36m>> [CRITIC BYPASS] Contract-required command with all other conditions met; LLM critic skipped.\x1b[0m"
                    .to_string(),
            );
            session.last_critic_rejected_actions = None;
            return Ok(CortexState::Execute { actions, proposal, belief });
        }

        if !session.contract.read_only && actions.len() == 1 {
            let unread_local_file = match actions.first() {
                Some(AgentAction::ReadFile { path, .. })
                | Some(AgentAction::ReadFileChunk { path, .. }) => {
                    let p = path.trim();
                    std::path::Path::new(p).is_file()
                        && !has_physical_read_in_own_evidence(&session.local_evidence, p)
                }
                _ => false,
            };
            if unread_local_file {
                self.log(
                    concat!(
                        "\x1b[1;36m>> [CRITIC BYPASS] Unread local",
                        " diagnostic read; critic skipped.\x1b[0m",
                    )
                    .to_string(),
                );
                session.last_critic_rejected_actions = None;
                return Ok(CortexState::Execute { actions, proposal, belief });
            }
        }

        if actions.len() == 1 && matches!(actions.first(), Some(AgentAction::Halt { .. })) {
            let tg = crate::cortical::terminal_gate::TerminalGate::evaluate(session, 1.0);
            if let Some(msg) = tg.should_bypass_halt_critic(session) {
                self.log(msg.to_string());
                session.last_critic_rejected_actions = None;
                return Ok(CortexState::Execute { actions, proposal, belief });
            }
        }

        // HALT PRE-GATE (read-only audits): the LLM critic is not authoritative on
        // halt reports (it has approved garbage and vetoed good reports from stale
        // evidence text). Symbols, substance and cited line ranges are checked
        // against the physical read ledger instead.
        let halt_check = match actions.first() {
            Some(AgentAction::Halt { reasoning, .. }) => {
                Some(crate::cortical::halt_claims::halt_defects_for_objective(
                    reasoning, &session.local_evidence, &session.contract.objective
                ))
            }
            _ => None,
        };
        if Self::halt_pre_gate_eligible(
            session.contract.read_only,
            session.contract.required_artifact_paths.is_empty(),
            actions.len(),
        ) {
            if let Some(defects) = halt_check {
                let mut defects = Self::halt_deterministic_defects(
                    session, &actions, defects,
                );
                // Tier 2 semantic support check for the Halt reasoning field.
                // Avoid an embedding request when deterministic checks already
                // require the report to be rewritten.
                if Self::should_run_halt_semantic_support(&defects) {
                    if let Some(AgentAction::Halt { reasoning, .. }) = actions.first() {
                        let semantic_defects =
                            crate::cortical::semantic_support::semantic_support_defects(
                                reasoning,
                                &session.local_evidence,
                            )
                            .await;
                        defects.extend(semantic_defects);
                    }
                }

                if defects.is_empty() {
                    self.log("\x1b[1;36m>> [CRITIC BYPASS] Halt report passed deterministic symbol, substance and line-range checks; LLM critic skipped.\x1b[0m".to_string());
                    session.last_critic_rejected_actions = None;
                    return Ok(CortexState::Execute { actions, proposal, belief });
                }
                self.log(Self::format_halt_rejection_log(&defects));
                session.local_evidence.push_str(
                    &Self::format_halt_rejection_evidence(&defects)
                );
                // HALT PRE-GATE HINT: name the specific corrective action per
                // defect class. Without this, the Cortex re-proposes the same
                // malformed report for many turns, burning budget without
                // acquiring the evidence it needs.
                {
                    let hint = Self::halt_pre_gate_hint(&defects);
                    if !hint.is_empty() {
                        session.local_evidence.push_str(hint);
                    }
                }
                return Ok(CortexState::Strategize);
            }
        }

        // DETERMINISTIC GAP CONTINUATION: a chunk read that starts at the ledger's
        // first unread line of the tracked path is never vetoed by the LLM critic
        // or the repeat-veto latch. It can only add coverage, and it is bounded
        // by the file's line count.
        let is_gap_continuation = Self::is_gap_continuation(session, &actions);
        if is_gap_continuation {
            self.log(
                "\x1b[1;36m>> [CRITIC BYPASS] Ledger gap continuation; LLM critic and repeat latch skipped.\x1b[0m"
                    .to_string(),
            );
            session.last_critic_rejected_actions = None;
            return Ok(CortexState::Execute { actions, proposal, belief });
        }

        // HARD CRITIC BOUNDARY:
        // A critic veto applies to the exact structured action batch that
        // the critic actually evaluated. Historical [CRITIC_VETO] text in
        // local_evidence is feedback, not a timeless control latch.
        //
        // Compare only after anti-loop filtering because `actions` here is
        // the exact batch that would otherwise cross the critic boundary.
        // action_key() is the canonical action identity, including the
        // PatchFunction new_body where applicable.
        {
            use crate::cortical::compile_gate::{compile_gate, rust_parses, Gate, Proposal};
            let (repairing, proposed) = match actions.as_slice() {
                [AgentAction::WriteFile { path, content, .. }] if path.ends_with(".rs") => {
                    let disk = std::fs::read_to_string(path).ok();
                    let broken = disk.as_deref().and_then(rust_parses) == Some(false);
                    let required = session.contract.required_artifact_paths.iter().any(|a| {
                        crate::evidence_paths::paths_equivalent(&a.path, path)
                    });
                    let p = match rust_parses(content) {
                        Some(parses) => Proposal::Write {
                            parses,
                            changed: disk.as_deref() != Some(content.as_str()),
                        },
                        None => Proposal::Other,
                    };
                    let active = session.compile_remediation.is_active();
                    (active && broken && required, p)
                }
                [AgentAction::PatchFunction { path, .. }] if path.ends_with(".rs") => {
                    let disk = std::fs::read_to_string(path).ok();
                    let p = match disk.as_deref().and_then(rust_parses) {
                        Some(false) => Proposal::Patch { disk_parses: false },
                        _ => Proposal::Other,
                    };
                    (false, p)
                }
                _ => (false, Proposal::Other),
            };
            match compile_gate(repairing, proposed) {
                Gate::Approve => {
                    self.log(">> [COMPILE GATE] Repair parses; critic skipped.".to_string());
                    session.last_critic_rejected_actions = None;
                    return Ok(CortexState::Execute { actions, proposal, belief });
                }
                Gate::Reject(why) => {
                    self.log(format!(">> [COMPILE GATE] Rejected: {}", why));
                    session
                        .local_evidence
                        .push_str(&format!("[CRITIC_VETO] {}\n", why));
                    let detail = match actions.as_slice() {
                        [AgentAction::WriteFile { content, .. }] => {
                            crate::cortical::compile_gate::rust_parse_error(content)
                        }
                        _ => None,
                    };
                    if let Some(err) = detail {
                        self.log(err.clone());
                        session.local_evidence.push_str(&format!("{}\n", err));
                    }
                    return Ok(CortexState::Strategize);
                }
                Gate::AskCritic => {}
            }
        }

        let current_action_keys =
            actions.iter().map(crate::cortical::action_identity::action_key).collect::<Vec<_>>();

        if let Some(state) = self.repeat_veto_gate(session, &current_action_keys) {
            return Ok(state);
        }

        if let Some(state) = self.patch_payload_gate(session, &actions) {
            return Ok(state);
        }

        let (mutation_veto, patch_mutation_verified) = self
            .patch_mutation_fact_check(session, &mut actions, current_action_keys)
            .await;
        if let Some(state) = mutation_veto {
            return Ok(state);
        }

        if actions.iter().any(|a| matches!(a, AgentAction::Halt { .. })) {
            let reports: Vec<String> = session
                .contract
                .required_artifact_paths
                .iter()
                .filter_map(|a| std::fs::read_to_string(&a.path).ok())
                .collect();
            if let Some(why) = crate::cortical::terminal_gate::missing_first_error_line(
                &session.contract.objective,
                &session.local_evidence,
                &reports,
            ) {
                self.log(format!(">> [ERROR LINE GATE] {}", why));
                session.local_evidence.push_str(&format!("[CRITIC_VETO] {}\n", why));
                return Ok(CortexState::Strategize);
            }
        }

        if let Some(message) = critic_bypass::deterministic_bypass(session, &actions) {
            self.log(message.to_string());
            session.last_critic_rejected_actions = None;
            return Ok(CortexState::Execute { actions, proposal, belief });
        }

        self.log("\x1b[31m>> [RED TEAM] Criticizing proposal...\x1b[0m".to_string());
        session.budget.record_call();

        let critic_evidence = build_critic_evidence(session, &actions);
        match EpistemicEngine::criticize_proposal(
            &self.client,
            &self.api_key,
            mission,
            &h_content,
            &proposal,
            world_context,
            &critic_evidence,
        )
        .await
        {
            Err(e) => {
                self.log(format!("\x1b[33m>> [CRITIC BYPASS] Parser error ({}). Proceeding with execution.\x1b[0m", e));
                if critic_unavailable_must_re_strategize(&actions) {
                    session.local_evidence.push_str(&format!(
                        "\n[CRITIC_UNAVAILABLE] Refused halt/mutation without a critic verdict ({}).\n",
                        e
                    ));
                    let unavail = crate::cortical::util::strip_read_bodies_for_markers(
                        &session.local_evidence,
                    )
                    .matches(crate::evidence_markers::tag::CRITIC_UNAVAILABLE)
                    .count();
                    if unavail >= 3 {
                        self.log(
                            "\x1b[1;31m>> [CRITIC UNAVAILABLE] Retry budget exhausted (3 failures); failing node.\x1b[0m"
                                .to_string(),
                        );
                        return Ok(CortexState::Fail { belief });
                    }
                    self.log(
                        "\x1b[1;31m>> [CRITIC UNAVAILABLE] Refusing \
                         halt/mutation without a critic verdict. \
                         Re-strategizing.\x1b[0m"
                            .to_string(),
                    );
                    return Ok(CortexState::Strategize);
                }
                session.last_critic_rejected_actions = None;
                Ok(CortexState::Execute { actions, proposal, belief })
            }
            Ok(critic) => {
                self.dump_debug(turn, "critic_output", &format!("{:?}", critic));
                self.log(format!(
                    "\x1b[31m>> [CRITIC] Verdict:\x1b[0m {} (Modifier: {:.2})",
                    critic.critique, critic.confidence_modifier
                ));

                // A deterministic source-level mutation fact outranks an
                // LLM claim that the patch is merely a no-op. Keep every
                // other critic veto intact.
                let trimmed_critique = critic.critique.trim();
                let is_empty_critic = trimmed_critique.is_empty()
                    || trimmed_critique == "Critic returned empty critique; failing closed.";
                if is_empty_critic {
                    session.last_critic_rejected_actions = None;
                    session.last_critic_rejected_at_evidence_len = None;
                    session.local_evidence.push_str(
                        "\n[CRITIC_EMPTY] Critic returned empty response; retrying without repeat-veto lock or belief penalty.\n",
                    );
                    let clean = crate::cortical::util::strip_read_bodies_for_markers(
                        &session.local_evidence,
                    );
                    let mut streak = 0usize;
                    for line in clean.lines().rev() {
                        let t = line.trim_start();
                        if t.starts_with(crate::evidence_markers::tag::CRITIC_EMPTY) {
                            streak += 1;
                        } else if t.starts_with(crate::evidence_markers::tag::CRITIC_VETO)
                            || t.strip_prefix('[')
                                .and_then(|r| r.split(']').next())
                                .is_some_and(|m| m.ends_with("_OK"))
                        {
                            break;
                        }
                    }
                    if streak >= 6 {
                        self.log(
                            "\x1b[1;31m>> [CRITIC EMPTY] 6 consecutive empty critic responses; failing node.\x1b[0m"
                                .to_string(),
                        );
                        return Ok(CortexState::Fail { belief });
                    }
                    self.log(
                        "\x1b[1;33m>> [CRITIC EMPTY] Empty critique ignored; re-strategizing without belief decay.\x1b[0m"
                            .to_string(),
                    );
                    return Ok(CortexState::Strategize);
                }
                let critic_text = critic.critique.to_ascii_lowercase();
                let action_is_halt = actions.iter().any(|a| matches!(a, AgentAction::Halt { .. }));
                let critic_unresolved_prose = critic_prose_signals_unverified(&critic_text);
                if action_is_halt
                    && (critic.critique.trim().is_empty()
                        || !critic.approved
                        || critic.confidence_modifier < 0.0
                        || critic_unresolved_prose)
                {
                    self.log(
                        "\x1b[1;31m>> [CRITIC HALT BARRIER] Rejecting HALT: critic did not cleanly approve verification.\x1b[0m"
                            .to_string(),
                    );
                    let rejected_action_keys = actions
                        .iter()
                        .map(crate::cortical::action_identity::action_key)
                        .collect::<Vec<_>>();
                    session.last_critic_rejected_actions = Some(rejected_action_keys);
                    session.last_critic_rejected_at_evidence_len =
                        Some(session.local_evidence.len());
                    session.local_evidence.push_str(&format!(
                        "\n[CRITIC_VETO] HALT blocked by verification barrier: {} [CRITIC_VETO_ACTION] Verify all cited files/lines and evidence before halting.\n",
                        critic.critique.replace('\n', " ")
                    ));
                    return Ok(CortexState::Strategize);
                }
                let (
                    critic_claims_noop,
                    action_is_search,
                    strategy_is_search,
                    critic_veto_is_redundancy,
                    unread_read_target,
                    action_is_write,
                    strategy_is_write,
                    critic_veto_is_pre_recon,
                    diagnostic_repair_read,
                ) = critic_override_signals(
                    session,
                    &actions,
                    &h_content,
                    &critic_text,
                );

                if self.apply_critic_fact_override(
                    session,
                    &actions,
                    &h_content,
                    critic.confidence_modifier,
                    &critic.critique,
                    (
                        critic_claims_noop,
                        action_is_search,
                        strategy_is_search,
                        critic_veto_is_redundancy,
                        unread_read_target,
                        action_is_write,
                        strategy_is_write,
                        critic_veto_is_pre_recon,
                        diagnostic_repair_read,
                    ),
                    patch_mutation_verified,
                ) {
                    Ok(CortexState::Execute { actions, proposal, belief })
                } else if (critic.approved
                    && critic.confidence_modifier > -0.25
                    && !(action_is_write
                        && critic.confidence_modifier < 0.0
                        && (critic_text.contains("incomplete")
                            || critic_text.contains("only writes"))))
                    || self.critic_self_consistent_approval(session, &proposal)
                {
                    session.last_critic_rejected_actions = None;
                    Ok(CortexState::Execute { actions, proposal, belief })
                } else {
                    self.log("\x1b[33m>> [DIALECTIC FEEDBACK] Veto registered in graph. Re-strategizing...\x1b[0m".to_string());

                    // Preserve the exact proposal identity that the critic
                    // actually rejected. `actions` is already the filtered
                    // batch presented to the critic, so this must not use the
                    // original strategist batch.
                    let rejected_action_keys = actions
                        .iter()
                        .map(crate::cortical::action_identity::action_key)
                        .collect::<Vec<_>>();

                    session.last_critic_rejected_actions = Some(rejected_action_keys);
                    session.last_critic_rejected_at_evidence_len =
                        Some(session.local_evidence.len());

                    // Feed the critic's rejection back into the next
                    // Strategize -> Propose cycle. Graph-only feedback is not
                    // sufficient because the strategist receives local_evidence.
                    // Strip ungrounded line-span prescriptions so the strategist
                    // re-derives citations from READ_OK instead of obeying invented ranges.
                    let critique_flat = critic.critique.replace('\n', " ");
                    let guarded_critique =
                        sanitize_ungrounded_citation_veto(&critique_flat, &session.local_evidence);
                    let veto_feedback = format!(
                        "\n[CRITIC_VETO] {} [CRITIC_VETO_ACTION] The rejected proposal MUST NOT be repeated. Select a materially different, mission-compliant action.\n",
                        guarded_critique
                    );
                    session.local_evidence.push_str(&veto_feedback);

                    if let Some(h_id) = session.best_hypothesis_id {
                        let live_hypotheses = session.graph.live_hypothesis_count();
                        let obs_id = session.graph.add_node(
                            NodeKind::Observation,
                            &format!("[CRITIC_VETO] {}", critic.critique),
                            1.0,
                            75,
                        );
                        let is_edit_or_sole = strategy_is_write
                            || h_content.starts_with("patch_function:")
                            || h_content.starts_with("surgical_edit:")
                            || live_hypotheses <= 1
                            || matches!(actions.first(), Some(AgentAction::Halt { .. }));
                        session.graph.add_edge(
                            obs_id,
                            h_id,
                            EdgeRelation::Contradicts,
                            // Never drop a write/patch or sole hypothesis off a -0.40
                            // cliff on one critic veto; keep mild 0.10 decay so it can
                            // self-correct on the next turn.
                            if is_edit_or_sole { 0.10 } else { 0.40 },
                        );
                        session.graph.propagate_beliefs();
                    }
                    Ok(CortexState::Strategize)
                }
            }
        }
    }
}
