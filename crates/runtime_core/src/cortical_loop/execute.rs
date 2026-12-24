//! CorticalLoop::handle_execute (post-execution checks split into sibling submodules).

use super::*;

#[path = "conformance_context.rs"]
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

impl CorticalLoop {
    pub(super) async fn handle_execute(
        &mut self,
        session: &mut EpistemicSession,
        actions: Vec<AgentAction>,
        proposal: String,
        belief: f32,
    ) -> Result<CortexState> {
        // Session-scoped episode. session_id comes from the active
        // EpistemicSession; plan_id/task_id come from the
        // caller-set self.episode.
        let session_episode = EpisodeContext {
            session_id: Some(session.session_id.to_string()),
            plan_id: self.episode.plan_id.clone(),
            task_id: self.episode.task_id.clone(),
            mission_id: self.episode.mission_id.clone(),
        };
        let mut executor = RoboticExecutor::new(self.api_key.clone());
        executor.episode = session_episode;
        let mut latest_evidence = String::new();
        let mut turn_typed_evidence: Vec<crate::evidence_adapter::TypedEvidenceRecord> = Vec::new();
        let mut executed_actions: Vec<String> = Vec::new();
        let mut mutation_paths: Vec<String> = Vec::new();
        let pre_write_corpus = session.local_evidence.clone();
        let mut last_is_halt = false;
        let mut rust_files_mutated = false;
        let evidence_checkpoint = session.local_evidence.len();
        let mut pre_turn_file_contents: std::collections::HashMap<String, Option<String>> =
            std::collections::HashMap::new();

        for action in actions {
            // READ-ONLY MISSION ENFORCEMENT (absolute).
            //
            // When the mission contract declares read-only intent, refuse
            // every action that could mutate the substrate -- before the
            // ActionGate is consulted. This is an absolute block: it does
            // not depend on the strategist's proposal, the critic's
            // approval, or the planner's DAG shape. A mission that
            // declares read-only intent cannot write, patch, or
            // synthesize, regardless of what later task text says.
            //
            // The pattern is the same as the ActionGate rejection path a
            // few lines below: log, push evidence, decay belief, and
            // continue to the next action. If every action in the batch
            // is refused, `latest_evidence` stays empty and the loop
            // returns to Strategize without executing anything.
            let non_mutation_write_blocked = !session.contract.is_mutation_task
                && session.contract.required_artifact_paths.is_empty()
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
                continue;
            }
            if session.contract.read_only
                && crate::cortical::read_only_gate::violates_read_only(&action)
            {
                // A read-only mission forbids mutations of the substrate.
                // It does NOT forbid running read-only commands. `git status`,
                // `git log`, `git branch`, `git rev-parse`, `find`, `cat`,
                // `grep`, `ls`, `head`, `tail`, `wc`, `sort` are the very
                // operations a read-only audit needs to gather evidence.
                // `is_read_only_safe_command` statically analyzes a shell
                // command (segmenting on pipes/&&/||, checking the first token
                // against SAFE_COMMANDS, and checking git subcommands against
                // SAFE_GIT, with flag-level escapes like --output refused).
                // Only when that analysis says the command is safe do we
                // exempt the action from this violation block.
                //
                // Root cause of the 2026-10-25 crate-audit Stage A abort:
                // Stage A requires `git status`, `git branch`, `git rev-parse`;
                // the gate refused all three as read-only violations because
                // it classified every ExecuteCommand as mutating regardless
                // of the actual command text.
                let exec_is_provably_safe = matches!(
                    &action,
                    AgentAction::ExecuteCommand { _thought_process: None, command, .. }
                        if crate::cortical::read_only_gate::is_read_only_safe_command(command)
                );
                // FOREVER FIX: a required report write (non-.rs, in
                // required_artifact_paths) is not a read-only violation.
                // The read-only guard protects source; it does not forbid
                // producing the audit deliverable the contract itself demands.
                let is_required_report_write = match &action {
                    AgentAction::WriteFile { _thought_process: None, path, .. }
                    | AgentAction::SynthesizeReport {
                        _thought_process: None,
                        output_path: path,
                        ..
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
                    continue;
                }
                // else: provably-safe read-only ExecuteCommand — fall through
                // and let the executor run it.
            }

            let intent = IntentContract::new(&proposal, belief);
            let capability = capability_for(&action);

            // Candidate paths are scoped to this action. They are
            // rolled back if the action is rejected or execution fails.
            let mutation_paths_checkpoint = mutation_paths.len();
            let rust_files_mutated_checkpoint = rust_files_mutated;

            if let AgentAction::AtomicPatch { _thought_process: None, patches, .. } = &action {
                for p in patches {
                    mutation_paths.push(p.path.clone());
                    if p.path.ends_with(".rs") {
                        rust_files_mutated = true;
                    }
                }
            }

            if let AgentAction::ExecuteCommand { _thought_process: None, command, .. } = &action {
                if command.trim() == "execute_command" {
                    session.local_evidence.push_str(
                        "[ACTION FAILED] Invalid literal command `execute_command`; supply the concrete bash command from OBJECTIVE.\n"
                    );
                    continue;
                }
                // Defensive: an arbitrary shell command (e.g. invoking an external
                // tool like nexus_ast_tool) can mutate a .rs file without going
                // through any recognized AgentAction write variant. If the command
                // string references a .rs path, treat it as a possible Rust
                // mutation so the compiler-critic gate below still runs -- silent
                // corruption from an external tool must not skip verification
                // just because it didn't arrive as a WriteFile/DiffPatch/etc.
                // Only commands that can plausibly write count as mutations.
                // Read-only commands (find, grep, cat, ls) that merely name a
                // .rs file or glob must not trigger compiler verification.
                // Discard-redirects are not writes: `2>/dev/null` contains ">".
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
                    if cmd_may_write && clean.len() > 3 && clean.ends_with(".rs") {
                        mutation_paths.push(clean.to_string());
                        rust_files_mutated = true;
                    }
                }
            }
            let mutation_path = match &action {
                AgentAction::WriteFile { _thought_process: None, path, .. }
                | AgentAction::DiffPatch { _thought_process: None, path, .. }
                | AgentAction::PatchFunction { _thought_process: None, path, .. }
                | AgentAction::ReplaceLines { _thought_process: None, path, .. } => {
                    Some(path.clone())
                }
                AgentAction::SynthesizeReport { _thought_process: None, output_path, .. } => {
                    Some(output_path.clone())
                }
                _ => None,
            };

            if let Some(path) = mutation_path {
                if !mutation_paths.contains(&path) {
                    mutation_paths.push(path.clone());
                }
                if path.ends_with(".rs") {
                    rust_files_mutated = true;
                }
            }

            // Serialize the exact AgentAction before MotorCortex::translate()
            // consumes it. This is the authoritative action record that will
            // cross the execution/evaluation boundary.
            let action_is_halt =
                matches!(&action, AgentAction::Halt { _thought_process: None, .. });

            let executed_action_json = serde_json::to_string(&action)
                .map_err(|e| anyhow::anyhow!("Failed to serialize executed AgentAction: {}", e))?;
            let action_snapshot = action.clone();

            // Build the canonical action key before MotorCortex::translate()
            // consumes the AgentAction.
            let action_key = crate::cortical::critic_filter::attempt_key(session, &action);

            // Captured before the move below so a failed execution's error
            // string can be scoped to the attempted path (see error-arm
            // usage further down). Path-scoping lets downstream path-bound
            // completion conditions (e.g. ReadPathAcquired) recognize a
            // confirmed-absent target as valid inspection evidence.
            let attempted_path: Option<String> = match &action {
                AgentAction::ReadFile { _thought_process: None, path, .. }
                | AgentAction::ReadFileChunk { _thought_process: None, path, .. }
                | AgentAction::WriteFile { _thought_process: None, path, .. }
                | AgentAction::DiffPatch { _thought_process: None, path, .. }
                | AgentAction::ReplaceLines { _thought_process: None, path, .. } => {
                    Some(path.trim().to_string())
                }
                AgentAction::ReadFunction { _thought_process: None, path, .. }
                | AgentAction::PatchFunction { _thought_process: None, path, .. } => {
                    Some(path.trim().to_string())
                }
                _ => None,
            };

            let mut snap_paths: Vec<String> = Vec::new();
            if matches!(
                &action,
                AgentAction::WriteFile { _thought_process: None, .. }
                    | AgentAction::DiffPatch { _thought_process: None, .. }
                    | AgentAction::PatchFunction { _thought_process: None, .. }
                    | AgentAction::ReplaceLines { _thought_process: None, .. }
            ) {
                if let Some(ref p) = attempted_path {
                    snap_paths.push(p.clone());
                }
            } else if let AgentAction::AtomicPatch { _thought_process: None, patches, .. } = &action
            {
                for patch in patches {
                    snap_paths.push(patch.path.trim().to_string());
                }
            }
            for p in snap_paths {
                let p_key = p.trim().trim_start_matches("./").to_string();
                if let std::collections::hash_map::Entry::Vacant(e) =
                    pre_turn_file_contents.entry(p_key)
                {
                    let existing = tokio::fs::read_to_string(&p).await.ok();
                    e.insert(existing);
                }
            }

            let motor_cmd = match MotorCortex::translate(
                &intent,
                None,
                action.clone(),
                capability,
                proposal.clone(),
            ) {
                Ok(command) => command,
                Err(error) => {
                    mutation_paths.truncate(mutation_paths_checkpoint);
                    rust_files_mutated = rust_files_mutated_checkpoint;

                    let evidence = format!("[ACTION_TRANSLATION_REJECTED] {}", error);
                    self.log(format!("\x1b[1;31m>> {}\x1b[0m", evidence));
                    let gov_out = crate::governance::protocol::record_boundary_event(
                        &action_snapshot,
                        "cortical_execute",
                        "exec:translation_rejected",
                        &proposal,
                        &evidence,
                    );
                    if let crate::journal::PersistState::Failed(err) = gov_out.journal_state {
                        self.log(format!("\x1b[1;31m>> [JOURNAL_PERSIST_FAILED] exec:translation_rejected: {}\x1b[0m", err));
                        session.local_evidence.push_str(&format!(
                            "[JOURNAL_PERSIST_FAILED] exec:translation_rejected: {}\n",
                            err
                        ));
                    }

                    let typed_rec =
                        crate::evidence_adapter::from_executed_action(&action_snapshot, &evidence);
                    session.typed_evidence.push(typed_rec.clone());
                    turn_typed_evidence.push(typed_rec);

                    latest_evidence.push_str(&evidence);
                    latest_evidence.push('\n');
                    session.local_evidence.push_str(&evidence);
                    session.local_evidence.push('\n');

                    continue;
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
                mutation_paths.truncate(mutation_paths_checkpoint);
                rust_files_mutated = rust_files_mutated_checkpoint;
                self.log(format!("\x1b[1;31m>> [ACTION GATE REJECTED]: {}\x1b[0m", gate_err));
                session.local_evidence.push_str(&format!("[ACTION_GATE_BLOCKED] {}\n", gate_err));
                let gov_out = crate::governance::protocol::record_boundary_event(
                    &action_snapshot,
                    "cortical_execute",
                    "exec:action_gate_denied",
                    &proposal,
                    &gate_err.to_string(),
                );
                if let crate::journal::PersistState::Failed(err) = gov_out.journal_state {
                    self.log(format!(
                        "\x1b[1;31m>> [JOURNAL_PERSIST_FAILED] exec:action_gate_denied: {}\x1b[0m",
                        err
                    ));
                    session.local_evidence.push_str(&format!(
                        "[JOURNAL_PERSIST_FAILED] exec:action_gate_denied: {}\n",
                        err
                    ));
                }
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
                continue;
            }

            // The ActionGate has approved this exact action.
            // Record both:
            //   1. the canonical anti-loop attempt
            //   2. the exact serialized action crossing the physical boundary
            //
            // IMPORTANT: this happens AFTER the gate and immediately before
            // execution. A blocked action is therefore never presented to the
            // evaluator as executed.
            session.record_global_action_attempt(&action_key);
            // BUG-17: log the action itself so the code-shift listener
            // can answer "did we touch path P?" without parsing a hash.
            // Without this call, `executed_action_log` stays empty and
            // every self-write is misclassified as an external shift.
            session.record_action_attempt(&action);
            executed_actions.push(executed_action_json);
            let gov_attempt = crate::governance::protocol::record_boundary_event(
                &action_snapshot,
                "cortical_execute",
                "exec:approved_attempt",
                &proposal,
                "ActionGate approved; dispatching to RoboticExecutor",
            );
            if let crate::journal::PersistState::Failed(err) = gov_attempt.journal_state {
                self.log(format!(
                    "\x1b[1;31m>> [JOURNAL_PERSIST_FAILED] exec:approved_attempt: {}\x1b[0m",
                    err
                ));
                session.local_evidence.push_str(&format!(
                    "[JOURNAL_PERSIST_FAILED] exec:approved_attempt: {}\n",
                    err
                ));
            }

            self.log("\x1b[35m>> [MOTOR CORTEX] Emitting authorized MotorCommand to RoboticExecutor...\x1b[0m".to_string());
            let evidence = match executor
                .execute_motor_command(
                    motor_cmd,
                    self.memory.clone(),
                    self.vmo_state.clone(),
                    self.dist.clone(),
                )
                .await
            {
                Ok(ev) => {
                    let ev_trim = ev.trim_start();
                    let rejected = ev_trim
                        .starts_with(crate::evidence_markers::tag::REPLACE_LINES_REJECTED)
                        || ev_trim.starts_with(crate::evidence_markers::tag::DIFF_PATCH_REJECTED);
                    if rejected {
                        mutation_paths.truncate(mutation_paths_checkpoint);
                        rust_files_mutated = rust_files_mutated_checkpoint;
                    }
                    let outcome_label =
                        if rejected { "exec:outcome_rejected" } else { "exec:outcome_ok" };
                    let gov_done = crate::governance::protocol::record_boundary_event(
                        &action_snapshot,
                        "cortical_execute",
                        outcome_label,
                        &proposal,
                        ev_trim,
                    );
                    if let crate::journal::PersistState::Failed(err) = gov_done.journal_state {
                        self.log(format!(
                            "\x1b[1;31m>> [JOURNAL_PERSIST_FAILED] {}: {}\x1b[0m",
                            outcome_label, err
                        ));
                        session.local_evidence.push_str(&format!(
                            "[JOURNAL_PERSIST_FAILED] {}: {}\n",
                            outcome_label, err
                        ));
                    }
                    // The latest successfully executed action determines
                    // whether this batch ended with a HALT action.
                    last_is_halt = action_is_halt;
                    ev
                }
                Err(e) => {
                    // The executor did not confirm success. Discard this
                    // action's candidate paths so they cannot independently
                    // trigger compilation or become a revert target.
                    mutation_paths.truncate(mutation_paths_checkpoint);
                    rust_files_mutated = rust_files_mutated_checkpoint;

                    let msg = match &attempted_path {
                        Some(p) => format!("[ACTION FAILED] path={} OS rejected action: {}", p, e),
                        None => format!("[ACTION FAILED] OS rejected action: {}", e),
                    };
                    let gov_done = crate::governance::protocol::record_boundary_event(
                        &action_snapshot,
                        "cortical_execute",
                        "exec:outcome_failed",
                        &proposal,
                        &msg,
                    );
                    if let crate::journal::PersistState::Failed(err) = gov_done.journal_state {
                        self.log(format!(
                            "\x1b[1;31m>> [JOURNAL_PERSIST_FAILED] exec:outcome_failed: {}\x1b[0m",
                            err
                        ));
                        session.local_evidence.push_str(&format!(
                            "[JOURNAL_PERSIST_FAILED] exec:outcome_failed: {}\n",
                            err
                        ));
                    }
                    msg
                }
            };

            let typed_rec =
                crate::evidence_adapter::from_executed_action(&action_snapshot, &evidence);
            session.typed_evidence.push(typed_rec.clone());
            turn_typed_evidence.push(typed_rec);

            latest_evidence.push_str(&evidence);
            latest_evidence.push('\n');
            session.local_evidence.push_str(&evidence);
            session.local_evidence.push('\n');

            let preview = evidence.lines().take(5).collect::<Vec<_>>().join("\n");
            self.log(format!("\x1b[32m>> [EVIDENCE ACQUIRED]\x1b[0m\n{}", preview));
        }

        Self::record_path_not_found_belief(session, &latest_evidence);

        if let Some(state) = self
            .check_conformance_oscillation(
                session,
                &pre_turn_file_contents,
                &mut mutation_paths,
                &mut latest_evidence,
            )
            .await
        {
            return Ok(state);
        }

        if let Some(state) = self
            .post_write_conformance_gate(session, &mutation_paths, &latest_evidence)
            .await
        {
            return Ok(state);
        }

        if let Some(state) = self
            .report_write_consistency_gate(
                session,
                &mutation_paths,
                &pre_write_corpus,
                &latest_evidence,
            )
            .await
        {
            return Ok(state);
        }

        if latest_evidence.trim().is_empty() {
            return Ok(CortexState::Strategize);
        }

        // Guard: only genuine *.rs file paths may trigger compiler verification.
        // Command text such as `find . -name "*.rs"` must not register as a mutation.
        let mutation_paths: Vec<_> = mutation_paths
            .iter()
            .filter(|p| {
                let pp = std::path::Path::new(*p);
                pp.extension().map(|e| e == "rs").unwrap_or(false)
            })
            .cloned()
            .collect();
        let rust_files_mutated = rust_files_mutated && !mutation_paths.is_empty();

        if rust_files_mutated {
            match self
                .verify_and_reconcile_compiler(
                    session,
                    &mutation_paths,
                    evidence_checkpoint,
                    &mut latest_evidence,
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
            evidence: latest_evidence,
            executed_action: executed_actions.join("\n"),
            belief,
            is_halt_action: last_is_halt,
            mutation_path: mutation_paths.last().cloned(),
            typed_evidence: turn_typed_evidence,
        })
    }
}
