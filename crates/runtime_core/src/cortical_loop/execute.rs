//! CorticalLoop::handle_execute (moved verbatim from cortical_loop.rs).

use super::*;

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
                    let rejected = ev_trim.starts_with("[REPLACE_LINES_REJECTED]")
                        || ev_trim.starts_with("[DIFF_PATCH_REJECTED]");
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

        // If an action failed with PATH_NOT_FOUND, prevent re-attempting that path.
        //
        // GUARD: this must not fire on evidence that IS a successful recon
        // result (e.g. SearchMemory/SearchCode/Read _OK] markers). Retrieved
        // document content can legitimately contain the literal string
        // "PATH_NOT_FOUND" as prose (e.g. an audit doc describing this
        // codebase's own error markers) without the action itself having
        // failed. Confirmed root cause of a false -0.90 Contradicts edge
        // permanently poisoning belief on a genuinely successful
        // SearchMemory hit (see BELIEF TRACE: edges=3->4, delta -0.85).
        let starts_with_success_marker = {
            let trimmed = latest_evidence.trim_start();
            trimmed.starts_with('[')
                && trimmed
                    .split(']')
                    .next()
                    .map(|m| m.trim_start_matches('[').ends_with("_OK"))
                    .unwrap_or(false)
        };

        if latest_evidence.contains("PATH_NOT_FOUND") && !starts_with_success_marker {
            if let Some(h_id) = session.best_hypothesis_id {
                let obj_lower = session.contract.objective.to_lowercase();
                let is_existence_check = obj_lower.contains("check for")
                    || obj_lower.contains("check whether")
                    || obj_lower.contains("legacy")
                    || obj_lower.contains("exists")
                    || obj_lower.contains("existence");

                if is_existence_check {
                    // Absence is the desired evidence for an existence-check objective.
                    let obs_id = session.graph.add_node(
                        NodeKind::Observation,
                        "[PATH_DOES_NOT_EXIST] Confirmed absence — this satisfies an existence-check objective. Do not retry the path; proceed with remaining required actions.",
                        1.0,
                        95,
                    );
                    // Prefer Supports if available; otherwise the observation alone is enough.
                    session.graph.add_edge(obs_id, h_id, EdgeRelation::Supports, 0.60);
                    session.graph.propagate_beliefs();
                } else {
                    let obs_id = session.graph.add_node(
                        NodeKind::Observation,
                        "[PATH_DOES_NOT_EXIST] The requested path does not exist on disk. Do NOT attempt to read it again. Proceed directly to synthesis with the data you already have.",
                        1.0,
                        95,
                    );
                    session.graph.add_edge(obs_id, h_id, EdgeRelation::Contradicts, 0.90);
                    session.graph.propagate_beliefs();
                }
            }
        }

        // OSCILLATION GUARD: reject mutations that revert a file back to an earlier
        // failing code state already recorded in [CONF_STATE_HASH:...].
        {
            let prior_conf_hashes: std::collections::HashSet<(String, String)> = session
                .local_evidence
                .lines()
                .filter_map(|l| l.trim_start().strip_prefix("[CONF_STATE_HASH:"))
                .filter_map(|rest| {
                    let inner = rest.strip_suffix(']')?;
                    let (path_part, hash_part) = inner.rsplit_once(':')?;
                    Some((path_part.to_string(), hash_part.to_string()))
                })
                .collect();
            let prior_conf_reasons: std::collections::HashMap<(String, String), String> = session
                .local_evidence
                .lines()
                .filter_map(|l| l.trim_start().strip_prefix("[CONF_STATE_REASON:"))
                .filter_map(|rest| {
                    let inner = rest.strip_suffix(']')?;
                    let mut parts = inner.splitn(3, ':');
                    let path_part = parts.next()?;
                    let hash_part = parts.next()?;
                    let reason_part = parts.next()?;
                    Some(((path_part.to_string(), hash_part.to_string()), reason_part.to_string()))
                })
                .collect();
            if !prior_conf_hashes.is_empty() && !mutation_paths.is_empty() {
                let mut reverted_paths: Vec<String> = Vec::new();
                for p in &mutation_paths {
                    if !(p.ends_with(".py")
                        || p.ends_with(".rs")
                        || p.ends_with(".ts")
                        || p.ends_with(".js"))
                    {
                        continue;
                    }
                    let Ok(new_content) = tokio::fs::read_to_string(p).await else {
                        continue;
                    };
                    let p_norm = p.trim().trim_start_matches("./");
                    let changed_from_pre = pre_turn_file_contents
                        .get(p_norm)
                        .and_then(|o| o.as_ref())
                        .is_none_or(|old| old != &new_content);
                    if !changed_from_pre {
                        continue;
                    }
                    let post_hash = format!("{:016x}", normalized_code_state_hash(&new_content));
                    if prior_conf_hashes.contains(&(p.clone(), post_hash.clone())) {
                        let revert_res = match pre_turn_file_contents.get(p_norm) {
                            Some(Some(old_content)) => tokio::fs::write(p, old_content).await,
                            Some(None) => match tokio::fs::remove_file(p).await {
                                Ok(()) => Ok(()),
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                                Err(e) => Err(e),
                            },
                            None => Err(std::io::Error::new(
                                std::io::ErrorKind::NotFound,
                                "no pre-turn snapshot available",
                            )),
                        };
                        if let Err(e) = revert_res {
                            let warn = format!(
                                "[REVERT_FAILED] Oscillation detected on `{}` (hash `{}`), but rollback failed: {}",
                                p, post_hash, e
                            );
                            self.log(format!("\x1b[1;31m>> [OSCILLATION GUARD] {}\x1b[0m", warn));
                            session.local_evidence.push_str(&warn);
                            session.local_evidence.push('\n');
                            latest_evidence.push_str(&warn);
                            latest_evidence.push('\n');
                            continue;
                        }
                        let reason_note = prior_conf_reasons
                            .get(&(p.clone(), post_hash.clone()))
                            .map(|r| format!(" Failure at that state was: `{}`.", r))
                            .unwrap_or_default();
                        let mut osc_patched_fns: Vec<String> = Vec::new();
                        for l in latest_evidence.lines() {
                            if let Some(rest) = l.trim().strip_prefix(crate::evidence_markers::tag::PATCH_FUNCTION_OK) {
                                if let Some((pp, fp)) = rest.trim().rsplit_once(':') {
                                    let pp_trim = pp.trim().trim_start_matches("./");
                                    let fn_trim = fp.split_whitespace().next().unwrap_or("").trim();
                                    if (pp_trim == p_norm || pp.trim() == p.as_str())
                                        && !fn_trim.is_empty()
                                        && !osc_patched_fns.iter().any(|x| x == fn_trim)
                                    {
                                        osc_patched_fns.push(fn_trim.to_string());
                                    }
                                }
                            }
                        }
                        let marker_matches_path = |line: &str| -> bool {
                            let t = line.trim();
                            let extracted = if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::WRITE_OK) {
                                rest.split_whitespace().next()
                            } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::DIFF_PATCH_OK) {
                                let r = rest.trim();
                                r.strip_prefix("Applied changes to ")
                                    .unwrap_or(r)
                                    .split_whitespace()
                                    .next()
                            } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::REPLACE_LINES_OK) {
                                rest.split_whitespace().next()
                            } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::PATCH_FUNCTION_OK) {
                                rest.trim().rsplit_once(':').map(|(pp, _)| pp.trim())
                            } else {
                                None
                            };
                            extracted
                                .map(|ep| ep.trim().trim_start_matches("./") == p_norm)
                                .unwrap_or(false)
                        };
                        let msg = format!(
                            "[DIFF_PATCH_REJECTED] Oscillation detected on `{}`: this edit restored an earlier code state (hash `{}`) that ALREADY FAILED conformance.{} Do NOT undo or toggle a previously changed assertion just because the test now fails on a later line—check `[CONFORMANCE_PROGRESS]` and `Defect 1` for the exact failing line and fix ONLY the remaining broken assertion or another failing test.",
                            p, post_hash, reason_note
                        );
                        self.log(format!("\x1b[1;31m>> [OSCILLATION GUARD] {}\x1b[0m", msg));
                        let mut kept_local = String::new();
                        for line in session.local_evidence.lines() {
                            if !marker_matches_path(line) {
                                kept_local.push_str(line);
                                kept_local.push('\n');
                            }
                        }
                        let prior_oscillations = kept_local
                            .matches(&format!(
                                "[DIFF_PATCH_REJECTED] Oscillation detected on `{}`:",
                                p
                            ))
                            .count();
                        session.local_evidence = kept_local;
                        session.local_evidence.push_str(&msg);
                        session.local_evidence.push('\n');
                        if prior_oscillations >= 1 {
                            for fn_trim in &osc_patched_fns {
                                session
                                    .local_evidence
                                    .push_str(&format!("[AST_TARGET_STALLED]:{}:{}\n", p, fn_trim));
                            }
                        }

                        let mut kept_latest = String::new();
                        for line in latest_evidence.lines() {
                            if !marker_matches_path(line) {
                                kept_latest.push_str(line);
                                kept_latest.push('\n');
                            }
                        }
                        latest_evidence = kept_latest;
                        latest_evidence.push_str(&msg);
                        latest_evidence.push('\n');
                        reverted_paths.push(p.clone());
                    }
                }
                if !reverted_paths.is_empty() {
                    mutation_paths.retain(|p| !reverted_paths.contains(p));
                    if mutation_paths.is_empty() {
                        return Ok(CortexState::Strategize);
                    }
                }
            }
        }

        // POST-WRITE CONFORMANCE GATE (Python deliverables).
        // [WRITE_OK] proves a file was written, not that it satisfies the
        // objective. Confirmed root cause of the sys_monitor.py false success:
        // a one-line import stub produced [WRITE_OK], the path-only contract
        // was satisfied, and the node completed with no further verification.
        // Requirements named in the objective are checked deterministically
        // against the file on disk; on failure the write evidence is discarded
        // so the contract stays unsatisfied (and reflection never sees it).
        if !session.contract.read_only
            && (latest_evidence.contains(crate::evidence_markers::tag::WRITE_OK)
                || latest_evidence.contains(crate::evidence_markers::tag::WRITE_NOOP)
                || latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
                || latest_evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                || latest_evidence.contains(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK)
                || latest_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK))
        {
            let objective = session.contract.objective.clone();
            let mut failures: Vec<String> = Vec::new();
            for p in mutation_paths.iter().filter(|p| {
                p.ends_with(".py") || p.ends_with(".rs") || p.ends_with(".ts") || p.ends_with(".js")
            }) {
                let content = match tokio::fs::read_to_string(p).await {
                    Ok(content) => content,
                    Err(err) => {
                        failures.push(format!(
                            "`{}`: unable to read file for conformance verification: {}",
                            p, err
                        ));
                        continue;
                    }
                };
                let mut defects: Vec<String> = Vec::new();
                if p.ends_with(".py") {
                    defects.extend(python_conformance_defects(&objective, p, &content));
                    defects.extend(
                        crate::cortical::python_conformance::python_deliverable_stub_defects(
                            p, &content,
                        ),
                    );
                    if let Some(err) = python_syntax_error(p).await {
                        defects.push(format!("syntax error: {}", err));
                    }
                    defects.extend(
                        crate::cortical::python_conformance::python_test_reference_defects(
                            &objective, p, &content,
                        ),
                    );
                    if defects.is_empty()
                        && crate::cortical::python_conformance::is_python_test_file(p)
                        && !objective.to_ascii_lowercase().contains("failing test")
                        && !objective.to_ascii_lowercase().contains("xfail")
                    {
                        let use_lf = super::strategize::should_use_pytest_last_failed(
                            &session.local_evidence,
                        );
                        match super::strategize::run_delegated_python_test_check_with_lf(p, use_lf)
                            .await
                        {
                            Some(Err(raw)) => defects.push(format!(
                                "pytest check failed: {}",
                                super::strategize::condense_pytest_output(&raw, 16000)
                            )),
                            Some(Ok(())) => session
                                .local_evidence
                                .push_str(&format!("\n[PYTEST_PASSED] {}\n", p)),
                            None => {
                                match super::preflight::run_direct_python_test_check(p, &content)
                                    .await
                                {
                                    Some(Err(raw)) => defects.push(format!(
                                        "pytest check failed: {}",
                                        super::strategize::condense_pytest_output(&raw, 16000)
                                    )),
                                    Some(Ok(())) => session
                                        .local_evidence
                                        .push_str(&format!("\n[PYTHON_TEST_PASSED] {}\n", p)),
                                    None => session
                                        .local_evidence
                                        .push_str(&format!("\n[PYTEST_NOT_RUN] {}\n", p)),
                                }
                            }
                        }
                    }
                    // Opt-in reference-coverage gate (NEXUS_REF_GATE=1). Runs only after
                    // pytest is green. Fails open: any gate error/exit!=1 is ignored.
                    if defects.is_empty()
                        && std::env::var("NEXUS_REF_GATE").ok().as_deref() == Some("1")
                        && crate::cortical::python_conformance::is_python_test_file(p)
                        && p.contains("test_vision_unit")
                    {
                        let script = std::env::var("NEXUS_REF_GATE_SCRIPT")
                            .unwrap_or_else(|_| "check_ref_coverage.py".to_string());
                        if let Ok(out) = tokio::process::Command::new("python3")
                            .arg(&script)
                            .arg("--feedback")
                            .arg(p)
                            .output()
                            .await
                        {
                            if out.status.code() == Some(1) {
                                let stdout = String::from_utf8_lossy(&out.stdout);
                                let missing: Vec<&str> = stdout
                                    .lines()
                                    .filter_map(|l| l.trim().strip_prefix("MISS "))
                                    .filter_map(|r| r.split_whitespace().next())
                                    .collect();
                                let repair = stdout
                                    .lines()
                                    .find_map(|l| l.trim().strip_prefix("REPAIR:"))
                                    .unwrap_or("")
                                    .trim()
                                    .replace('\n', " ");
                                let missing_part = if missing.is_empty() {
                                    String::new()
                                } else {
                                    format!(" missing hard symbols: {}.", missing.join(", "))
                                };
                                defects.push(format!(
                                    "reference coverage gate failed.{} {}",
                                    missing_part, repair
                                ));
                            }
                        }
                    }
                } else {
                    defects.extend(non_python_deliverable_defects(&content));
                }
                if !defects.is_empty() {
                    failures.push(format!("`{}`: {}", p, defects.join("; ")));
                }
            }

            // POST-WRITE REPORT VERIFICATION: run halt_defects on report
            // artifacts (.md files with END OF REPORT or .txt report files)
            // so fabricated citations, unverified absence claims, and thin
            // reports are caught at write time rather than at halt time.
            for p in mutation_paths.iter().filter(|p| p.ends_with(".md") || p.ends_with(".txt")) {
                let content = match tokio::fs::read_to_string(p).await {
                    Ok(content) => content,
                    Err(err) => {
                        failures.push(format!(
                            "`{}`: unable to read text artifact for verification: {}",
                            p, err
                        ));
                        continue;
                    }
                };

                // Only artifacts carrying the required report terminator
                // enter report verification. Do not infer report identity
                // from the mission objective.
                if !content.contains("END OF REPORT") {
                    continue;
                }

                let report_defects =
                    crate::cortical::halt_claims::halt_defects_for_objective(
                        &content, &session.local_evidence, &session.contract.objective,
                    );
                if !report_defects.is_empty() {
                    failures.push(format!(
                        "`{}`: report verification: {}",
                        p,
                        report_defects.join("; ")
                    ));
                }
            }
            if !failures.is_empty() {
                let mut slice_blocks: Vec<String> = Vec::new();
                let mut conf_state_hashes: Vec<(String, String)> = Vec::new();
                let mut conf_state_reasons: Vec<(String, String, String)> = Vec::new();
                let mut any_existing_multiline = false;
                for fail in &failures {
                    let path_part = fail.split(':').next().unwrap_or("").trim().trim_matches('`');
                    if path_part.is_empty()
                        || path_part.ends_with(".md")
                        || path_part.ends_with(".txt")
                    {
                        continue;
                    }
                    if let Ok(disk_content) = tokio::fs::read_to_string(path_part).await {
                        let h = format!("{:016x}", normalized_code_state_hash(&disk_content));
                        let reason = summarize_conf_reason(fail);
                        conf_state_hashes.push((path_part.to_string(), h.clone()));
                        if !reason.is_empty() {
                            conf_state_reasons.push((path_part.to_string(), h, reason));
                        }
                        let non_empty =
                            disk_content.lines().filter(|l| !l.trim().is_empty()).count();
                        if non_empty >= 10 {
                            any_existing_multiline = true;
                            let base_numbered =
                                extract_numbered_failure_slices(&disk_content, fail, path_part);
                            let enriched = enrich_conformance_slice_with_context(
                                &disk_content,
                                fail,
                                path_part,
                                &base_numbered,
                            );
                            if !enriched.is_empty() {
                                slice_blocks.push(format!(
                                    "[CONFORMANCE_FILE_SLICE] {}\n{}\n[END_CONFORMANCE_FILE_SLICE]",
                                    path_part, enriched
                                ));
                            }
                        }
                    }
                }
                let joined_failures = failures.join(" | ");
                let inspect_hint = if joined_failures.contains("pytest check failed:") {
                    if joined_failures.matches("NameError: name '").count() >= 2
                        || joined_failures.contains("ImportError:")
                    {
                        " Multiple tests failed due to a missing top-level import (`NameError`/`ImportError`). Fix the TOP-LEVEL import block (lines 1-45) ONCE using `diff_patch` instead of patching individual test functions."
                    } else {
                        " Fix failing tests directly via `patch_function` (preferred AST surgery) or `diff_patch` using the source already read. Only inspect an UNREAD defining module via `read_file` / `search_code` if pytest failed with ImportError, ModuleNotFoundError, or AttributeError on an unread symbol."
                    }
                } else {
                    ""
                };
                let repair_guidance = build_write_conformance_repair_guidance(
                    &failures,
                    &joined_failures,
                    any_existing_multiline,
                );
                let message = format!(
                    "[WRITE_CONFORMANCE_FAILED] The file was written but does not satisfy the mission: {}.{} {}",
                    joined_failures, inspect_hint, repair_guidance
                );
                self.log(format!("\x1b[1;31m>> [WRITE CONFORMANCE] {}\x1b[0m", message));
                // Invalidate the specific failed write(s) so completion
                // conditions cannot treat them as satisfied. Unrelated
                // evidence is preserved. The failure marker blocks HALT.
                for fail in &failures {
                    // failures entries look like `path`: defect details
                    let path_part = fail.split(':').next().unwrap_or("").trim().trim_matches('`');
                    if path_part.is_empty() {
                        continue;
                    }
                    let norm_part = path_part.trim_start_matches("./");
                    let mut idempotent_fns: Vec<String> = Vec::new();
                    for line in latest_evidence.lines() {
                        let t = line.trim();
                        if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK) {
                            if let Some((p_part, fn_part)) = rest.trim().rsplit_once(':') {
                                let p_trim = p_part.trim().trim_start_matches("./");
                                let fn_trim = fn_part.trim();
                                if (p_trim == norm_part || p_part.trim() == path_part)
                                    && !fn_trim.is_empty()
                                    && !latest_evidence.contains(&format!(
                                        "[PATCH_FUNCTION_OK] {}:{}",
                                        p_part.trim(),
                                        fn_trim
                                    ))
                                    && !idempotent_fns.iter().any(|x| x == fn_trim)
                                {
                                    idempotent_fns.push(fn_trim.to_string());
                                }
                            }
                        }
                    }
                    let mut kept = String::new();
                    for line in session.local_evidence.lines() {
                        let matches_path = line.contains(path_part)
                            || (!norm_part.is_empty() && line.contains(norm_part));
                        let drop = ((line.contains(crate::evidence_markers::tag::WRITE_OK)
                            || line.contains(crate::evidence_markers::tag::WRITE_NOOP)
                            || line.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
                            || line.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                            || line.contains(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK)
                            || line.contains(crate::evidence_markers::tag::REPLACE_LINES_OK))
                            && matches_path)
                            || line.trim() == format!("[WRITE_ACCEPTED] {}", path_part);
                        if !drop {
                            kept.push_str(line);
                            kept.push('\n');
                        }
                    }
                    session.local_evidence = kept;
                    if latest_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK)
                        || latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
                        || latest_evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                    {
                        let file_wide_edit = latest_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK)
                            || latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK);
                        let mut patched_fns: Vec<String> = Vec::new();
                        if !file_wide_edit {
                            for line in latest_evidence.lines() {
                                if let Some(rest) = line.trim().strip_prefix(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                                {
                                    if let Some((p_part, fn_part)) = rest.trim().rsplit_once(':') {
                                        let p_trim = p_part.trim().trim_start_matches("./");
                                        let fn_trim =
                                            fn_part.split_whitespace().next().unwrap_or("").trim();
                                        if (p_trim == norm_part || p_part.trim() == path_part)
                                            && !fn_trim.is_empty()
                                            && !patched_fns.iter().any(|x| x == fn_trim)
                                        {
                                            patched_fns.push(fn_trim.to_string());
                                        }
                                    }
                                }
                            }
                        }
                        if !file_wide_edit && !patched_fns.is_empty() {
                            session.local_evidence.push_str(&format!(
                                "[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `{}` (patched: {}); earlier READ_OK/READ_CHUNK_OK line numbers for this file are stale.\n",
                                path_part,
                                patched_fns.join(",")
                            ));
                        } else {
                            session.local_evidence.push_str(&format!(
                                "[CONFORMANCE_EDIT_NOTE] Surgical edit applied to `{}`; earlier READ_OK/READ_CHUNK_OK line numbers for this file are stale.\n",
                                path_part
                            ));
                        }
                    }
                    for fn_trim in &idempotent_fns {
                        session
                            .local_evidence
                            .push_str(&format!("[AST_TARGET_STALLED]:{}:{}\n", path_part, fn_trim));
                    }
                }
                if !slice_blocks.is_empty() {
                    let mut pruned = String::new();
                    let mut in_slice = false;
                    for line in session.local_evidence.lines() {
                        if line.starts_with("[CONFORMANCE_FILE_SLICE] ") {
                            in_slice = true;
                            continue;
                        }
                        if in_slice {
                            if line.trim() == "[END_CONFORMANCE_FILE_SLICE]" {
                                in_slice = false;
                            }
                            continue;
                        }
                        pruned.push_str(line);
                        pruned.push('\n');
                    }
                    session.local_evidence = pruned;
                    for block in &slice_blocks {
                        session.local_evidence.push_str(block);
                        session.local_evidence.push('\n');
                    }
                }
                let made_progress;
                {
                    fn failing_sites(s: &str) -> Vec<(String, String, String)> {
                        let mut out: Vec<(String, String, String)> = Vec::new();
                        let mut cur: Option<(String, String, String)> = None;
                        for line in s.lines() {
                            let t = line.trim();
                            if t.len() > 6 && t.starts_with("___") && t.ends_with("___") {
                                if let Some(c) = cur.take() {
                                    out.push(c);
                                }
                                let name = t.trim_matches('_').trim().to_string();
                                cur = Some((name, String::new(), String::new()));
                                continue;
                            }
                            if t.starts_with("===") {
                                if let Some(c) = cur.take() {
                                    out.push(c);
                                }
                                continue;
                            }
                            if let Some(c) = cur.as_mut() {
                                if c.1.is_empty() && t.contains(".py:") && t.contains(": in ") {
                                    c.1 = t.split(": in ").next().unwrap_or("").to_string();
                                } else if c.2.is_empty() && line.starts_with("E ") {
                                    c.2 = line[1..].trim().chars().take(110).collect();
                                }
                            }
                        }
                        if let Some(c) = cur.take() {
                            out.push(c);
                        }
                        out
                    }
                    fn failed_ids(s: &str) -> Vec<String> {
                        s.lines()
                            .filter_map(|l| l.trim_start().strip_prefix("FAILED "))
                            .filter_map(|r| r.split_whitespace().next())
                            .map(|id| id.rsplit("::").next().unwrap_or(id).to_string())
                            .collect()
                    }
                    let now_failing = failed_ids(&message);
                    let now_sites = failing_sites(&message);
                    let mut before_failing = session
                        .local_evidence
                        .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                        .map(|i| failed_ids(&session.local_evidence[i..]))
                        .unwrap_or_default();
                    if before_failing.is_empty() {
                        if let Some(pos) = session.local_evidence.rfind("[CONFORMANCE_PROGRESS]") {
                            let line = session.local_evidence[pos..].lines().next().unwrap_or("");
                            if let Some(rest) = line.split("failing now:").nth(1) {
                                let part = rest.split(';').next().unwrap_or("").trim();
                                if !part.is_empty() && part != "none" {
                                    before_failing = part
                                        .split(',')
                                        .map(|s| s.trim().to_string())
                                        .filter(|s| !s.is_empty())
                                        .collect();
                                }
                            }
                        }
                    }
                    let before_sites = session
                        .local_evidence
                        .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                        .map(|i| failing_sites(&session.local_evidence[i..]))
                        .unwrap_or_default();
                    let mut collapsed = String::with_capacity(session.local_evidence.len());
                    let mut in_old_block = false;
                    let mut in_old_progress = false;
                    for line in session.local_evidence.lines() {
                        if line.starts_with("[CONFORMANCE_PROGRESS]") {
                            in_old_progress = true;
                            continue;
                        }
                        if in_old_progress {
                            if line.starts_with("- ") {
                                continue;
                            }
                            in_old_progress = false;
                        }
                        if line.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED) {
                            in_old_block = true;
                            let summary: String = line
                                .strip_prefix(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                                .unwrap_or(line)
                                .chars()
                                .take(200)
                                .collect();
                            collapsed.push_str("[PRIOR_CONFORMANCE_FAILED]");
                            collapsed.push_str(&summary);
                            if !summary.contains(" passed") {
                                if let Some((f, p)) =
                                    super::strategize::latest_pytest_pass_fail(line)
                                {
                                    if p >= 10 && p > f {
                                        collapsed.push_str(&format!(
                                            " [FULL_COUNTS: {} failed, {} passed]",
                                            f, p
                                        ));
                                    }
                                }
                            }
                            collapsed.push('\n');
                            continue;
                        }
                        if line.starts_with("[CONFORMANCE_PROGRESS]") {
                            continue;
                        }
                        if line.starts_with("[PARSE_FAULT]") {
                            in_old_block = true;
                            let hash_tag = line
                                .find("[PARSE_FAULT_HASH:")
                                .and_then(|i| line[i..].find(']').map(|j| &line[i..i + j + 1]))
                                .unwrap_or("[PARSE_FAULT_HASH:none]");
                            collapsed.push_str(&format!("[PRIOR_PARSE_FAULT] {}\n", hash_tag));
                            continue;
                        }
                        if line.starts_with("[PARSE_FAULT_ACTION]")
                            || line.starts_with("[PARSE_FAULT_ITEM]")
                            || line.starts_with("[PARSE_FAULT_SCHEMA]")
                        {
                            in_old_block = false;
                            continue;
                        }
                        if in_old_block {
                            if line.starts_with('[') {
                                in_old_block = false;
                            } else {
                                continue;
                            }
                        }
                        collapsed.push_str(line);
                        collapsed.push('\n');
                    }
                    session.local_evidence = collapsed;
                    made_progress = !before_failing.is_empty()
                        && (now_failing.len() < before_failing.len()
                            || before_failing.iter().any(|b| !now_failing.contains(b)));
                    if !before_failing.is_empty() {
                        let fixed: Vec<String> = before_failing
                            .iter()
                            .filter(|b| !now_failing.contains(b))
                            .cloned()
                            .collect();
                        let broken: Vec<String> = now_failing
                            .iter()
                            .filter(|n| !before_failing.contains(n))
                            .cloned()
                            .collect();
                        let show = |v: &Vec<String>| {
                            if v.is_empty() {
                                "none".to_string()
                            } else {
                                v.join(", ")
                            }
                        };
                        let had_mutation = latest_evidence.contains(crate::evidence_markers::tag::WRITE_OK)
                            || latest_evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                            || latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
                            || latest_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK);
                        fn same_non_numeric_pattern(a: &str, b: &str) -> bool {
                            let norm = |s: &str| -> String {
                                let mut out = String::with_capacity(s.len());
                                let mut in_num = false;
                                for ch in s.chars() {
                                    if ch.is_ascii_digit()
                                        || (in_num && matches!(ch, '.' | 'e' | 'E' | '+' | '-'))
                                    {
                                        if !in_num {
                                            out.push('#');
                                            in_num = true;
                                        }
                                    } else {
                                        in_num = false;
                                        out.push(ch);
                                    }
                                }
                                out
                            };
                            norm(a) == norm(b)
                        }
                        let mut sites_txt = String::new();
                        for (name, loc, err) in &now_sites {
                            let tag = match before_sites.iter().find(|(n, _, _)| n == name) {
                                None => "new failure".to_string(),
                                Some((_, _, _)) if !had_mutation => {
                                    "UNCHANGED source (no file edit occurred; do NOT repeat same action)".to_string()
                                }
                                Some((_, _, pe)) if pe == err => {
                                    "UNCHANGED since the last run (your last edit did not change this failure)".to_string()
                                }
                                Some((_, _, pe)) if same_non_numeric_pattern(pe, err) => {
                                    "SAME assertion pattern (only random/numeric diff changed; inspect helper or detach weights)".to_string()
                                }
                                Some((_, _, pe)) => format!(
                                    "assertion CHANGED since the last run (progress); it was: {}",
                                    pe
                                ),
                            };
                            sites_txt
                                .push_str(&format!("- {} @ {} :: {} [{}]\n", name, loc, err, tag));
                        }
                        if made_progress {
                            session.local_evidence.push_str(&format!(
                                "[CONFORMANCE_PROGRESS_STEP] fixed={}; before={}; now={}\n",
                                fixed.len(),
                                before_failing.len(),
                                now_failing.len()
                            ));
                        }
                        session.local_evidence.push_str(&format!(
                            "[CONFORMANCE_PROGRESS] fixed since: {}; newly broken: {}; failing now: {}. Fix ONLY the failing assertions listed below (the first failing assertion of each test); do not re-edit lines that now pass.\n{}",
                            show(&fixed), show(&broken), show(&now_failing), sites_txt
                        ));
                    }
                }
                for (hp, hhex) in &conf_state_hashes {
                    let tag = format!("[CONF_STATE_HASH:{}:{}]", hp, hhex);
                    if !session.local_evidence.contains(&tag) {
                        session.local_evidence.push_str(&tag);
                        session.local_evidence.push('\n');
                    }
                }
                for (hp, hhex, reason) in &conf_state_reasons {
                    let tag = format!("[CONF_STATE_REASON:{}:{}:{}]", hp, hhex, reason);
                    if !session.local_evidence.contains(&tag) {
                        session.local_evidence.push_str(&tag);
                        session.local_evidence.push('\n');
                    }
                }
                session.local_evidence.push_str(&message);
                session.local_evidence.push('\n');
                // LEARNING LOOP: record genuine non-progress stalls under the real strategy
                if !made_progress {
                    let strat_label = if latest_evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                        || latest_evidence.contains(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK)
                    {
                        "patch_function"
                    } else if latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK) {
                        "diff_patch"
                    } else if latest_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK) {
                        "replace_lines"
                    } else {
                        "write_file"
                    };
                    let conds: Vec<String> =
                        session.contract.conditions.iter().map(|c| format!("{:?}", c)).collect();
                    crate::episodic::record_outcome_with_signature(
                        &self.client,
                        "http://127.0.0.1:9380/v1/embeddings",
                        &session.contract.objective,
                        &conds,
                        strat_label,
                        crate::episodic::EpisodeOutcome::Stalled,
                        "cortical_loop",
                    )
                    .await;
                }
                let ev_lines: Vec<&str> = session.local_evidence.lines().collect();
                let last_progress_idx = ev_lines
                    .iter()
                    .rposition(|l| {
                        let t = l.trim_start();
                        t.starts_with("[CONFORMANCE_PROGRESS_STEP]")
                            || t.starts_with("[CODER_RECOVERY]")
                            || t.starts_with("[CONFORMANCE_PASSED]")
                    })
                    .map(|idx| idx + 1)
                    .unwrap_or(0);
                let is_fail_line = |l: &&str| {
                    l.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                        || l.starts_with("[PRIOR_CONFORMANCE_FAILED]")
                };
                let stalled_conformance_fails =
                    ev_lines[last_progress_idx..].iter().filter(|l| is_fail_line(l)).count();
                let total_conformance_fails = ev_lines.iter().filter(|l| is_fail_line(l)).count();

                if stalled_conformance_fails >= 15 || total_conformance_fails >= 40 {
                    session.local_evidence.push_str(
                        "[WRITE_CONFORMANCE_TERMINAL] Could not produce a conforming file after sustained non-progress attempts. No WRITE_OK or completion claim is authorized.\n",
                    );
                    return Ok(CortexState::Fail { belief: 0.0 });
                }
                return Ok(CortexState::Strategize);
            }

            // All candidate Python paths passed conformance. Remove stale
            // failure records/slices and record a positive [CONFORMANCE_PASSED]
            // marker so downstream halt synthesis and verification see the pass.
            // Reports count only if verified (they carry the terminator).
            let checked = |p: &str| {
                p.ends_with(".py")
                    || ((p.ends_with(".md") || p.ends_with(".txt"))
                        && std::fs::read_to_string(p).is_ok_and(|c| c.contains("END OF REPORT")))
            };
            if mutation_paths.iter().any(|p| checked(p)) {
                let mut cleaned_lines = Vec::new();
                let mut in_slice = false;
                for line in session.local_evidence.lines() {
                    if line.starts_with("[CONFORMANCE_FILE_SLICE] ") {
                        in_slice = true;
                        continue;
                    }
                    if in_slice {
                        if line.trim() == "[END_CONFORMANCE_FILE_SLICE]" {
                            in_slice = false;
                        }
                        continue;
                    }
                    if line.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                        || line.starts_with("[PRIOR_CONFORMANCE_FAILED]")
                        || line.starts_with("[CONFORMANCE_PROGRESS]")
                        || line.starts_with("[PARSE_FAULT]")
                        || line.starts_with("[PRIOR_PARSE_FAULT]")
                        || line.starts_with("[PARSE_FAULT_ACTION]")
                        || line.starts_with("[PARSE_FAULT_ITEM]")
                        || line.starts_with("[PARSE_FAULT_SCHEMA]")
                        || line.starts_with("[CONFORMANCE_EDIT_NOTE]")
                        || line.starts_with("[CONF_STATE_HASH:")
                    {
                        continue;
                    }
                    cleaned_lines.push(line);
                }
                session.local_evidence = cleaned_lines.join("\n");
                if !session.local_evidence.is_empty() {
                    session.local_evidence.push('\n');
                }
                let py_paths: Vec<&str> = mutation_paths
                    .iter()
                    .filter(|p| checked(p))
                    .map(|s| s.as_str())
                    .collect();
                let next_cmd = session.contract.conditions.iter().find_map(|c| {
                    match c {
                    crate::completion_engine::CompletionCondition::CommandExecutionVerified {
                        command,
                    }
                    | crate::completion_engine::CompletionCondition::MathematicalExecutionVerified {
                        command,
                    } if !crate::cortical::contract_advance::condition_is_met(
                        c,
                        &session.local_evidence,
                    ) =>
                    {
                        Some(command.clone())
                    }
                    _ => None,
                }
                });
                let next_instruction = match next_cmd {
                    Some(cmd) => format!(
                        "Do NOT re-edit; next execute the required command `{}` before halting.",
                        cmd
                    ),
                    None => "Do NOT re-edit; emit `halt` reporting completion.".to_string(),
                };
                session.local_evidence.push_str(&format!(
                    "[CONFORMANCE_PASSED] No conformance defects (pytest passed only if [PYTEST_PASSED] is listed) for: {}. {}\n",
                    py_paths.join(", "),
                    next_instruction
                ));
                let conds: Vec<String> =
                    session.contract.conditions.iter().map(|c| format!("{:?}", c)).collect();
                let pass_strat = if latest_evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK) {
                    "patch_function"
                } else if latest_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK) {
                    "diff_patch"
                } else if latest_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK) {
                    "replace_lines"
                } else {
                    "write_file"
                };
                crate::episodic::record_outcome_with_signature(
                    &self.client,
                    "http://127.0.0.1:9380/v1/embeddings",
                    &session.contract.objective,
                    &conds,
                    pass_strat,
                    crate::episodic::EpisodeOutcome::Completed,
                    "cortical_loop",
                )
                .await;
            }
        }

        // PHASE 3: Content-consistency check for written report artifacts.
        // Runs even under `read_only = true` (required report writes are exempted
        // from READ-ONLY VIOLATION and must still be symbol-grounded).
        if latest_evidence.contains(crate::evidence_markers::tag::WRITE_OK) || latest_evidence.contains(crate::evidence_markers::tag::WRITE_NOOP) {
            // Prevents fabricated reports from satisfying WritePathAcquired.
            let allow_obj = !session.contract.conditions.iter().any(|c| {
                use crate::completion_engine::CompletionCondition as CC;
                matches!(
                    c,
                    CC::ReadMarkerAcquired
                        | CC::ReadPathAcquired { .. }
                        | CC::ReadFunctionMarkerAcquired { .. }
                        | CC::SearchMarkerAcquired
                        | CC::SearchTermAcquired { .. }
                        | CC::SearchCheckedAcquired { .. }
                        | CC::SourceCodeEvidenceRequired
                        | CC::CommandMarkerAcquired
                        | CC::CommandExecutionVerified { .. }
                )
            });
            let mut report_failures: Vec<(String, Vec<String>)> = Vec::new();
            for p in mutation_paths
                .iter()
                .filter(|p| crate::cortical::halt_claims::is_report_artifact(p))
            {
                if let Ok(content) = tokio::fs::read_to_string(p).await {
                    let bad = crate::cortical::halt_claims::write_report_unverified_symbols(
                        p,
                        &content,
                        &pre_write_corpus,
                        &session.contract.objective,
                        allow_obj,
                    );
                    if !bad.is_empty() {
                        report_failures.push((p.clone(), bad));
                    }
                }
            }
            if !report_failures.is_empty() {
                for (p, bad) in &report_failures {
                    let msg = format!(
                        "[WRITE_CONFORMANCE_FAILED] Report `{}` cites symbol(s) never observed in READ_OK/evidence: {}. Read the defining source file(s) before citing those symbols, or remove unverified claims.",
                        p,
                        bad.join(", ")
                    );
                    self.log(format!("\x1b[1;31m>> [REPORT CONSISTENCY] {}\x1b[0m", msg));
                    let mut kept = String::new();
                    for line in session.local_evidence.lines() {
                        let drop = ((line.contains(crate::evidence_markers::tag::WRITE_OK) || line.contains(crate::evidence_markers::tag::WRITE_NOOP))
                            && line.contains(p.as_str()))
                            || line.trim() == format!("[WRITE_ACCEPTED] {}", p);
                        if !drop {
                            kept.push_str(line);
                            kept.push('\n');
                        }
                    }
                    session.local_evidence = kept;
                    session.local_evidence.push_str(&msg);
                    session.local_evidence.push('\n');
                    for rec in session.typed_evidence.iter_mut() {
                        if rec.kind == crate::evidence_adapter::TypedEvidenceKind::Write
                            && rec
                                .evidence
                                .target
                                .as_ref()
                                .is_some_and(|t| crate::evidence_paths::paths_equivalent(&t.0, p))
                        {
                            rec.evidence.success = false;
                            rec.reliability = 0.0;
                        }
                    }
                }
                return Ok(CortexState::Strategize);
            }

            // P0-b: every gate above passed. Mark each written path ACCEPTED.
            for p in mutation_paths.iter().filter(|p| !p.is_empty() && !p.contains(' ')) {
                let tag = format!("[WRITE_ACCEPTED] {}", p);
                if !session.local_evidence.lines().any(|l| l.trim() == tag) {
                    session.local_evidence.push_str(&tag);
                    session.local_evidence.push('\n');
                }
            }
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

fn normalized_code_state_hash(content: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for line in content.lines() {
        let trimmed_end = line.trim_end();
        let trimmed_start = trimmed_end.trim_start();
        if trimmed_start.is_empty()
            || trimmed_start.starts_with('#')
            || trimmed_start.starts_with("//")
        {
            continue;
        }
        trimmed_end.hash(&mut h);
        "\n".hash(&mut h);
    }
    h.finish()
}

#[cfg(test)]
mod conformance_oscillation_tests {
    use super::normalized_code_state_hash;

    #[test]
    fn code_state_hash_ignores_comments_and_blank_lines() {
        let a = "def f():\n    # comment one\n    x = 1\n\n    assert x == 1\n";
        let b = "def f():\n    # completely different comment\n    x = 1   \n    assert x == 1\n";
        let c = "def f():\n    x = 2\n    assert x == 1\n";
        assert_eq!(normalized_code_state_hash(a), normalized_code_state_hash(b));
        assert_ne!(normalized_code_state_hash(a), normalized_code_state_hash(c));
    }
}

fn sanitize_single_line(s: &str, max_chars: usize) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ").replace(']', ")");
    collapsed.chars().take(max_chars).collect()
}

