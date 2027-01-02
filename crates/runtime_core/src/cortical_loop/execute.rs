//! CorticalLoop::handle_execute (post-execution checks split into sibling submodules).

use super::*;

#[path = "conformance_context/mod.rs"]
mod conformance_context;
#[path = "execute_conformance.rs"]
mod execute_conformance;
#[path = "execute_oscillation.rs"]
mod execute_oscillation;
#[path = "execute_report_check.rs"]
mod execute_report_check;

use conformance_context::{
    build_write_conformance_repair_guidance, enrich_conformance_slice_with_context,
    extract_numbered_failure_slices, non_python_deliverable_defects, summarize_conf_reason,
};
use execute_oscillation::normalized_code_state_hash;

struct ExecuteBatchState {
    latest_evidence: String,
    turn_typed_evidence: Vec<crate::evidence_adapter::TypedEvidenceRecord>,
    executed_actions: Vec<String>,
    mutation_paths: Vec<String>,
    last_is_halt: bool,
    rust_files_mutated: bool,
    pre_turn_file_contents: std::collections::HashMap<String, Option<String>>,
}

fn attempted_action_path(action: &AgentAction) -> Option<String> {
    match action {
        AgentAction::ReadFile { _thought_process: None, path, .. }
        | AgentAction::ReadFileChunk { _thought_process: None, path, .. }
        | AgentAction::WriteFile { _thought_process: None, path, .. }
        | AgentAction::DiffPatch { _thought_process: None, path, .. }
        | AgentAction::ReplaceLines { _thought_process: None, path, .. }
        | AgentAction::ReadFunction { _thought_process: None, path, .. }
        | AgentAction::PatchFunction { _thought_process: None, path, .. } => {
            Some(path.trim().to_string())
        }
        _ => None,
    }
}

fn normalize_rel_path(path: &str) -> String {
    path.trim().trim_start_matches("./").to_string()
}

fn register_mutation_targets(action: &AgentAction, batch: &mut ExecuteBatchState) {
    if let AgentAction::AtomicPatch { _thought_process: None, patches, .. } = action {
        for p in patches {
            let norm = normalize_rel_path(&p.path);
            if !norm.is_empty() && !batch.mutation_paths.contains(&norm) {
                batch.mutation_paths.push(norm.clone());
            }
            if norm.ends_with(".rs") {
                batch.rust_files_mutated = true;
            }
        }
    }
    if let AgentAction::ExecuteCommand { _thought_process: None, command, .. } = action {
        // Only commands that can plausibly write count as .rs mutations.
        let scrubbed_cmd = command
            .replace("2>&1", "")
            .replace("&>/dev/null", "")
            .replace("2>/dev/null", "")
            .replace("> /dev/null", "")
            .replace(">/dev/null", "");
        let cmd_may_write = [
            ">",
            "sed -i",
            "tee ",
            "mv ",
            "cp ",
            "rm ",
            "patch ",
            "rustfmt",
            "cargo fix",
            "cargo fmt",
            "nexus_ast_tool",
        ]
        .iter()
        .any(|m| scrubbed_cmd.contains(m));
        for token in command.split_whitespace() {
            let clean = token.trim_matches(|c: char| {
                !c.is_alphanumeric() && c != '.' && c != '/' && c != '_' && c != '-'
            });
            let norm = normalize_rel_path(clean);
            if cmd_may_write && norm.len() > 3 && norm.ends_with(".rs") {
                if !batch.mutation_paths.contains(&norm) {
                    batch.mutation_paths.push(norm);
                }
                batch.rust_files_mutated = true;
            }
        }
    }
    let mutation_path = match action {
        AgentAction::WriteFile { _thought_process: None, path, .. }
        | AgentAction::DiffPatch { _thought_process: None, path, .. }
        | AgentAction::PatchFunction { _thought_process: None, path, .. }
        | AgentAction::ReplaceLines { _thought_process: None, path, .. } => {
            Some(normalize_rel_path(path))
        }
        AgentAction::SynthesizeReport { _thought_process: None, output_path, .. } => {
            Some(normalize_rel_path(output_path))
        }
        _ => None,
    };
    if let Some(path) = mutation_path {
        if !path.is_empty() && !batch.mutation_paths.contains(&path) {
            batch.mutation_paths.push(path.clone());
        }
        if path.ends_with(".rs") {
            batch.rust_files_mutated = true;
        }
    }
}

