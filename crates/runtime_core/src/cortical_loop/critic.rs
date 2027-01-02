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
use critic_evidence::{
    build_critic_evidence, has_physical_read_in_own_evidence, is_required_verification_command,
    post_failure_code_repair_pending, readonly_cat_target, verification_read_pending,
};
pub(crate) use critic_halt::critic_prose_signals_unverified;
use critic_override::{
    critic_override_signals, critic_unavailable_must_re_strategize,
    sanitize_ungrounded_citation_veto,
};

enum GateDecision {
    BypassExecute,
    Return(CortexState),
    Continue,
}

impl CorticalLoop {
    pub(super) fn veto_and_strategize(
        session: &mut EpistemicSession,
        actions: &[AgentAction],
        msg: impl AsRef<str>,
    ) -> CortexState {
        session.last_critic_rejected_actions =
            Some(actions.iter().map(crate::cortical::action_identity::action_key).collect());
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

        if let Some(state) = self.protected_path_gate(session, &actions) {
            return Ok(state);
        }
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

        let h_content = session
            .best_hypothesis_id
            .map(|h_id| session.graph.content_of(h_id))
            .unwrap_or_default();

        let (mut actions, substituted) =
            crate::cortical::recovery::substitute_forced_read(&session.local_evidence, actions);
        let substituted = substituted.or_else(|| {
            crate::cortical::recovery::substitute_bound_command(
                &session.contract.conditions,
                &session.local_evidence,
                &mut actions,
            )
        });
        let proposal = if let Some(note) = substituted {
            self.log(format!("\x1b[1;36m{}\x1b[0m", note));
            serde_json::to_string(&actions).unwrap_or(proposal)
        } else {
            proposal
        };
        let mut actions = match self.filter_anti_loop(session, actions) {
            AntiLoopOutcome::Proceed(acts) => acts,
            AntiLoopOutcome::NeedsStrategize => return Ok(CortexState::Strategize),
            AntiLoopOutcome::StuckNodeFailed { belief, .. } => {
                return Ok(CortexState::Fail { belief });
            }
        };

        if self.try_ledger_pagination_bypass(session, &actions) {
            session.last_critic_rejected_actions = None;
            return Ok(CortexState::Execute { actions, proposal, belief });
        }

        if let Some(state) = self.run_content_gates(session, &actions, mission).await {
            return Ok(state);
        }

        if self.try_deterministic_shortcut_bypass(session, &actions) {
            session.last_critic_rejected_actions = None;
            return Ok(CortexState::Execute { actions, proposal, belief });
        }

        match self.critic_halt_pre_gate(session, &actions).await {
            GateDecision::BypassExecute => {
                session.last_critic_rejected_actions = None;
                return Ok(CortexState::Execute { actions, proposal, belief });
            }
            GateDecision::Return(state) => return Ok(state),
            GateDecision::Continue => {}
        }

        if Self::is_gap_continuation(session, &actions) {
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
        match self.critic_compile_gate(session, &actions) {
            GateDecision::BypassExecute => {
                session.last_critic_rejected_actions = None;
                return Ok(CortexState::Execute { actions, proposal, belief });
            }
            GateDecision::Return(state) => return Ok(state),
            GateDecision::Continue => {}
        }

        let current_action_keys =
            actions.iter().map(crate::cortical::action_identity::action_key).collect::<Vec<_>>();
        if let Some(state) = self.repeat_veto_gate(session, &current_action_keys) {
            return Ok(state);
        }
        if let Some(state) = self.patch_payload_gate(session, &actions) {
            return Ok(state);
        }
        let (mutation_veto, patch_mutation_verified) =
            self.patch_mutation_fact_check(session, &mut actions, current_action_keys).await;
        if let Some(state) = mutation_veto {
            return Ok(state);
        }
        if let Some(state) = self.critic_error_line_gate(session, &actions) {
            return Ok(state);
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
            Err(e) => self.handle_critic_unavailable(session, actions, proposal, belief, e),
            Ok(critic) => self.handle_critic_verdict(
                turn,
                session,
                actions,
                proposal,
                belief,
                &h_content,
                patch_mutation_verified,
                critic,
            ),
        }
    }

    async fn run_content_gates(
        &mut self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
        mission: &str,
    ) -> Option<CortexState> {
        for action in actions {
            if let AgentAction::WriteFile { path, content, .. } = action {
                if !path.ends_with(".md") {
                    continue;
                }
                if let Some(why) =
                    crate::cortical::audit_report_gate::check(content, &session.local_evidence)
                {
                    self.log(format!(">> [AUDIT REPORT GATE] {}", why));
                    session.local_evidence.push_str(&format!("[CRITIC_VETO] {}\n", why));
                    return Some(CortexState::Strategize);
                }
            }
        }
        if let Some(state) = self.report_grounding_gate(session, actions, mission) {
            return Some(state);
        }
        if let Some(state) = self.report_content_consistency_gate(session, actions) {
            return Some(state);
        }
        if let Some(state) = self.forbidden_removal_gate(session, actions) {
            return Some(state);
        }
        if let Some(state) = self.path_grounding_gate(session, actions) {
            return Some(state);
        }
        if let Some(state) = self.semantic_support_gate(session, actions).await {
            return Some(state);
        }
        None
    }

    fn try_ledger_pagination_bypass(
        &mut self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
    ) -> bool {
        // NEXUS_FIX_LEDGER_BYPASS: next unread chunk is deterministic pagination; skip the critic.
        if actions.len() != 1 {
            return false;
        }
        let Some((gap_start, _)) =
            session.coverage.largest_interior_gap().or_else(|| session.coverage.largest_gap())
        else {
            return false;
        };
        let is_next_chunk = matches!(
            &actions[0],
            AgentAction::ReadFileChunk { _thought_process: None, start_line, .. }
                if (*start_line as u64) == (gap_start as u64)
        );
        let stripped_ev =
            crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence);
        if stripped_ev.contains("CORTEX SURGICAL REPAIR")
            || stripped_ev.contains("Pytest conformance failed")
        {
            false
        } else if stripped_ev.contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED) {
            self.log(
                "\x1b[1;33m>> [CRITIC FORCED] Previous write failed conformance; LLM critic review required.\x1b[0m"
                    .to_string(),
            );
            false
        } else if is_next_chunk {
            self.log(
                "\x1b[1;36m>> [CRITIC BYPASS] Ledger-authoritative pagination; critic skipped.\x1b[0m"
                    .to_string(),
            );
            true
        } else {
            false
        }
    }

    fn try_deterministic_shortcut_bypass(
        &mut self,
        session: &EpistemicSession,
        actions: &[AgentAction],
    ) -> bool {
        // REQUIRED-COMMAND BYPASS: the exact command the directive requires is mission-authoritative.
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
            return true;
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
                return true;
            }
        }

        if actions.len() == 1 && matches!(actions.first(), Some(AgentAction::Halt { .. })) {
            let tg = crate::cortical::terminal_gate::TerminalGate::evaluate(session, 1.0);
            if let Some(msg) = tg.should_bypass_halt_critic(session) {
                self.log(msg.to_string());
                return true;
            }
        }

        // A report that quotes the real first error line needs no LLM opinion.
        if let [AgentAction::WriteFile { path, content, .. }] = actions {
            let c = &session.contract;
            let is_report = c.required_artifact_paths.iter().any(|p| {
                crate::cortical::halt_claims::is_report_artifact(&p.path)
                    && crate::cortical::contract_advance::same_workspace_path(path, &p.path)
            });
            if is_report
                && c.objective.to_ascii_lowercase().contains("first error line")
                && format!("{:?}", c).contains("ExpectedFailureEvidenced")
                && expected_failure_line(&session.local_evidence)
                    .is_some_and(|e| content.contains(e))
                && crate::cortical::terminal_gate::missing_first_error_line(
                    &c.objective,
                    &session.local_evidence,
                    std::slice::from_ref(content),
                )
                .is_none()
            {
                self.log(">> [CRITIC BYPASS] Report quotes the first error line.".to_string());
                return true;
            }
        }

        let ef_ok = match actions.first() {
            Some(AgentAction::Halt { reasoning, .. })
                if actions.len() == 1
                    && format!("{:?}", session.contract).contains("ExpectedFailureEvidenced") =>
            {
                expected_failure_line(&session.local_evidence).is_some_and(|e| {
                    let report_paths: Vec<_> = session
                        .contract
                        .required_artifact_paths
                        .iter()
                        .filter(|p| crate::cortical::halt_claims::is_report_artifact(&p.path))
                        .collect();
                    let error_line_ok = crate::cortical::terminal_gate::missing_first_error_line(
                        &session.contract.objective,
                        &session.local_evidence,
                        std::slice::from_ref(reasoning),
                    )
                    .is_none();
                    if report_paths.is_empty() {
                        reasoning.contains(e)
                            && error_line_ok
                            && session
                                .contract
                                .required_artifact_paths
                                .iter()
                                .all(|p| std::path::Path::new(&p.path).is_file())
                    } else {
                        reasoning.contains(e)
                            && error_line_ok
                            && report_paths.iter().all(|p| {
                                has_physical_read_in_own_evidence(&session.local_evidence, &p.path)
                            })
                            && report_paths.iter().any(|p| {
                                std::fs::read_to_string(&p.path).is_ok_and(|c| c.contains(e))
                            })
                    }
                })
            }
            _ => false,
        };
        if ef_ok {
            self.log(">> [CRITIC BYPASS] Expected failure quoted in report and halt.".to_string());
            return true;
        }
        false
    }

    async fn critic_halt_pre_gate(
        &mut self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
    ) -> GateDecision {
        if !Self::halt_pre_gate_eligible(
            session.contract.read_only,
            session.contract.required_artifact_paths.is_empty(),
            actions.len(),
        ) {
            return GateDecision::Continue;
        }
        let Some(AgentAction::Halt { reasoning, .. }) = actions.first() else {
            return GateDecision::Continue;
        };
        let defects = crate::cortical::halt_claims::halt_defects_for_objective(
            reasoning,
            &session.local_evidence,
            &session.contract.objective,
        );
        let mut defects = Self::halt_deterministic_defects(session, actions, defects);
        if Self::should_run_halt_semantic_support(&defects) {
            let semantic_defects = crate::cortical::semantic_support::semantic_support_defects(
                reasoning,
                &session.local_evidence,
            )
            .await;
            defects.extend(semantic_defects);
        }
        if !quotes_match(reasoning, |p| std::fs::read_to_string(p).ok()) {
            self.log(">> [HALT QUOTE GATE] Quoted code does not match file.".to_string());
            session.local_evidence.push_str(
                "\n[HALT_REJECTED] Quoted code differs from the file. Copy it exactly from READ_OK.\n",
            );
            return GateDecision::Return(CortexState::Strategize);
        }
        if defects.is_empty() {
            self.log("\x1b[1;36m>> [CRITIC BYPASS] Halt report passed deterministic symbol, substance and line-range checks; LLM critic skipped.\x1b[0m".to_string());
            return GateDecision::BypassExecute;
        }
        self.log(Self::format_halt_rejection_log(&defects));
        session.local_evidence.push_str(&Self::format_halt_rejection_evidence(&defects));
        let hint = Self::halt_pre_gate_hint(&defects);
        if !hint.is_empty() {
            session.local_evidence.push_str(hint);
        }
        GateDecision::Return(CortexState::Strategize)
    }

    fn critic_compile_gate(
        &mut self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
    ) -> GateDecision {
        use crate::cortical::compile_gate::{compile_gate, rust_parses, Gate, Proposal};
        if let [AgentAction::WriteFile { path, .. }] = actions {
            if crate::cortical::compile_gate::rewrites_patch_target(
                &session.contract.conditions,
                &session.local_evidence,
                path,
            ) {
                self.log(format!(
                    ">> [COMPILE GATE] Rejected: full rewrite of patch target {path}"
                ));
                session.local_evidence.push_str(&format!(
                    "[CRITIC_VETO] {path} already exists and requires diff_patch; do not use write_file on it.\n"
                ));
                return GateDecision::Return(CortexState::Strategize);
            }
        }
        if let [AgentAction::WriteFile { path, content, .. }] = actions {
            if let Some(want) = crate::cortical::compile_gate::wrong_initial_content(
                &session.contract.conditions,
                &session.local_evidence,
                &session.contract.objective,
                path,
                content,
            ) {
                self.log(format!(">> [COMPILE GATE] Rejected: wrong initial content for {path}"));
                session.local_evidence.push_str(&format!(
                    "[CRITIC_VETO] first write of {path} must be exactly the initial content, before any edit:\n{want}\n"
                ));
                return GateDecision::Return(CortexState::Strategize);
            }
        }
        if let [AgentAction::WriteFile { path, content, .. }] = actions {
            if let Some(err) = crate::cortical::compile_gate::data_parse_error(path, content) {
                self.log(format!(">> [COMPILE GATE] Rejected: {path} does not parse"));
                session
                    .local_evidence
                    .push_str(&format!("[CRITIC_VETO] content does not parse: {err}\n"));
                return GateDecision::Return(CortexState::Strategize);
            }
        }
        let (repairing, proposed) = match actions {
            [AgentAction::WriteFile { path, content, .. }] if path.ends_with(".rs") => {
                let disk = std::fs::read_to_string(path).ok();
                let broken = disk.as_deref().and_then(rust_parses) == Some(false);
                let required = session
                    .contract
                    .required_artifact_paths
                    .iter()
                    .any(|a| crate::evidence_paths::paths_equivalent(&a.path, path));
                let p = match rust_parses(content) {
                    Some(parses) => Proposal::Write {
                        parses,
                        changed: disk.as_deref() != Some(content.as_str()),
                    },
                    None => Proposal::Other,
                };
                (session.compile_remediation.is_active() && broken && required, p)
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
                GateDecision::BypassExecute
            }
            Gate::Reject(why) => {
                self.log(format!(">> [COMPILE GATE] Rejected: {}", why));
                session.local_evidence.push_str(&format!("[CRITIC_VETO] {}\n", why));
                if let [AgentAction::WriteFile { content, .. }] = actions {
                    if let Some(err) = crate::cortical::compile_gate::rust_parse_error(content) {
                        self.log(err.clone());
                        session.local_evidence.push_str(&format!("{}\n", err));
                    }
                }
                GateDecision::Return(CortexState::Strategize)
            }
            Gate::AskCritic => GateDecision::Continue,
        }
    }

    fn critic_error_line_gate(
        &mut self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
    ) -> Option<CortexState> {
        if !actions.iter().any(|a| matches!(a, AgentAction::Halt { .. })) {
            return None;
        }
        let mut reports: Vec<String> = session
            .contract
            .required_artifact_paths
            .iter()
            .filter(|a| crate::cortical::halt_claims::is_report_artifact(&a.path))
            .filter_map(|a| std::fs::read_to_string(&a.path).ok())
            .collect();
        if reports.is_empty() {
            reports.extend(actions.iter().filter_map(|a| match a {
                AgentAction::Halt { reasoning, .. } => Some(reasoning.clone()),
                _ => None,
            }));
        }
        let why = crate::cortical::terminal_gate::missing_first_error_line(
            &session.contract.objective,
            &session.local_evidence,
            &reports,
        )?;
        self.log(format!(">> [ERROR LINE GATE] {}", why));
        session.local_evidence.push_str(&format!("[CRITIC_VETO] {}\n", why));
        Some(CortexState::Strategize)
    }

    fn handle_critic_unavailable(
        &mut self,
        session: &mut EpistemicSession,
        actions: Vec<AgentAction>,
        proposal: String,
        belief: f32,
        error: anyhow::Error,
    ) -> Result<CortexState> {
        self.log(format!(
            "\x1b[33m>> [CRITIC BYPASS] Parser error ({}). Proceeding with execution.\x1b[0m",
            error
        ));
        if critic_unavailable_must_re_strategize(&actions) {
            session.local_evidence.push_str(&format!(
                "\n[CRITIC_UNAVAILABLE] Refused halt/mutation without a critic verdict ({}).\n",
                error
            ));
            let unavail =
                crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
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

    #[allow(clippy::too_many_arguments)]
    fn handle_critic_verdict(
        &mut self,
        turn: u32,
        session: &mut EpistemicSession,
        actions: Vec<AgentAction>,
        proposal: String,
        belief: f32,
        h_content: &str,
        patch_mutation_verified: bool,
        critic: crate::epistemic_engine::CriticResponse,
    ) -> Result<CortexState> {
        self.dump_debug(turn, "critic_output", &format!("{:?}", critic));
        self.log(format!(
            "\x1b[31m>> [CRITIC] Verdict:\x1b[0m {} (Modifier: {:.2})",
            critic.critique, critic.confidence_modifier
        ));

        let trimmed_critique = critic.critique.trim();
        if trimmed_critique.is_empty()
            || trimmed_critique == "Critic returned empty critique; failing closed."
        {
            return Ok(self.handle_empty_critic_response(session, belief));
        }

        let critic_text = critic.critique.to_ascii_lowercase();
        let action_is_halt = actions.iter().any(|a| matches!(a, AgentAction::Halt { .. }));
        if action_is_halt
            && (trimmed_critique.is_empty()
                || !critic.approved
                || critic.confidence_modifier < 0.0
                || critic_prose_signals_unverified(&critic_text))
        {
            self.log(
                "\x1b[1;31m>> [CRITIC HALT BARRIER] Rejecting HALT: critic did not cleanly approve verification.\x1b[0m"
                    .to_string(),
            );
            session.last_critic_rejected_actions =
                Some(actions.iter().map(crate::cortical::action_identity::action_key).collect());
            session.last_critic_rejected_at_evidence_len = Some(session.local_evidence.len());
            session.local_evidence.push_str(&format!(
                "\n[CRITIC_VETO] HALT blocked by verification barrier: {} [CRITIC_VETO_ACTION] Verify all cited files/lines and evidence before halting.\n",
                critic.critique.replace('\n', " ")
            ));
            return Ok(CortexState::Strategize);
        }

        let signals = critic_override_signals(session, &actions, h_content, &critic_text);
        let (_, _, _, _, _, action_is_write, strategy_is_write, _, _) = signals;
        if self.apply_critic_fact_override(
            session,
            &actions,
            h_content,
            critic.confidence_modifier,
            &critic.critique,
            signals,
            patch_mutation_verified,
        ) {
            return Ok(CortexState::Execute { actions, proposal, belief });
        }

        let clean_approval = critic.approved
            && critic.confidence_modifier > -0.25
            && !(action_is_write
                && critic.confidence_modifier < 0.0
                && (critic_text.contains("incomplete") || critic_text.contains("only writes")));
        if clean_approval || self.critic_self_consistent_approval(session, &proposal) {
            session.last_critic_rejected_actions = None;
            return Ok(CortexState::Execute { actions, proposal, belief });
        }

        Ok(self.register_critic_veto(
            session,
            &actions,
            h_content,
            strategy_is_write,
            &critic.critique,
        ))
    }

    fn handle_empty_critic_response(
        &mut self,
        session: &mut EpistemicSession,
        belief: f32,
    ) -> CortexState {
        session.last_critic_rejected_actions = None;
        session.last_critic_rejected_at_evidence_len = None;
        session.local_evidence.push_str(
            "\n[CRITIC_EMPTY] Critic returned empty response; retrying without repeat-veto lock or belief penalty.\n",
        );
        let clean = crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence);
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
            return CortexState::Fail { belief };
        }
        self.log(
            "\x1b[1;33m>> [CRITIC EMPTY] Empty critique ignored; re-strategizing without belief decay.\x1b[0m"
                .to_string(),
        );
        CortexState::Strategize
    }

    fn register_critic_veto(
        &mut self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
        h_content: &str,
        strategy_is_write: bool,
        critique: &str,
    ) -> CortexState {
        self.log(
            "\x1b[33m>> [DIALECTIC FEEDBACK] Veto registered in graph. Re-strategizing...\x1b[0m"
                .to_string(),
        );
        session.last_critic_rejected_actions =
            Some(actions.iter().map(crate::cortical::action_identity::action_key).collect());
        session.last_critic_rejected_at_evidence_len = Some(session.local_evidence.len());

        let critique_flat = critique.replace('\n', " ");
        let guarded_critique =
            sanitize_ungrounded_citation_veto(&critique_flat, &session.local_evidence);
        session.local_evidence.push_str(&format!(
            "\n[CRITIC_VETO] {} [CRITIC_VETO_ACTION] The rejected proposal MUST NOT be repeated. Select a materially different, mission-compliant action.\n",
            guarded_critique
        ));

        if let Some(h_id) = session.best_hypothesis_id {
            let live_hypotheses = session.graph.live_hypothesis_count();
            let obs_id = session.graph.add_node(
                NodeKind::Observation,
                &format!("[CRITIC_VETO] {}", critique),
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
                if is_edit_or_sole { 0.10 } else { 0.40 },
            );
            session.graph.propagate_beliefs();
        }
        CortexState::Strategize
    }
}