fn summarize_conf_reason(details: &str) -> String {
    let mut failed_test: Option<String> = None;
    let mut assertion_or_err: Option<String> = None;
    let mut extra_detail: Option<String> = None;
    let mut tb_loc: Option<String> = None;
    let mut saw_header_block = false;

    for raw in details.lines() {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if t.len() > 6 && t.starts_with("___") && t.ends_with("___") {
            if saw_header_block {
                break;
            }
            saw_header_block = true;
            if failed_test.is_none() {
                failed_test = Some(format!("FAILED {}", t.trim_matches('_').trim()));
            }
            continue;
        }
        if t.starts_with("===") && (t.contains("short test summary") || assertion_or_err.is_some())
        {
            break;
        }
        if failed_test.is_some() && assertion_or_err.is_some() && t.starts_with("FAILED ") {
            break;
        }
        if failed_test.is_none() {
            if let Some(fpos) = t.find("FAILED ") {
                failed_test = Some(t[fpos..].to_string());
            }
        }
        if assertion_or_err.is_none()
            && (t.starts_with("E   ")
                || t.contains("AssertionError")
                || t.contains("ValueError:")
                || t.contains("TypeError:")
                || t.contains("AttributeError:")
                || t.contains("ImportError:")
                || t.contains("NameError:")
                || t.contains("RuntimeError:"))
        {
            assertion_or_err = Some(t.to_string());
        } else if assertion_or_err.is_some() && extra_detail.is_none() {
            if let Some(rest) = t.strip_prefix("E   ") {
                let r = rest.trim();
                if r.starts_with("Greatest absolute difference:")
                    || r.starts_with("Mismatched elements:")
                    || r.starts_with("Actual message:")
                    || r.starts_with("+  where ")
                    || r.starts_with("+ where ")
                {
                    extra_detail = Some(r.to_string());
                }
            }
        }
        if let Some(pos) = t.find(".py:") {
            let start =
                t[..pos].rfind(|c: char| c.is_whitespace() || c == '"').map(|i| i + 1).unwrap_or(0);
            let after = &t[pos + 4..];
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                tb_loc = Some(format!("{}:{}", &t[start..pos + 3], digits));
            }
        }
    }

    let mut parts: Vec<String> = Vec::new();
    if let Some(ft) = failed_test {
        parts.push(ft);
    }
    if let Some(ae) = assertion_or_err {
        if let Some(ed) = extra_detail {
            parts.push(format!("{} ({})", ae, ed));
        } else {
            parts.push(ae);
        }
    }
    if let Some(loc) = tb_loc {
        parts.push(format!("at {}", loc));
    }
    if !parts.is_empty() {
        return sanitize_single_line(&parts.join(" | "), 240);
    }
    let fallback = details.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or(details);
    sanitize_single_line(fallback, 240)
}

