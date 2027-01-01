//! Prompt construction, coder/propose dispatch, post-proposal recovery, and escalation.

use super::super::preflight::*;
use super::super::recovery_gates::*;
use super::super::write_gate::deliverable_contract_defects;
use super::super::*;
use super::strategize_phase::StrategyPhaseState;
use super::{
    build_enhanced_mission, strategize_locked_hint, strategize_needs_read, stripped_rfind_pair,
};
use uuid::Uuid;

pub(super) struct ProposalBatch {
    pub(super) enhanced_mission: String,
    pub(super) proposal_strategy: String,
    pub(super) raw_proposal: String,
    pub(super) actions: Vec<AgentAction>,
    pub(super) extract_failed: bool,
}

pub(super) enum PostProposalOutcome {
    Proceed { actions: Vec<AgentAction>, raw_proposal: String, used_coder_recovery: bool },
    Return(CortexState),
}

impl CorticalLoop {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn acquire_proposal_actions(
        &mut self,
        turn: u32,
        session: &mut EpistemicSession,
        mission: &str,
        world_context: &str,
        status: &ContractStatus,
        evidence_history: &str,
        phase: &mut StrategyPhaseState,
    ) -> Option<ProposalBatch> {
        let base_mission = build_enhanced_mission(
            mission,
            session,
            status,
            phase.write_phase_ready,
            &phase.unwritten_targets,
            phase.coverage_gap,
        );
        let with_write_req = append_structured_write_requirements(session, phase, base_mission);
        let enhanced_mission = self.attach_conformance_feedback(session, phase, with_write_req);

        self.defer_python_coder_write_if_unread(session, phase);

        let proposal_strategy = veto_pivot_strategy(&phase.active_strategy, session);
        let proposal_strategy = if proposal_strategy.is_empty() {
            "satisfy the mission objective using the evidence gathered so far".to_string()
        } else {
            proposal_strategy
        };

        let (direct_coder_py_path, direct_coder_code) =
            self.maybe_run_coder_fast_path(session, mission, phase).await;

        let direct_conformance_halt = self.conformance_halt_fast_path(
            session,
            &proposal_strategy,
            &phase.active_strategy,
            &phase.unwritten_targets,
        );

        let (raw_proposal, actions, extract_failed) =
            match (direct_coder_py_path, direct_coder_code, direct_conformance_halt) {
                (Some(dpath), Some(code), _) => {
                    let content = if dpath.ends_with(".py") && std::path::Path::new(&dpath).is_file() {
                        merge_preserving_passing_tests_with_evidence(
                            &dpath,
                            &code,
                            &session.local_evidence,
                        )
                    } else {
                        code
                    };
                    let synth = vec![AgentAction::WriteFile {
                        _thought_process: None,
                        path: dpath,
                        content,
                        reasoning: "Direct coder generation for code deliverable.".to_string(),
                        confidence: 0.9,
                    }];
                    ("[direct coder_write]".to_string(), synth, false)
                }
                (_, _, Some(halt_reasoning)) => {
                    let synth = vec![AgentAction::Halt {
                        _thought_process: None,
                        reasoning: halt_reasoning,
                    }];
                    ("[direct conformance_halt]".to_string(), synth, false)
                }
                _ => {
                    session.budget.record_call();
                    match self
                        .request_proposal(
                            turn,
                            &enhanced_mission,
                            &proposal_strategy,
                            world_context,
                            evidence_history,
                        )
                        .await
                    {
                        Some(proposal) => proposal,
                        None => return None,
                    }
                }
            };
        Some(ProposalBatch {
            enhanced_mission,
            proposal_strategy,
            raw_proposal,
            actions,
            extract_failed,
        })
    }