fn expected_failure_line(evidence: &str) -> Option<&str> {
    evidence
        .split("[CMD_ERR] Command: rustc ")
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .filter(|b| !b.lines().next().unwrap_or("").contains(['>', '|', ';', '&']))
        .find_map(|b| {
            b.lines().map(str::trim).find(|l| {
                l.starts_with("error")
                    && !(l.starts_with("error: couldn't read ")
                        && l.contains("No such file or directory"))
            })
        })
}

fn quotes_match(halt: &str, read: impl Fn(&str) -> Option<String>) -> bool {
    let mut src: Option<String> = None;
    for line in halt.lines() {
        let t = line.trim();
        if let Some(p) = t.strip_prefix("[EVIDENCE FROM ").and_then(|s| s.strip_suffix(']')) {
            match read(p) {
                Some(s) => src = Some(s),
                None => return false,
            }
        } else if t.is_empty() || t.starts_with("Calling ") || t.starts_with('[') {
            src = None;
        } else if src.as_ref().is_some_and(|s| !s.contains(t)) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod gate_tests {
    #[test]
    fn rejects_invented_quote() {
        let file = |_: &str| Some("return \"Hello, \" + name + \"!\"".to_string());
        assert!(!super::quotes_match("[EVIDENCE FROM a.py]\nreturn f\"Hello, {name}!\"", file));
        assert!(super::quotes_match(
            "[EVIDENCE FROM a.py]\nreturn \"Hello, \" + name + \"!\"",
            file
        ));
    }

    #[test]
    fn expected_failure_line_ignores_os_error_2_and_picks_latest() {
        let ev = concat!(
            "[CMD_ERR] Command: rustc tmp/stress/a6/broken.rs\n",
            "STDERR:\n",
            "error: couldn't read `tmp/stress/a6/broken.rs`: No such file or directory (os error 2)\n",
            "[CMD_ERR] Command: rustc tmp/stress/a6/broken.rs\n",
            "STDERR:\n",
            "error[E0308]: mismatched types\n",
        );
        assert_eq!(super::expected_failure_line(ev), Some("error[E0308]: mismatched types"));
    }
}