fn find_python_def_block(lines: &[&str], def_idx: usize) -> usize {
    let def_indent = lines[def_idx].len() - lines[def_idx].trim_start().len();
    let mut end_idx = def_idx + 1;
    while end_idx < lines.len() {
        let l = lines[end_idx];
        let trimmed = l.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            let indent = l.len() - l.trim_start().len();
            if indent <= def_indent
                && (trimmed.starts_with("def ")
                    || trimmed.starts_with("async def ")
                    || trimmed.starts_with("class ")
                    || trimmed.starts_with('@'))
            {
                break;
            }
        }
        end_idx += 1;
    }
    while end_idx > def_idx + 1 && lines[end_idx - 1].trim().is_empty() {
        end_idx -= 1;
    }
    end_idx
}

fn python_decorator_start(lines: &[&str], def_idx: usize) -> usize {
    let def_indent = lines[def_idx].len() - lines[def_idx].trim_start().len();
    let mut start = def_idx;
    while start > 0 {
        let prev = lines[start - 1];
        let tr = prev.trim();
        let indent = prev.len() - prev.trim_start().len();
        if tr.starts_with('@') && indent == def_indent {
            start -= 1;
            continue;
        }
        if tr.ends_with(')') || tr.ends_with(']') || tr.ends_with('}') {
            let floor = start.saturating_sub(60);
            let mut matched_at = None;
            for cand in (floor..start).rev() {
                let cl = lines[cand];
                let c_ind = cl.len() - cl.trim_start().len();
                let c_tr = cl.trim();
                if c_ind <= def_indent
                    && (c_tr.starts_with("def ")
                        || c_tr.starts_with("async def ")
                        || c_tr.starts_with("class "))
                {
                    break;
                }
                if c_tr.starts_with('@') && c_ind == def_indent {
                    let mut depth = 0i32;
                    let mut saw_open = false;
                    for line in &lines[cand..start] {
                        for ch in line.chars() {
                            match ch {
                                '(' | '[' | '{' => {
                                    depth += 1;
                                    saw_open = true;
                                }
                                ')' | ']' | '}' => depth -= 1,
                                _ => {}
                            }
                        }
                    }
                    if saw_open && depth == 0 {
                        matched_at = Some(cand);
                    }
                    break;
                }
            }
            if let Some(cand) = matched_at {
                start = cand;
                continue;
            }
        }
        break;
    }
    start
}