    fn attach_conformance_feedback(
        &self,
        session: &EpistemicSession,
        phase: &StrategyPhaseState,
        enhanced_mission: String,
    ) -> String {
        // P0-a: attach conformance feedback to THIS turn's prompt. Never
        // mutates evidence, so it cannot accumulate or self-match.
        let conf_feedback =
            crate::cortical::prompt_builder::conformance_feedback(&session.local_evidence);
        if conf_feedback.is_empty() {
            return enhanced_mission;
        }

        let locked_target_hint = strategize_locked_hint::locked_target_hint(
            &phase.active_strategy,
            &conf_feedback,
            &session.local_evidence,
        );
        let has_impl = session.contract.required_artifact_paths.iter().any(|a| {
            let p = a.path.to_ascii_lowercase();
            let code = [".py", ".rs", ".ts", ".js"].iter().any(|e| p.ends_with(e));
            let test = p.contains("test_")
                || p.contains("_test.")
                || p.contains(".test.")
                || p.contains("/tests/");
            code && !test
        });
        let edit_tgt = phase
            .active_strategy
            .strip_prefix("surgical_edit:")
            .or_else(|| phase.active_strategy.strip_prefix("edit_or_write:"))
            .map(str::trim)
            .filter(|p| !p.is_empty());
        let src_preview =
            if !conf_feedback.contains(crate::evidence_markers::tag::CONFORMANCE_FILE_SLICE) {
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
    }

    fn defer_python_coder_write_if_unread(
        &self,
        session: &EpistemicSession,
        phase: &mut StrategyPhaseState,
    ) {
        let Some(dpath) = phase
            .active_strategy
            .strip_prefix("write_file:")
            .map(str::trim)
            .filter(|p| p.ends_with(".py"))
        else {
            return;
        };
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
            phase.active_strategy = next_read;
        }
    }