async fn snapshot_pre_turn_contents(
    action: &AgentAction,
    attempted_path: &Option<String>,
    pre_turn: &mut std::collections::HashMap<String, Option<String>>,
) {
    let mut snap_paths: Vec<String> = Vec::new();
    if matches!(
        action,
        AgentAction::WriteFile { _thought_process: None, .. }
            | AgentAction::DiffPatch { _thought_process: None, .. }
            | AgentAction::PatchFunction { _thought_process: None, .. }
            | AgentAction::ReplaceLines { _thought_process: None, .. }
    ) {
        if let Some(ref p) = attempted_path {
            snap_paths.push(p.clone());
        }
    } else if let AgentAction::AtomicPatch { _thought_process: None, patches, .. } = action {
        for patch in patches {
            snap_paths.push(patch.path.trim().to_string());
        }
    }
    for p in snap_paths {
        let p_key = p.trim().trim_start_matches("./").to_string();
        if let std::collections::hash_map::Entry::Vacant(e) = pre_turn.entry(p_key) {
            let existing = tokio::fs::read_to_string(&p).await.ok();
            e.insert(existing);
        }
    }
}

impl CorticalLoop {
    fn record_exec_journal_event(
        &self,
        session: &mut EpistemicSession,
        action_snapshot: &AgentAction,
        label: &str,
        proposal: &str,
        detail: &str,
    ) {
        let gov_out = crate::governance::protocol::record_boundary_event(
            action_snapshot,
            "cortical_execute",
            label,
            proposal,
            detail,
        );
        if let crate::journal::PersistState::Failed(err) = gov_out.journal_state {
            self.log(format!("\x1b[1;31m>> [JOURNAL_PERSIST_FAILED] {}: {}\x1b[0m", label, err));
            session
                .local_evidence
                .push_str(&format!("[JOURNAL_PERSIST_FAILED] {}: {}\n", label, err));
        }
    }