fn format_range_with_header_and_hit(
    lines: &[&str],
    def_idx: usize,
    end_idx: usize,
    hit_line_1based: Option<usize>,
) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let start = python_decorator_start(lines, def_idx);
    let span = end_idx.saturating_sub(start);
    if span <= 48 {
        for (idx, line) in lines.iter().enumerate().take(end_idx).skip(start) {
            let mark = if hit_line_1based == Some(idx + 1) { ">" } else { " " };
            out.push((idx + 1, format!("{}{:4} | {}", mark, idx + 1, line)));
        }
        return out;
    }
    let hit0 =
        hit_line_1based.and_then(|ln| ln.checked_sub(1)).filter(|&i| i >= start && i < end_idx);
    let head_end = (def_idx + 14).min(end_idx);
    for (idx, line) in lines.iter().enumerate().take(head_end).skip(start) {
        let mark = if hit_line_1based == Some(idx + 1) { ">" } else { " " };
        out.push((idx + 1, format!("{}{:4} | {}", mark, idx + 1, line)));
    }
    if let Some(h0) = hit0 {
        if h0 >= head_end {
            let tail_start = h0.saturating_sub(12).max(head_end);
            let tail_end = (h0 + 10).min(end_idx);
            if tail_start > head_end {
                out.push((0, "  ... | (omitted setup lines)".to_string()));
            }
            for (idx, line) in lines.iter().enumerate().take(tail_end).skip(tail_start) {
                let mark = if idx == h0 { ">" } else { " " };
                out.push((idx + 1, format!("{}{:4} | {}", mark, idx + 1, line)));
            }
        }
    }
    out
}