    async fn maybe_run_coder_fast_path(
        &mut self,
        session: &mut EpistemicSession,
        mission: &str,
        phase: &StrategyPhaseState,
    ) -> (Option<String>, Option<String>) {
        let direct_coder_py_path = resolve_direct_coder_target(session, phase);
        let mut direct_coder_code: Option<String> = None;
        if let Some(ref dpath) = direct_coder_py_path {
            let lang_name = coder_lang_label(dpath);
            let esc_defects = build_deadlock_coder_defects(session, phase, dpath, lang_name);
            self.log(format!(
                concat!(
                    "\x1b[1;35m>> [CODER FAST-PATH]\x1b[0m {} ",
                    "deliverable `{}`; generating via coder_write."
                ),
                lang_name, dpath
            ));
            session.budget.record_call();
            direct_coder_code = self.coder_write(session, mission, dpath, &esc_defects).await;
            if direct_coder_code.is_some() && phase.deadlock_coder_target.is_some() {
                session
                    .local_evidence
                    .push_str(&format!("\n[CODER_RECOVERY] Escalated `{}`.\n", dpath));
            }
        }
        (direct_coder_py_path, direct_coder_code)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn recover_and_escalate_actions(
        &mut self,
        session: &mut EpistemicSession,
        mission: &str,
        world_context: &str,
        h_id: Uuid,
        current_belief: f32,
        status: &ContractStatus,
        evidence_history: &str,
        allow_full_rewrite: bool,
        phase: &mut StrategyPhaseState,
        batch: ProposalBatch,
    ) -> Result<PostProposalOutcome> {
        let ProposalBatch {
            enhanced_mission,
            proposal_strategy,
            mut raw_proposal,
            mut actions,
            mut extract_failed,
        } = batch;
        normalize_proposed_actions(&mut actions);

        self.salvage_empty_actions(
            session,
            status,
            phase,
            &enhanced_mission,
            &proposal_strategy,
            world_context,
            evidence_history,
            &mut raw_proposal,
            &mut actions,
            &mut extract_failed,
        )
        .await;

        self.try_recover_leaked_tool_command(
            session,
            &phase.active_strategy,
            &raw_proposal,
            &mut actions,
        );

        self.clean_halt_text(
            session,
            &mut actions,
            *status == ContractStatus::Satisfied,
            phase.unwritten_targets.is_empty(),
        );

        self.try_inject_satisfied_auto_halt(
            session,
            status,
            phase,
            &mut raw_proposal,
            &mut actions,
            extract_failed,
        );

        if let Some(escalated) = self.try_escalate_halt_rejections(
            session,
            h_id,
            current_belief,
            status,
            phase,
            &mut actions,
        ) {
            return Ok(PostProposalOutcome::Return(escalated));
        }

        // CODER RECOVERY: under a surgical lock on a .py deliverable the strategist can
        // loop on prose-only (unparseable) proposals until PARSE_LOOP kills the node.
        // Regenerate the whole file via the coder path with the latest failure and the
        // current file as feedback. Bounded to 3 per node.
        let used_coder_recovery = if raw_proposal == "[direct coder_write]"
            && phase.deadlock_coder_target.is_some()
        {
            true
        } else {
            self.recover_via_coder(
                session,
                mission,
                &phase.deadlock_coder_target,
                &phase.stuck_forced_reread_target,
                allow_full_rewrite,
                &mut phase.active_strategy,
                &mut actions,
            )
            .await
        };

        self.try_coverage_parse_fault_fallback(session, phase, &mut actions);

        if actions.is_empty() {
            return Ok(PostProposalOutcome::Return(self.recover_parse_fault(
                session,
                &raw_proposal,
                &phase.active_strategy,
                current_belief,
            )?));
        }
        Ok(PostProposalOutcome::Proceed { actions, raw_proposal, used_coder_recovery })
    }

    #[allow(clippy::too_many_arguments)]
    async fn salvage_empty_actions(
        &mut self,
        session: &mut EpistemicSession,
        status: &ContractStatus,
        phase: &StrategyPhaseState,
        enhanced_mission: &str,
        proposal_strategy: &str,
        world_context: &str,
        evidence_history: &str,
        raw_proposal: &mut String,
        actions: &mut Vec<AgentAction>,
        extract_failed: &mut bool,
    ) {
        if actions.is_empty() {
            if let Some(intercepted) =
                crate::action_intercept::intercept_fallback_action(raw_proposal)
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

        if actions.is_empty() && !proposal_was_malformed(raw_proposal) {
            session.budget.record_call();
            self.retry_strict_json(
                raw_proposal,
                actions,
                extract_failed,
                &phase.active_strategy,
                enhanced_mission,
                proposal_strategy,
                world_context,
                evidence_history,
            )
            .await;
        }

        if actions.is_empty() {
            // Synthesize a halt ONLY from prose-only output. A JSON proposal
            // that failed schema validation must fall through to the
            // parse-fault recovery path instead of manufacturing a halt.
            if *status == ContractStatus::Satisfied
                && !session.compile_remediation.is_active()
                && crate::cortical::util::should_synthesize_halt(raw_proposal)
            {
                actions.push(AgentAction::Halt {
                    _thought_process: None,
                    reasoning: "Model declared task complete".to_string(),
                });
            }
        }
    }

    fn try_recover_leaked_tool_command(
        &self,
        session: &EpistemicSession,
        active_strategy: &str,
        raw_proposal: &str,
        actions: &mut Vec<AgentAction>,
    ) {
        // RECOVER THE MODEL'S REAL INTENT: honour a leaked native execute_command tail only
        // for read-only missions, safe read-only commands, and unattempted action keys.
        if !should_recover_leaked_execute_command(
            session.contract.read_only,
            active_strategy,
            actions,
        ) {
            return;
        }
        let Some(cmd) = leaked_execute_command(raw_proposal) else {
            return;
        };
        if !crate::cortical::read_only_gate::is_read_only_safe_command(&cmd) {
            return;
        }
        let leaked = AgentAction::ExecuteCommand {
            _thought_process: None,
            command: cmd,
            reasoning: "Recovered from the strategist's leaked tool-call tail.".to_string(),
            confidence: 0.9,
        };
        let key = crate::cortical::critic_filter::attempt_key(session, &leaked);
        if session.global_action_attempt_count(&key) == 0 {
            self.log(
                "\x1b[1;36m>> [CORTEX] Recovered a leaked execute_command tool call from the proposal.\x1b[0m"
                    .to_string(),
            );
            *actions = vec![leaked];
        }
    }

    fn try_inject_satisfied_auto_halt(
        &self,
        session: &EpistemicSession,
        status: &ContractStatus,
        phase: &StrategyPhaseState,
        raw_proposal: &mut String,
        actions: &mut Vec<AgentAction>,
        extract_failed: bool,
    ) {
        if !can_inject_auto_halt(session, status, phase, raw_proposal, actions, extract_failed) {
            return;
        }
        self.log(
            "\x1b[1;36m>> [CORTEX] Contract satisfied; automatically injecting Halt action.\x1b[0m"
                .to_string(),
        );
        let halt_reasoning = auto_halt_report_gate_pass(&session.local_evidence);
        *raw_proposal = serde_json::json!([{
            "type": "halt",
            "reasoning": halt_reasoning,
        }])
        .to_string();
        *actions = vec![AgentAction::Halt { _thought_process: None, reasoning: halt_reasoning }];
    }

    fn try_escalate_halt_rejections(
        &self,
        session: &mut EpistemicSession,
        h_id: Uuid,
        current_belief: f32,
        status: &ContractStatus,
        phase: &mut StrategyPhaseState,
        actions: &mut Vec<AgentAction>,
    ) -> Option<CortexState> {
        let streak = halt_rejection_count(&session.local_evidence);
        let only_halt = actions.len() == 1 && matches!(actions[0], AgentAction::Halt { .. });
        let coverage_clean = session
            .coverage
            .largest_interior_gap()
            .or_else(|| session.coverage.largest_gap())
            .is_none();
        if streak < 3
            || *status != ContractStatus::Satisfied
            || !phase.unwritten_targets.is_empty()
            || !only_halt
            || !coverage_clean
        {
            return None;
        }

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
            return Some(CortexState::Fail { belief: current_belief.min(0.49) });
        }

        let digest = auto_halt_report_gate_pass(&session.local_evidence);
        if session.contract.read_only && session.contract.required_artifact_paths.is_empty() {
            self.log(format!(
                "\x1b[1;35m>> [DIGEST ESCALATION]\x1b[0m {} consecutive halt rejections on pure read-only contract; completing node with digest.",
                streak
            ));
            return Some(CortexState::Complete {
                belief: current_belief.max(0.90),
                evidence: session.collect_evidence(h_id),
            });
        }
        if format!("{:?}", session.contract).contains("ExpectedFailureEvidenced") {
            return Some(CortexState::Fail { belief: current_belief.min(0.49) });
        }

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
        phase.active_strategy = format!("write_file:{}", esc_path);
        *actions = vec![AgentAction::WriteFile {
            _thought_process: None,
            path: esc_path,
            content: digest,
            reasoning: "Escalation sidecar write after consecutive halt digest rejections."
                .to_string(),
            confidence: 0.9,
        }];
        None
    }

    fn try_coverage_parse_fault_fallback(
        &self,
        session: &EpistemicSession,
        phase: &mut StrategyPhaseState,
        actions: &mut Vec<AgentAction>,
    ) {
        if !actions.is_empty() || consecutive_parse_faults(&session.local_evidence) < 2 {
            return;
        }
        let (Some((gap_s, gap_e)), Some(gap_path)) =
            (phase.coverage_gap, session.coverage.current_path().map(|p| p.to_string()))
        else {
            return;
        };
        let clean_fb = strip_read_bodies_for_markers(&session.local_evidence);
        let gap_already_tried = clean_fb.contains(&format!(
            "{} File: {} | Lines {}-",
            crate::evidence_markers::tag::READ_CHUNK_OK,
            gap_path,
            gap_s
        )) || clean_fb
            .contains(&format!("read_file_chunk:{}:{}@", gap_path, gap_s));
        if gap_already_tried {
            return;
        }
        let gap_len = (gap_e as i64 - gap_s as i64 + 1).clamp(1, 400);
        if let Ok(fallback) = serde_json::from_value::<AgentAction>(serde_json::json!({
            "type": "read_file_chunk",
            "path": gap_path,
            "start_line": gap_s,
            "max_lines": gap_len,
            "reasoning": "Deterministic coverage fallback after repeated strategist parse faults."
        })) {
            phase.active_strategy = format!("read_file_chunk:{}", gap_path);
            self.log(format!(
                "\x1b[1;36m>> [CORTEX] Strategist failed to emit a parsable action twice; issuing the ledger-mandated read_file_chunk {}-{} of `{}` directly.\x1b[0m",
                gap_s, gap_e, gap_path
            ));
            actions.push(fallback);
        }
    }
}

fn append_structured_write_requirements(
    session: &EpistemicSession,
    phase: &StrategyPhaseState,
    enhanced_mission: String,
) -> String {
    // Write-phase prompt template: constrain output structure so there is no
    // room to quote source code verbatim and trigger mid-argument truncation.
    let requires_structured_deliverable =
        crate::completion_engine::requires_semantic_verification(&session.contract.objective)
            || !deliverable_contract_defects(&session.contract.objective, "").is_empty();
    let target_is_code = session
        .contract
        .required_artifact_paths
        .first()
        .map(|a| [".py", ".rs", ".ts", ".js", ".sh"].iter().any(|e| a.path.ends_with(e)))
        .unwrap_or(false);
    if !(phase.write_phase_ready || phase.active_strategy.starts_with("write_file:"))
        || !requires_structured_deliverable
        || target_is_code
    {
        return enhanced_mission;
    }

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
}

fn resolve_direct_coder_target(
    session: &EpistemicSession,
    phase: &StrategyPhaseState,
) -> Option<String> {
    phase.deadlock_coder_target.clone().or_else(|| {
        phase
            .active_strategy
            .strip_prefix("write_file:")
            .map(str::trim)
            .filter(|p| {
                let is_code = matches!(
                    std::path::Path::new(p).extension().and_then(|e| e.to_str()),
                    Some(
                        "py" | "rs"
                            | "go"
                            | "ts"
                            | "tsx"
                            | "js"
                            | "jsx"
                            | "mjs"
                            | "php"
                            | "zig"
                            | "c"
                            | "cc"
                            | "cpp"
                            | "cxx"
                            | "hpp"
                    )
                );
                if !is_code {
                    return false;
                }
                // Route through coder if the file does not exist, had a parse veto, OR is large
                if !std::path::Path::new(p).is_file()
                    || session.local_evidence.contains("content does not parse")
                {
                    return true;
                }
                std::fs::read_to_string(p).map(|c| c.lines().count() > 100).unwrap_or(false)
            })
            .map(str::to_string)
    })
}

fn coder_lang_label(path: &str) -> &'static str {
    match std::path::Path::new(path).extension().and_then(|e| e.to_str()) {
        Some("rs") => "Rust",
        Some("ts" | "tsx") => "TypeScript",
        Some("js" | "jsx" | "mjs") => "JavaScript",
        Some("go") => "Go",
        Some("php") => "PHP",
        Some("zig") => "Zig",
        Some("c") => "C",
        Some("cc" | "cpp" | "cxx" | "hpp") => "C++",
        _ => "Python",
    }
}