    fn enforce_execution_contract_guards(
        &self,
        session: &mut EpistemicSession,
        action: &AgentAction,
    ) -> bool {
        let forced_patch_repair_target = if !session.contract.read_only {
            match action {
                AgentAction::PatchFunction { path, .. }
                | AgentAction::ReplaceLines { path, .. }
                | AgentAction::DiffPatch { path, .. } => {
                    !crate::cortical::halt_claims::is_report_artifact(path)
                        && crate::cortical::recovery::patch_phase_forced_for_path(
                            &session.local_evidence,
                            path,
                        )
                }
                _ => false,
            }
        } else {
            false
        };
        let non_mutation_write_blocked = !session.contract.is_mutation_task
            && session.contract.required_artifact_paths.is_empty()
            && !forced_patch_repair_target
            && matches!(
                action,
                AgentAction::WriteFile { .. }
                    | AgentAction::PatchFunction { .. }
                    | AgentAction::ReplaceLines { .. }
                    | AgentAction::DiffPatch { .. }
                    | AgentAction::AtomicPatch { .. }
                    | AgentAction::SynthesizeReport { .. }
            );
        if non_mutation_write_blocked {
            self.log(format!(
                "\x1b[1;31m>> [NON-MUTATION VIOLATION]\x1b[0m Node contract has is_mutation_task=false and artifacts=[]; refusing write/patch action: {:?}",
                action
            ));
            session.local_evidence.push_str(
                "[NON_MUTATION_VIOLATION] This DAG node is read/verify-only (mutation=false, artifacts=[]). Do NOT write or patch files here; emit `halt` summarizing your own findings.\n",
            );
            return false;
        }
        if session.contract.read_only && crate::cortical::read_only_gate::violates_read_only(action)
        {
            let exec_is_provably_safe = matches!(
                action,
                AgentAction::ExecuteCommand { _thought_process: None, command, .. }
                    if crate::cortical::read_only_gate::is_read_only_safe_command(command)
            );
            let is_required_report_write = match action {
                AgentAction::WriteFile { _thought_process: None, path, .. }
                | AgentAction::SynthesizeReport {
                    _thought_process: None, output_path: path, ..
                } => {
                    let p = path.trim();
                    !p.ends_with(".rs")
                        && session
                            .contract
                            .required_artifact_paths
                            .iter()
                            .any(|a| crate::evidence_paths::paths_equivalent(&a.path, p))
                }
                _ => false,
            };
            if !exec_is_provably_safe && !is_required_report_write {
                self.log(format!(
                    "\x1b[1;31m>> [READ-ONLY VIOLATION]\x1b[0m Mission declares read-only intent; refusing mutation action: {:?}",
                    action
                ));
                session.local_evidence.push_str(
                    "[READ_ONLY_VIOLATION] Mission is READ-ONLY. Write/patch/synthesize actions are not permitted. Provide the audit findings as a halt action instead.\n",
                );
                if let Some(h_id) = session.best_hypothesis_id {
                    let obs_id = session.graph.add_node(
                        NodeKind::Observation,
                        "[READ_ONLY_VIOLATION] Write action refused by READ-ONLY contract.",
                        1.0,
                        50,
                    );
                    session.graph.add_edge(obs_id, h_id, EdgeRelation::Contradicts, 0.50);
                    session.graph.propagate_beliefs();
                }
                return false;
            }
        }
        let unbindable_effectful = session.contract.conditions.iter().any(|c| {
            matches!(
                c,
                crate::completion_engine::CompletionCondition::CommandExecutionVerified { command }
                    if command == crate::contract_status::UNBINDABLE_EFFECTFUL_COMMAND
            )
        });
        if unbindable_effectful {
            let allowed_recon = match action {
                AgentAction::ReadFile { .. }
                | AgentAction::ReadFileChunk { .. }
                | AgentAction::ReadFunction { .. }
                | AgentAction::SearchCode { .. }
                | AgentAction::SearchMemory { .. }
                | AgentAction::Halt { .. } => true,
                AgentAction::ExecuteCommand { command, .. } => {
                    crate::cortical::read_only_gate::is_read_only_safe_command(command)
                }
                _ => false,
            };
            if !allowed_recon {
                self.log(format!(
                    "\x1b[1;31m>> [UNBINDABLE EFFECTFUL GUARD]\x1b[0m Refusing ungrounded non-read-only action under unbindable effectful contract: {:?}",
                    action
                ));
                session.local_evidence.push_str(
                    "[ACTION_GATE_SECURITY_VIOLATION] Unbindable effectful objective: cannot execute non-read-only or external deployment/mutation command without explicit command binding and grounded evidence.\n",
                );
                return false;
            }
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_single_action(
        &self,
        executor: &mut RoboticExecutor,
        session: &mut EpistemicSession,
        action: AgentAction,
        proposal: &str,
        belief: f32,
        batch: &mut ExecuteBatchState,
    ) -> Result<()> {
        if !self.enforce_execution_contract_guards(session, &action) {
            return Ok(());
        }
        if let AgentAction::ExecuteCommand { _thought_process: None, command, .. } = &action {
            if command.trim() == "execute_command" {
                session.local_evidence.push_str(
                    "[ACTION FAILED] Invalid literal command `execute_command`; supply the concrete bash command from OBJECTIVE.\n",
                );
                return Ok(());
            }
        }

        let intent = IntentContract::new(proposal, belief);
        let capability = capability_for(&action);

        let action_is_halt = matches!(&action, AgentAction::Halt { _thought_process: None, .. });
        let executed_action_json = serde_json::to_string(&action)
            .map_err(|e| anyhow::anyhow!("Failed to serialize executed AgentAction: {}", e))?;
        let action_snapshot = action.clone();
        let action_key = crate::cortical::critic_filter::attempt_key(session, &action);
        let attempted_path = attempted_action_path(&action);
        snapshot_pre_turn_contents(&action, &attempted_path, &mut batch.pre_turn_file_contents)
            .await;

        let motor_cmd = match MotorCortex::translate(
            &intent,
            None,
            action.clone(),
            capability,
            proposal.to_string(),
        ) {
            Ok(command) => command,
            Err(error) => {
                self.record_translation_rejection(
                    session,
                    &action_snapshot,
                    proposal,
                    &error,
                    batch,
                );
                return Ok(());
            }
        };

        if let Err(gate_err) = self
            .action_gate
            .approve_with_forced_search(&motor_cmd, &session.local_evidence)
            .and_then(|()| {
                crate::action_gate::check_expected_failure_action(
                    &session.contract.conditions,
                    &motor_cmd.action,
                )
            })
        {
            self.record_action_gate_denial(session, &action_snapshot, proposal, &gate_err);
            return Ok(());
        }

        let mutation_paths_checkpoint = batch.mutation_paths.len();
        let rust_files_mutated_checkpoint = batch.rust_files_mutated;
        register_mutation_targets(&action_snapshot, batch);

        let mut newly_snapshotted = Vec::new();
        for path in &batch.mutation_paths[mutation_paths_checkpoint..] {
            if !session.mutation_snapshots.contains_key(path) {
                session
                    .mutation_snapshots
                    .insert(path.clone(), crate::revert::MutationSnapshot::capture(path));
                newly_snapshotted.push(path.clone());
            }
        }

        // ActionGate approved: record attempt before execution so blocked actions never leak.
        session.record_global_action_attempt(&action_key);
        session.record_action_attempt(&action);
        batch.executed_actions.push(executed_action_json);
        self.record_exec_journal_event(
            session,
            &action_snapshot,
            "exec:approved_attempt",
            proposal,
            "ActionGate approved; dispatching to RoboticExecutor",
        );

        let (evidence, rollback_mutation) = self
            .dispatch_motor_command(
                executor,
                session,
                motor_cmd,
                &action_snapshot,
                proposal,
                &attempted_path,
                action_is_halt,
                batch,
            )
            .await;
        if rollback_mutation {
            for path in newly_snapshotted {
                if !session.active_mutation_paths.contains(&path) {
                    session.mutation_snapshots.remove(&path);
                }
            }
            batch.mutation_paths.truncate(mutation_paths_checkpoint);
            batch.rust_files_mutated = rust_files_mutated_checkpoint;
        }
        self.record_acquired_evidence(session, &action_snapshot, evidence, batch);
        Ok(())
    }

    fn record_translation_rejection(
        &self,
        session: &mut EpistemicSession,
        action_snapshot: &AgentAction,
        proposal: &str,
        error: &str,
        batch: &mut ExecuteBatchState,
    ) {
        let evidence = format!("[ACTION_TRANSLATION_REJECTED] {}", error);
        self.log(format!("\x1b[1;31m>> {}\x1b[0m", evidence));
        self.record_exec_journal_event(
            session,
            action_snapshot,
            "exec:translation_rejected",
            proposal,
            &evidence,
        );
        self.append_typed_and_raw_evidence(session, action_snapshot, &evidence, batch);
    }

    fn record_action_gate_denial(
        &self,
        session: &mut EpistemicSession,
        action_snapshot: &AgentAction,
        proposal: &str,
        gate_err: &anyhow::Error,
    ) {
        self.log(format!("\x1b[1;31m>> [ACTION GATE REJECTED]: {}\x1b[0m", gate_err));
        session.local_evidence.push_str(&format!("[ACTION_GATE_BLOCKED] {}\n", gate_err));
        self.record_exec_journal_event(
            session,
            action_snapshot,
            "exec:action_gate_denied",
            proposal,
            &gate_err.to_string(),
        );
        if let Some(h_id) = session.best_hypothesis_id {
            let obs_id = session.graph.add_node(
                NodeKind::Observation,
                &format!("[ACTION_GATE_BLOCKED] {}", gate_err),
                1.0,
                50,
            );
            session.graph.add_edge(obs_id, h_id, EdgeRelation::Contradicts, 0.50);
            session.graph.propagate_beliefs();
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn dispatch_motor_command(
        &self,
        executor: &mut RoboticExecutor,
        session: &mut EpistemicSession,
        motor_cmd: crate::motor_cortex::MotorCommand,
        action_snapshot: &AgentAction,
        proposal: &str,
        attempted_path: &Option<String>,
        action_is_halt: bool,
        batch: &mut ExecuteBatchState,
    ) -> (String, bool) {
        self.log(
            "\x1b[35m>> [MOTOR CORTEX] Emitting authorized MotorCommand to RoboticExecutor...\x1b[0m"
                .to_string(),
        );
        let noop_ok = if crate::completion_engine::mission_allows_conditional_noop(
            &session.contract.objective,
        ) {
            if let AgentAction::DiffPatch { path, search, replace, .. } = action_snapshot {
                if crate::evidence_paths::read_path_satisfied(&session.local_evidence, path)
                    && !search.trim().is_empty()
                    && crate::diff::strip_view_prefixes(search).replace("\r\n", "\n")
                        == crate::diff::strip_view_prefixes(replace).replace("\r\n", "\n")
                {
                    executor.verify_diff_patch_noop(path, search, replace).await.ok().flatten()
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let exec_res = match noop_ok {
            Some(ev) => Ok(ev),
            None => {
                executor
                    .execute_motor_command(
                        motor_cmd,
                        self.memory.clone(),
                        self.vmo_state.clone(),
                        self.dist.clone(),
                    )
                    .await
            }
        };
        match exec_res {
            Ok(ev) => {
                let ev_trim = ev.trim_start();
                let rejected = ev_trim
                    .starts_with(crate::evidence_markers::tag::REPLACE_LINES_REJECTED)
                    || ev_trim.starts_with(crate::evidence_markers::tag::DIFF_PATCH_REJECTED)
                    || ev_trim.starts_with(crate::evidence_markers::tag::ACTION_FAILED);
                let outcome_label =
                    if rejected { "exec:outcome_rejected" } else { "exec:outcome_ok" };
                self.record_exec_journal_event(
                    session,
                    action_snapshot,
                    outcome_label,
                    proposal,
                    ev_trim,
                );
                batch.last_is_halt = action_is_halt;
                (ev, rejected)
            }
            Err(e) => {
                let msg = match attempted_path {
                    Some(p) => format!("[ACTION FAILED] path={} OS rejected action: {}", p, e),
                    None => format!("[ACTION FAILED] OS rejected action: {}", e),
                };
                self.record_exec_journal_event(
                    session,
                    action_snapshot,
                    "exec:outcome_failed",
                    proposal,
                    &msg,
                );
                (msg, true)
            }
        }
    }

    fn append_typed_and_raw_evidence(
        &self,
        session: &mut EpistemicSession,
        action_snapshot: &AgentAction,
        evidence: &str,
        batch: &mut ExecuteBatchState,
    ) {
        let typed_rec = crate::evidence_adapter::from_executed_action(action_snapshot, evidence);
        session.typed_evidence.push(typed_rec.clone());
        batch.turn_typed_evidence.push(typed_rec);
        batch.latest_evidence.push_str(evidence);
        batch.latest_evidence.push('\n');
        session.local_evidence.push_str(evidence);
        session.local_evidence.push('\n');
    }

    fn record_acquired_evidence(
        &self,
        session: &mut EpistemicSession,
        action_snapshot: &AgentAction,
        evidence: String,
        batch: &mut ExecuteBatchState,
    ) {
        self.append_typed_and_raw_evidence(session, action_snapshot, &evidence, batch);
        let preview = evidence.lines().take(5).collect::<Vec<_>>().join("\n");
        self.log(format!("\x1b[32m>> [EVIDENCE ACQUIRED]\x1b[0m\n{}", preview));
    }

    pub(super) async fn handle_execute(
        &mut self,
        session: &mut EpistemicSession,
        actions: Vec<AgentAction>,
        proposal: String,
        belief: f32,
    ) -> Result<CortexState> {
        let session_episode = EpisodeContext {
            session_id: Some(session.session_id.to_string()),
            plan_id: self.episode.plan_id.clone(),
            task_id: self.episode.task_id.clone(),
            mission_id: self.episode.mission_id.clone(),
        };
        let mut executor = RoboticExecutor::new(self.api_key.clone());
        executor.episode = session_episode;
        let pre_write_corpus = session.local_evidence.clone();
        let evidence_checkpoint = session.local_evidence.len();
        let mut batch = ExecuteBatchState {
            latest_evidence: String::new(),
            turn_typed_evidence: Vec::new(),
            executed_actions: Vec::new(),
            mutation_paths: Vec::new(),
            last_is_halt: false,
            rust_files_mutated: false,
            pre_turn_file_contents: std::collections::HashMap::new(),
        };

        let mut actions = actions;
        for action in &mut actions {
            if let AgentAction::WriteFile { path, content, .. } = action {
                if path.trim().ends_with(".md") {
                    *content = crate::cortical::verify_stamp::stamp_unverified(
                        content,
                        &session.local_evidence,
                    );
                }
            }
        }

        for action in actions {
            self.execute_single_action(
                &mut executor,
                session,
                action,
                &proposal,
                belief,
                &mut batch,
            )
            .await?;
        }

        Self::record_path_not_found_belief(session, &batch.latest_evidence);

        if let Some(state) = self
            .check_conformance_oscillation(
                session,
                &batch.pre_turn_file_contents,
                &mut batch.mutation_paths,
                &mut batch.latest_evidence,
            )
            .await
        {
            return Ok(state);
        }

        if let Some(state) = self
            .post_write_conformance_gate(session, &batch.mutation_paths, &batch.latest_evidence)
            .await
        {
            return Ok(state);
        }

        if let Some(state) = self
            .report_write_consistency_gate(
                session,
                &batch.mutation_paths,
                &pre_write_corpus,
                &batch.latest_evidence,
            )
            .await
        {
            return Ok(state);
        }

        if batch.latest_evidence.trim().is_empty() {
            return Ok(CortexState::Strategize);
        }

        let mutation_paths: Vec<_> = batch
            .mutation_paths
            .iter()
            .filter(|p| std::path::Path::new(*p).extension().map(|e| e == "rs").unwrap_or(false))
            .cloned()
            .collect();
        let rust_files_mutated = batch.rust_files_mutated && !mutation_paths.is_empty();

        if rust_files_mutated {
            match self
                .verify_and_reconcile_compiler(
                    session,
                    &mutation_paths,
                    evidence_checkpoint,
                    &mut batch.latest_evidence,
                )
                .await?
            {
                CompilerVerificationOutcome::Passed => {}
                CompilerVerificationOutcome::NeedsStrategize => {
                    return Ok(CortexState::Strategize);
                }
            }
        }

        Ok(CortexState::Evaluate {
            evidence: batch.latest_evidence,
            executed_action: batch.executed_actions.join("\n"),
            belief,
            is_halt_action: batch.last_is_halt,
            mutation_path: mutation_paths.last().cloned(),
            typed_evidence: batch.turn_typed_evidence,
        })
    }
}