fn extract_enclosing_failing_tests(content: &str, details: &str, path: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let basename = std::path::Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or(path);

    let mut test_names: Vec<String> = Vec::new();
    let mut seen_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for raw in details.lines() {
        let t = raw.trim();
        if let Some(rest) = t.strip_prefix("FAILED ") {
            let target = rest.split_whitespace().next().unwrap_or("");
            if let Some((_, fn_part)) = target.rsplit_once("::") {
                let fn_name = fn_part.split('[').next().unwrap_or(fn_part).trim();
                if !fn_name.is_empty() && seen_names.insert(fn_name.to_string()) {
                    test_names.push(fn_name.to_string());
                }
            }
        }
    }

    let mut hit_lines_for_file: Vec<usize> = Vec::new();
    for raw in details.lines() {
        let mut from = 0;
        while let Some(rel) = raw[from..].find(basename) {
            let after = &raw[from + rel + basename.len()..];
            if let Some(rest) = after.strip_prefix(':') {
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(ln) = digits.parse::<usize>() {
                    if ln >= 1 && ln <= lines.len() && !hit_lines_for_file.contains(&ln) {
                        hit_lines_for_file.push(ln);
                    }
                }
            }
            from += rel + basename.len();
        }
    }

    let mut def_blocks: Vec<(usize, usize, Option<usize>)> = Vec::new();
    let mut seen_defs: std::collections::HashSet<usize> = std::collections::HashSet::new();

    for tname in &test_names {
        if def_blocks.len() >= 12 {
            break;
        }
        let pat_sync = format!("def {}(", tname);
        let pat_async = format!("async def {}(", tname);
        if let Some(def_idx) = lines.iter().position(|l| {
            let tr = l.trim_start();
            tr.starts_with(&pat_sync) || tr.starts_with(&pat_async)
        }) {
            if seen_defs.insert(def_idx) {
                let end_idx = find_python_def_block(&lines, def_idx);
                let hit =
                    hit_lines_for_file.iter().copied().find(|&ln| ln > def_idx && ln <= end_idx);
                def_blocks.push((def_idx, end_idx, hit));
            }
        }
    }

    for &ln in &hit_lines_for_file {
        if def_blocks.len() >= 12 {
            break;
        }
        let mut i = ln - 1;
        loop {
            let tr = lines[i].trim_start();
            if tr.starts_with("def ") || tr.starts_with("async def ") {
                if seen_defs.insert(i) {
                    let end_idx = find_python_def_block(&lines, i);
                    def_blocks.push((i, end_idx, Some(ln)));
                }
                break;
            }
            if i == 0 {
                break;
            }
            i -= 1;
        }
    }

    let mut out_lines: Vec<String> = Vec::new();
    let mut emitted_line_nums: std::collections::HashSet<usize> = std::collections::HashSet::new();
    for (def_idx, end_idx, hit) in def_blocks {
        if out_lines.len() >= 320 {
            break;
        }
        for (ln_num, rendered) in format_range_with_header_and_hit(&lines, def_idx, end_idx, hit) {
            if ln_num == 0 || emitted_line_nums.insert(ln_num) {
                out_lines.push(rendered);
            }
        }
    }
    out_lines.join("\n")
}