fn build_deadlock_coder_defects(
    session: &EpistemicSession,
    phase: &StrategyPhaseState,
    dpath: &str,
    lang_name: &str,
) -> Vec<String> {
    if phase.deadlock_coder_target.is_none() {
        return Vec::new();
    }
    let cln = strip_read_bodies_for_markers(&session.local_evidence);
    let fail: String = cln
        .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        .map(|i| cln[i..].chars().take(16_000).collect())
        .unwrap_or_default();
    let cur: String = std::fs::read_to_string(dpath)
        .map(|c| c.chars().take(40_000).collect())
        .unwrap_or_default();
    vec![format!(
        concat!(
            "Output ONLY valid {} source at line 1.\n",
            "Latest failure:\n{}\nCURRENT FILE:\n{}"
        ),
        lang_name, fail, cur
    )]
}

fn normalize_proposed_actions(actions: &mut [AgentAction]) {
    for action in actions {
        if let AgentAction::ExecuteCommand { command, .. } = action {
            if let Some(r) = command.trim_start().strip_prefix("execute_command:") {
                *command = r.trim_start().to_string();
            }
        }
        if let AgentAction::WriteFile { path, content, .. } = action {
            *content =
                crate::proposal_sanitize::expand_python_semicolons(content.as_str(), path.as_str());
        }
    }
}

fn can_inject_auto_halt(
    session: &EpistemicSession,
    status: &ContractStatus,
    phase: &StrategyPhaseState,
    raw_proposal: &str,
    actions: &[AgentAction],
    extract_failed: bool,
) -> bool {
    let all_actions_repeat = actions.iter().all(|a| {
        let key = crate::cortical::critic_filter::attempt_key(session, a);
        session.global_action_attempt_count(&key) >= 1
    });
    let still_needs_read = strategize_needs_read::still_needs_read(
        &session.contract.objective,
        &session.local_evidence,
    );
    let no_unread_coverage = session
        .coverage
        .largest_interior_gap()
        .or_else(|| session.coverage.largest_gap())
        .is_none();
    let cmd_advanced_past_rejection = match stripped_rfind_pair(
        &session.local_evidence,
        crate::evidence_markers::tag::HALT_REJECTED_PREFIX,
        crate::evidence_markers::tag::CMD_OK,
    ) {
        (Some(r), Some(o)) => o > r,
        (Some(_), None) => false,
        _ => true,
    };
    let semantic_required =
        crate::completion_engine::requires_semantic_verification(&session.contract.objective);
    let semantic_verify_blocked = semantic_required
        && !all_actions_repeat
        && crate::evidence_ledger::EvidenceLedger::from_evidence(&session.local_evidence)
            .facts(None)
            .last_mission_verify_reject
            .is_some();

    !extract_failed
        && !proposal_was_malformed(raw_proposal)
        && *status == ContractStatus::Satisfied
        && !session.compile_remediation.is_active()
        && phase.unwritten_targets.is_empty()
        && !actions.iter().any(|a| matches!(a, AgentAction::Halt { .. }))
        && !session.local_evidence.contains(crate::evidence_markers::tag::HALT_DETERMINISTIC_OK)
        && cmd_advanced_past_rejection
        && (session.contract.read_only || !semantic_required || all_actions_repeat)
        && !semantic_verify_blocked
        && no_unread_coverage
        && !still_needs_read
        && phase.auto_verify_path.is_none()
}