fn collect_python_call_and_fixture_names(text: &str) -> std::collections::BTreeSet<String> {
    let mut names = std::collections::BTreeSet::new();
    let skip_calls: std::collections::HashSet<&'static str> = [
        "def",
        "if",
        "elif",
        "for",
        "while",
        "with",
        "assert",
        "return",
        "print",
        "len",
        "range",
        "enumerate",
        "zip",
        "isinstance",
        "hasattr",
        "getattr",
        "list",
        "dict",
        "set",
        "tuple",
        "int",
        "float",
        "str",
        "bool",
        "min",
        "max",
        "sum",
        "abs",
        "all",
        "any",
        "sorted",
        "super",
        "type",
        "raises",
        "parametrize",
        "usefixtures",
        "fixture",
        "mark",
        "manual_seed",
        "no_grad",
        "randn",
        "zeros",
        "ones",
        "full",
        "empty",
        "tensor",
        "arange",
        "cat",
        "allclose",
        "equal",
        "cross_entropy",
        "silu",
        "gelu",
        "softmax",
        "layer_norm",
        "conv2d",
        "rsqrt",
    ]
    .into_iter()
    .collect();
    let skip_fixtures: std::collections::HashSet<&'static str> = [
        "self",
        "cls",
        "tmp_path",
        "tmpdir",
        "monkeypatch",
        "capsys",
        "capfd",
        "caplog",
        "request",
        "recwarn",
        "pytestconfig",
    ]
    .into_iter()
    .collect();

    let chars: Vec<char> = text.chars().collect();
    for i in 0..chars.len() {
        if chars[i] == '(' {
            let mut j = i;
            while j > 0 && (chars[j - 1].is_ascii_alphanumeric() || chars[j - 1] == '_') {
                j -= 1;
            }
            if j < i && (j == 0 || chars[j - 1] != '.') {
                let ident: String = chars[j..i].iter().collect();
                if !ident.is_empty()
                    && !ident.starts_with(|c: char| c.is_ascii_digit())
                    && !skip_calls.contains(ident.as_str())
                {
                    names.insert(ident);
                }
            }
        }
    }

    // Collect parameters from `def test_...(...)` signatures (including multiline).
    let lines: Vec<&str> = text.lines().collect();
    let mut idx = 0;
    while idx < lines.len() {
        let tr = lines[idx].trim_start();
        if tr.starts_with("def test_") || tr.starts_with("async def test_") {
            let mut sig = String::new();
            let mut k = idx;
            while k < lines.len() && k < idx + 10 {
                sig.push_str(lines[k]);
                sig.push(' ');
                if lines[k].contains(')') {
                    break;
                }
                k += 1;
            }
            if let (Some(open), Some(close)) = (sig.find('('), sig.find(')')) {
                if close > open + 1 {
                    for param in sig[open + 1..close].split(',') {
                        let pname = param
                            .split(':')
                            .next()
                            .unwrap_or("")
                            .split('=')
                            .next()
                            .unwrap_or("")
                            .trim();
                        if !pname.is_empty()
                            && pname.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                            && !skip_fixtures.contains(pname)
                        {
                            names.insert(pname.to_string());
                        }
                    }
                }
            }
        }
        if let Some(uf_pos) = tr.find("usefixtures(") {
            let rest = &tr[uf_pos + "usefixtures(".len()..];
            let inside = rest.split(')').next().unwrap_or("");
            for tok in inside.split(',') {
                let fname = tok.trim().trim_matches('"').trim_matches('\'');
                if !fname.is_empty() && !skip_fixtures.contains(fname) {
                    names.insert(fname.to_string());
                }
            }
        }
        idx += 1;
    }

    names
}

fn extract_python_defs_by_name(
    source: &str,
    names: &std::collections::BTreeSet<String>,
    already_shown_text: &str,
    max_lines: usize,
) -> Vec<String> {
    let lines: Vec<&str> = source.lines().collect();
    let mut out: Vec<String> = Vec::new();
    let mut used = 0usize;
    for name in names {
        if used >= max_lines {
            break;
        }
        let pat_def = format!("def {}(", name);
        let pat_async = format!("async def {}(", name);
        let pat_cls_paren = format!("class {}(", name);
        let pat_cls_colon = format!("class {}:", name);
        if already_shown_text.contains(&pat_def)
            || already_shown_text.contains(&pat_async)
            || already_shown_text.contains(&pat_cls_paren)
            || already_shown_text.contains(&pat_cls_colon)
        {
            continue;
        }
        let Some(def_idx) = lines.iter().position(|l| {
            let tr = l.trim_start();
            (tr.starts_with(&pat_def)
                || tr.starts_with(&pat_async)
                || tr.starts_with(&pat_cls_paren)
                || tr.starts_with(&pat_cls_colon))
                && (l.len() - tr.len()) == 0
        }) else {
            continue;
        };
        let start = python_decorator_start(&lines, def_idx);
        let end_idx = find_python_def_block(&lines, def_idx).min(start + 28);
        for (idx, line) in lines.iter().enumerate().take(end_idx).skip(start) {
            out.push(format!("  {:4} | {}", idx + 1, line));
            used += 1;
        }
    }
    out
}

fn resolve_traceback_path(raw_path: &str, test_path: &str) -> Option<std::path::PathBuf> {
    let trimmed = raw_path.trim().trim_matches('"');
    if trimmed.is_empty()
        || trimmed.contains(".venv/")
        || trimmed.contains("site-packages")
        || trimmed.starts_with("/usr/")
        || trimmed.starts_with("/lib/")
    {
        return None;
    }
    let p = std::path::Path::new(trimmed);
    if p.is_file() {
        return Some(p.to_path_buf());
    }
    let test_p = std::path::Path::new(test_path);
    let mut dir_opt = test_p.parent();
    while let Some(dir) = dir_opt {
        if dir.as_os_str().is_empty() {
            break;
        }
        let cand = dir.join(p);
        if cand.is_file() {
            return Some(cand);
        }
        dir_opt = dir.parent();
    }
    None
}

fn extract_traceback_source_slices(details: &str, test_path: &str) -> Vec<String> {
    let norm_test = test_path.trim_start_matches("./");
    let mut frames: Vec<(std::path::PathBuf, usize)> = Vec::new();
    let mut seen: std::collections::HashSet<(std::path::PathBuf, usize)> =
        std::collections::HashSet::new();

    for raw in details.lines() {
        let t = raw.trim();
        // Form 1: File "path/to/file.py", line 330, in func
        if let Some(fpos) = t.find("File \"") {
            let after_f = &t[fpos + 6..];
            if let Some(qend) = after_f.find('"') {
                let fpath = &after_f[..qend];
                if let Some(lpos) = after_f[qend..].find("line ") {
                    let digits: String = after_f[qend + lpos + 5..]
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect();
                    if let Ok(ln) = digits.parse::<usize>() {
                        if let Some(resolved) = resolve_traceback_path(fpath, test_path) {
                            let rstr = resolved.to_string_lossy();
                            if rstr.trim_start_matches("./") != norm_test
                                && seen.insert((resolved.clone(), ln))
                            {
                                frames.push((resolved, ln));
                            }
                        }
                    }
                }
            }
        }
        // Form 2: path/to/file.py:330: ValueError
        let mut search_from = 0;
        while let Some(rel) = t[search_from..].find(".py:") {
            let py_end = search_from + rel + 3;
            let start = t[..py_end]
                .rfind(|c: char| c.is_whitespace() || c == '"' || c == '`')
                .map(|i| i + 1)
                .unwrap_or(0);
            let fpath = &t[start..py_end];
            let digits: String =
                t[py_end + 1..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(ln) = digits.parse::<usize>() {
                if let Some(resolved) = resolve_traceback_path(fpath, test_path) {
                    let rstr = resolved.to_string_lossy();
                    if rstr.trim_start_matches("./") != norm_test
                        && seen.insert((resolved.clone(), ln))
                    {
                        frames.push((resolved, ln));
                    }
                }
            }
            search_from = py_end + 1;
        }
        if frames.len() >= 4 {
            break;
        }
    }

    let mut blocks = Vec::new();
    for (resolved, ln) in frames.into_iter().take(4) {
        let Ok(src) = std::fs::read_to_string(&resolved) else {
            continue;
        };
        let lines: Vec<&str> = src.lines().collect();
        if ln == 0 || ln > lines.len() {
            continue;
        }
        let s = ln.saturating_sub(11).max(1);
        let e = (ln + 10).min(lines.len());
        let mut body = Vec::new();
        for idx in s..=e {
            let mark = if idx == ln { ">" } else { " " };
            body.push(format!("{}{:4} | {}", mark, idx, lines[idx - 1]));
        }
        blocks.push(format!(
            "[TRACEBACK_SOURCE] {}:{}\n{}\n[END_TRACEBACK_SOURCE]",
            resolved.to_string_lossy(),
            ln,
            body.join("\n")
        ));
    }
    blocks
}

fn enrich_conformance_slice_with_context(
    disk_content: &str,
    details: &str,
    path: &str,
    base_slice: &str,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let multi_test_slice = extract_enclosing_failing_tests(disk_content, details, path);
    let primary_slice =
        if !multi_test_slice.is_empty() { multi_test_slice } else { base_slice.to_string() };
    if path.ends_with(".py") && !primary_slice.contains("   1 | ") {
        let mut header_end = 0usize;
        let all_lines: Vec<&str> = disk_content.lines().collect();
        for (idx, line) in all_lines.iter().take(45).enumerate() {
            let trimmed = line.trim_start();
            if !line.starts_with(' ')
                && !line.starts_with('\t')
                && (trimmed.starts_with("def ")
                    || trimmed.starts_with("async def ")
                    || trimmed.starts_with("class ")
                    || trimmed.starts_with('@'))
            {
                break;
            }
            header_end = idx + 1;
        }
        while header_end > 0 && all_lines[header_end - 1].trim().is_empty() {
            header_end -= 1;
        }
        let has_import = all_lines[..header_end].iter().any(|l| {
            let t = l.trim_start();
            t.starts_with("import ") || t.starts_with("from ")
        });
        if has_import {
            let header_body: Vec<String> = all_lines[..header_end]
                .iter()
                .enumerate()
                .map(|(i, l)| format!("{:4} | {}", i + 1, l))
                .collect();
            parts.push(format!("# Module header & imports:\n{}", header_body.join("\n")));
        }
    }
    if !primary_slice.is_empty() {
        parts.push(primary_slice.clone());
    }

    // Extract referenced helpers/fixtures from the primary slice (and 1-hop dependencies).
    let mut refs = collect_python_call_and_fixture_names(&primary_slice);
    let mut helper_lines = extract_python_defs_by_name(disk_content, &refs, &primary_slice, 200);
    if !helper_lines.is_empty() {
        let hop2 = collect_python_call_and_fixture_names(&helper_lines.join("\n"));
        refs.extend(hop2);
        let extra_shown = format!("{}\n{}", primary_slice, helper_lines.join("\n"));
        let mut hop2_lines = extract_python_defs_by_name(disk_content, &refs, &extra_shown, 100);
        helper_lines.append(&mut hop2_lines);
    }

    // Also inspect sibling/parent conftest.py for unresolved fixture parameters.
    let test_p = std::path::Path::new(path);
    for dir in [test_p.parent(), test_p.parent().and_then(|d| d.parent())].into_iter().flatten() {
        let conftest = dir.join("conftest.py");
        if conftest.is_file() {
            if let Ok(cf_src) = std::fs::read_to_string(&conftest) {
                let shown = format!("{}\n{}", primary_slice, helper_lines.join("\n"));
                let mut cf_lines = extract_python_defs_by_name(&cf_src, &refs, &shown, 40);
                if !cf_lines.is_empty() {
                    helper_lines.push(format!("# from {}", conftest.to_string_lossy()));
                    helper_lines.append(&mut cf_lines);
                }
            }
        }
    }

    if !helper_lines.is_empty() {
        parts.push(format!("# Referenced helpers & fixtures:\n{}", helper_lines.join("\n")));
    }

    let tb_blocks = extract_traceback_source_slices(details, path);
    if !tb_blocks.is_empty() {
        parts.push(tb_blocks.join("\n"));
    }

    let import_hints = extract_import_export_hints(details, path);
    if !import_hints.is_empty() {
        parts.push(import_hints.join("\n"));
    }

    parts.join("\n")
}

fn find_symbol_in_py_dir(dir: &std::path::Path, sym: &str) -> Option<String> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten().take(24) {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if !fname.ends_with(".py") || fname == "__init__.py" || fname.starts_with("test_") {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(&p) else {
            continue;
        };
        let p_def = format!("def {}(", sym);
        let p_cls1 = format!("class {}(", sym);
        let p_cls2 = format!("class {}:", sym);
        let p_eq = format!("{} =", sym);
        if src.lines().any(|l| {
            !l.starts_with(' ')
                && !l.starts_with('\t')
                && (l.starts_with(&p_def)
                    || l.starts_with(&p_cls1)
                    || l.starts_with(&p_cls2)
                    || l.starts_with(&p_eq))
        }) {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

fn extract_import_export_hints(details: &str, test_path: &str) -> Vec<String> {
    let mut hints: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut init_shown: std::collections::HashSet<String> = std::collections::HashSet::new();
    let test_p = std::path::Path::new(test_path);

    for line in details.lines() {
        if hints.len() >= 6 {
            break;
        }
        let t = line.trim();
        if let Some(idx) = t.find("cannot import name '") {
            let after = &t[idx + "cannot import name '".len()..];
            if let Some(q1) = after.find('\'') {
                let sym = &after[..q1];
                if let Some(fpos) = after[q1..].find("from '") {
                    let pkg_part = &after[q1 + fpos + "from '".len()..];
                    if let Some(q2) = pkg_part.find('\'') {
                        let pkg = &pkg_part[..q2];
                        let init_path = pkg_part[q2..]
                            .find('(')
                            .and_then(|op| {
                                let rp = &pkg_part[q2 + op + 1..];
                                rp.find(')').map(|cl| &rp[..cl])
                            })
                            .unwrap_or("");
                        let pkg_dir = if !init_path.is_empty() {
                            std::path::Path::new(init_path).parent().map(|p| p.to_path_buf())
                        } else {
                            test_p
                                .parent()
                                .and_then(|d| d.parent())
                                .map(|r| r.join(pkg.replace('.', "/")))
                        };
                        if let Some(dir) = pkg_dir {
                            if let Some(df) = find_symbol_in_py_dir(&dir, sym) {
                                let stem = std::path::Path::new(&df)
                                    .file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("");
                                let key = format!("{}:{}:{}", pkg, stem, sym);
                                if seen.insert(key) && !stem.is_empty() {
                                    hints.push(format!(
                                        concat!(
                                            "# Export hint: `{}` is in `{}` ",
                                            "(use `from {}.{} import {}`)"
                                        ),
                                        sym, df, pkg, stem, sym
                                    ));
                                }
                            }
                            let init_f = dir.join("__init__.py");
                            let init_key = init_f.to_string_lossy().into_owned();
                            if init_f.is_file() && init_shown.insert(init_key.clone()) {
                                if let Ok(src) = std::fs::read_to_string(&init_f) {
                                    let preview: Vec<&str> = src
                                        .lines()
                                        .filter(|l| {
                                            let lt = l.trim();
                                            !lt.is_empty() && !lt.starts_with('#')
                                        })
                                        .take(25)
                                        .collect();
                                    if !preview.is_empty() {
                                        hints.push(format!(
                                            "# Exports in {}:\n{}",
                                            init_key,
                                            preview.join("\n")
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        } else if let Some(idx) = t.find("NameError: name '") {
            let after = &t[idx + "NameError: name '".len()..];
            if let Some(q1) = after.find('\'') {
                let sym = &after[..q1];
                if let Some(root) = test_p.parent().and_then(|d| d.parent()) {
                    if let Ok(subs) = std::fs::read_dir(root) {
                        for sub in subs.flatten().take(10) {
                            let sd = sub.path();
                            let sname = sd.file_name().and_then(|s| s.to_str()).unwrap_or("");
                            if !sd.is_dir()
                                || sname.starts_with('.')
                                || sname == "tests"
                                || sname == "__pycache__"
                            {
                                continue;
                            }
                            if let Some(df) = find_symbol_in_py_dir(&sd, sym) {
                                let stem = std::path::Path::new(&df)
                                    .file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("");
                                let key = format!("ne:{}:{}", sname, sym);
                                if seen.insert(key) && !stem.is_empty() {
                                    hints.push(format!(
                                        concat!(
                                            "# Missing import hint: `{}` is ",
                                            "in `{}` (`from {}.{} import {}`)"
                                        ),
                                        sym, df, sname, stem, sym
                                    ));
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
    hints
}

fn non_python_deliverable_defects(content: &str) -> Vec<String> {
    let mut defects = Vec::new();
    let trimmed = content.trim();
    if trimmed.len() < 8 {
        defects
            .push(format!("source deliverable too short ({} bytes); likely a stub", trimmed.len()));
    }
    let todo_only = trimmed.lines().filter(|l| !l.trim().is_empty()).all(|l| {
        let t = l.trim().to_ascii_lowercase();
        t.starts_with("// todo")
            || t.starts_with("# todo")
            || t.starts_with("/* todo")
            || t == "pass"
            || t.starts_with("unimplemented!")
            || t.starts_with("todo!")
    });
    if todo_only && !trimmed.is_empty() {
        defects.push("source deliverable is only TODO/unimplemented placeholders".into());
    }
    defects
}

fn build_write_conformance_repair_guidance(
    failures: &[String],
    joined_failures: &str,
    any_existing_multiline: bool,
) -> String {
    let is_py_test = joined_failures.contains("pytest check failed:")
        || failures.iter().any(|fail| {
            let p = fail.split(':').next().unwrap_or("").trim().trim_matches('`');
            crate::cortical::python_conformance::is_python_test_file(p)
        });
    let ref_rule = if is_py_test {
        " CRITICAL: Reference implementations MUST use the module's actual weights (e.g. module.gate_proj.weight) not torch.randn(). Only torch.manual_seed and module instantiation is allowed for setup."
    } else {
        ""
    };
    if any_existing_multiline && is_py_test {
        format!(
            "The file already exists on disk (see [CONFORMANCE_FILE_SLICE]). Fix the failing test by editing the assertion AND any setup lines in the enclosing function. If a prior edit on the same range was vetoed as duplicate, widen the range or target the setup region. For ImportError: replace the entire import block with only symbols that exist in the module source. For shape errors: read the module source for expected input dimensions. For assertion off-by-one: trace the exact index computation. Do NOT rewrite with `write_file` unless all surgical approaches failed.{}",
            ref_rule
        )
    } else if any_existing_multiline {
        "The file already exists on disk (see [CONFORMANCE_FILE_SLICE]). Fix the reported defect cleanly using surgical `diff_patch`, `replace_lines`, or `patch_function` edits rather than an empty or placeholder rewrite."
            .to_string()
    } else {
        format!(
            "Fix the existing file cleanly using surgical `diff_patch` or `replace_lines` edits (or `write_file` only if a full rewrite is simpler) so every requirement is met.{}",
            ref_rule
        )
    }
}

#[cfg(test)]
mod conformance_context_enrichment_tests {
    use super::{
        enrich_conformance_slice_with_context, extract_enclosing_failing_tests,
        extract_traceback_source_slices, summarize_conf_reason,
    };

    #[test]
    fn summarize_conf_reason_keeps_assertion_and_location_on_one_line() {
        let details = "tests/test_a.py: FAILED tests/test_a.py::test_fwd
E   ValueError: expected [B, 3, 32, 32]
glm53_flash/vision.py:330: ValueError
";
        let r = summarize_conf_reason(details);
        assert!(!r.contains('\n'));
        assert!(!r.contains(']'));
        assert!(r.contains("test_fwd"));
        assert!(r.contains("ValueError"));
        assert!(r.contains("glm53_flash/vision.py:330"));
    }

    #[test]
    fn summarize_conf_reason_keeps_tensor_diff_detail() {
        let details = concat!(
            "FAILED tests/t.py::test_proj\n",
            "E   AssertionError: Tensor-likes are not close!\n",
            "E   Greatest absolute difference: 0.42 at index (0, 3)\n",
            "tests/t.py:42: AssertionError\n",
        );
        let r = summarize_conf_reason(details);
        assert!(r.contains("0.42 at index (0, 3)"), "got: {r}");
        assert!(r.contains("tests/t.py:42"), "got: {r}");
    }

    #[test]
    fn enclosing_failing_tests_brackets_long_functions_and_multi_failures() {
        let mut src = String::new();
        src.push_str(
            "def _helper_cfg():
    return 16

",
        );
        src.push_str(
            "def test_one():
    cfg = _helper_cfg()
",
        );
        for i in 0..90 {
            src.push_str(&format!(
                "    v_{} = {}
",
                i, i
            ));
        }
        src.push_str(
            "    assert cfg == 999

",
        );
        src.push_str(
            "def test_two():
    assert False
",
        );

        let details = "FAILED tests/test_u.py::test_one - AssertionError
FAILED tests/test_u.py::test_two - AssertionError
tests/test_u.py:96: AssertionError
tests/test_u.py:99: AssertionError
";
        let sliced = extract_enclosing_failing_tests(&src, details, "tests/test_u.py");
        assert!(sliced.contains("def test_one():"), "missing test_one header");
        assert!(sliced.contains("assert cfg == 999"), "missing deep failing assertion");
        assert!(sliced.contains("def test_two():"), "missing second failing test");

        let enriched = enrich_conformance_slice_with_context(&src, details, "tests/test_u.py", "");
        assert!(enriched.contains("def _helper_cfg():"), "missing ordinary helper");
    }

    #[test]
    fn traceback_source_slices_resolves_imported_module_relative_to_test_root() {
        let dir = std::env::temp_dir().join(format!("athena_tb_slice_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("pkg")).unwrap();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(
            dir.join("pkg/vision.py"),
            "line1 = 1
line2 = 2
raise ValueError('bad shape')
line4 = 4
",
        )
        .unwrap();
        std::fs::write(
            dir.join("tests/test_u.py"),
            "def test_x():
    pass
",
        )
        .unwrap();

        let details = "pkg/vision.py:3: ValueError: bad shape
";
        let test_path = dir.join("tests/test_u.py").to_string_lossy().to_string();
        let blocks = extract_traceback_source_slices(details, &test_path);
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].contains("[TRACEBACK_SOURCE]"));
        assert!(blocks[0].contains(">   3 | raise ValueError('bad shape')"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enclosing_failing_tests_includes_multiline_parametrize_decorator() {
        let src = concat!(
            "@pytest.mark.parametrize(\n",
            "    \"x,y\",\n",
            "    [\n",
            "        (1, 2),\n",
            "    ],\n",
            ")\n",
            "def test_param_case(x, y):\n",
            "    assert x == y\n"
        );
        let details = concat!(
            "FAILED tests/test_p.py::test_param_case[1-2]\n",
            "tests/test_p.py:8: AssertionError\n"
        );
        let sliced = extract_enclosing_failing_tests(src, details, "tests/test_p.py");
        assert!(sliced.contains("@pytest.mark.parametrize("), "got: {sliced}");
        assert!(sliced.contains("(1, 2)"), "got: {sliced}");
    }

    #[test]
    fn import_export_hints_locate_submodule_definition() {
        let dir = std::env::temp_dir().join(format!("athena_imp_hint_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("mypkg")).unwrap();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(dir.join("mypkg/__init__.py"), "from .sub import A\n").unwrap();
        std::fs::write(dir.join("mypkg/sub.py"), "class B:\n    pass\n").unwrap();
        let init_p = dir.join("mypkg/__init__.py").to_string_lossy().into_owned();
        let test_p = dir.join("tests/test_x.py").to_string_lossy().into_owned();
        let details = format!("E   ImportError: cannot import name 'B' from 'mypkg' ({init_p})");
        let hints = super::extract_import_export_hints(&details, &test_p);
        let joined = hints.join("\n");
        assert!(joined.contains("from mypkg.sub import B"), "got: {joined}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn conformance_slice_includes_module_import_header_when_present() {
        let mut src = String::from("from __future__ import annotations\nimport torch\n\n");
        for i in 0..10 {
            src.push_str(&format!("def _pad_{}():\n    pass\n\n", i));
        }
        src.push_str("def test_target():\n    assert answer_only_labels is not None\n");
        let details = "FAILED tests/test_u.py::test_target - NameError: name 'answer_only_labels' is not defined\ntests/test_u.py:25: NameError\n";
        let enriched = enrich_conformance_slice_with_context(&src, details, "tests/test_u.py", "");
        assert!(enriched.contains("# Module header & imports:"), "missing import header");
        assert!(enriched.contains("   2 | import torch"), "missing numbered import line");
        assert!(enriched.contains("def test_target():"), "missing failing test");
    }

    #[test]
    fn non_python_stub_check_allows_minimal_rust_and_flags_stubs() {
        assert!(super::non_python_deliverable_defects("fn a() -> i32 { 2 }").is_empty());
        assert!(!super::non_python_deliverable_defects("").is_empty());
        assert!(!super::non_python_deliverable_defects("todo!()").is_empty());
    }

    #[test]
    fn repair_guidance_scopes_torch_rule_to_python_tests_only() {
        let rs_fail = vec!["`pivot_test.rs`: bad".to_string()];
        let rs_msg = super::build_write_conformance_repair_guidance(&rs_fail, &rs_fail[0], false);
        assert!(!rs_msg.contains("gate_proj"));
        assert!(!rs_msg.contains("torch.randn"));
        let py_fail = vec!["`tests/test_u.py`: pytest check failed: err".to_string()];
        let py_msg = super::build_write_conformance_repair_guidance(&py_fail, &py_fail[0], true);
        assert!(py_msg.contains("gate_proj"));
    }
}

fn extract_numbered_failure_slices(content: &str, details: &str, path: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let total = lines.len();
    let basename = std::path::Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or(path);
    let mut hit_lines: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();

    for raw_line in details.lines() {
        let mut search_from = 0;
        while let Some(rel_idx) = raw_line[search_from..].find(basename) {
            let after = &raw_line[search_from + rel_idx + basename.len()..];
            if let Some(rest) = after.strip_prefix(':') {
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(ln) = digits.parse::<usize>() {
                    if ln >= 1 && ln <= total {
                        hit_lines.insert(ln);
                    }
                }
            }
            search_from += rel_idx + basename.len();
        }
        let mut line_from = 0;
        while let Some(rel) = raw_line[line_from..].find("line ") {
            let pos = line_from + rel + 5;
            let digits: String =
                raw_line[pos..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(ln) = digits.parse::<usize>() {
                if ln >= 1 && ln <= total {
                    hit_lines.insert(ln);
                }
            }
            line_from = pos;
        }
        if hit_lines.len() >= 5 {
            break;
        }
    }

    if hit_lines.is_empty() {
        for seg in details.split('|') {
            let needle = seg.trim();
            if needle.len() < 12
                || needle.starts_with("^^^")
                || needle.contains("SyntaxError:")
                || needle.contains("IndentationError:")
                || needle.contains("pytest check failed:")
            {
                continue;
            }
            for (idx, line) in lines.iter().enumerate() {
                if line.contains(needle) {
                    hit_lines.insert(idx + 1);
                    if hit_lines.len() >= 5 {
                        break;
                    }
                }
            }
            if hit_lines.len() >= 5 {
                break;
            }
        }
    }

    let mut windows: Vec<(usize, usize)> = if hit_lines.is_empty() {
        vec![(1, total.min(35))]
    } else {
        hit_lines
            .into_iter()
            .take(4)
            .map(|ln| (ln.saturating_sub(4).max(1), (ln + 4).min(total)))
            .collect()
    };

    windows.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in windows {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 + 1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }

    let mut out = Vec::new();
    let mut emitted = 0usize;
    for (idx, (s, e)) in merged.iter().enumerate() {
        if idx > 0 {
            out.push("...".to_string());
        }
        for ln in *s..=*e {
            if emitted >= 55 {
                out.push("... [truncated]".to_string());
                return out.join("\n");
            }
            out.push(format!("{:>4} | {}", ln, lines[ln - 1]));
            emitted += 1;
        }
    }
    out.join("\n")
}
