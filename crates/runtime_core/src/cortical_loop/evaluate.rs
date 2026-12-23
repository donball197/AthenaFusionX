//! CorticalLoop::handle_evaluate (moved verbatim from cortical_loop.rs).

use super::*;
use uuid::Uuid;

fn evaluator_strategy_label(
    graph_h_content: &str,
    evidence: &str,
    is_halt_action: bool,
    read_only: bool,
    unresolved_pytest: bool,
    mutation_path: Option<&str>,
) -> String {
    let is_read = evidence.contains(crate::evidence_markers::tag::READ_CHUNK_OK) || evidence.contains(crate::evidence_markers::tag::READ_OK);
    let is_search = evidence.contains(crate::evidence_markers::tag::SEARCH_CODE_OK);
    let is_write = !is_read
        && [
            crate::evidence_markers::tag::WRITE_OK,
            crate::evidence_markers::tag::WRITE_NOOP,
            crate::evidence_markers::tag::PATCH_FUNCTION_OK,
            crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK,
            crate::evidence_markers::tag::DIFF_PATCH_OK,
            crate::evidence_markers::tag::REPLACE_LINES_OK,
        ]
        .iter()
        .any(|m| evidence.contains(m));
    let is_recon_hyp = graph_h_content.starts_with("read_file:")
        || graph_h_content.starts_with("search_code:")
        || unresolved_pytest;
    if is_halt_action && read_only {
        "halt: deliver the complete read-only audit findings in the halt reasoning".to_string()
    } else if !is_halt_action
        && is_read
        && (graph_h_content.starts_with("read_file:") || unresolved_pytest)
    {
        "read_file / read_file_chunk: acquire complete source evidence for the contract targets"
            .to_string()
    } else if !is_halt_action && is_search && is_recon_hyp {
        "search_code: verify contract or diagnostic source search targets".to_string()
    } else if !is_halt_action && is_write && is_recon_hyp {
        match mutation_path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => format!("write_file / patch deliverable: write or update {}", p),
            None => {
                "write_file / patch deliverable: write or update the target deliverable".to_string()
            }
        }
    } else {
        graph_h_content.to_string()
    }
}

fn truncate_action_for_evaluator(action: &str, max_chars: usize) -> String {
    let mut iter = action.char_indices();
    if let Some((byte_end, _)) = iter.nth(max_chars) {
        format!("{}\n[... ACTION PAYLOAD ELIDED FOR EVALUATOR ...]", &action[..byte_end])
    } else {
        action.to_string()
    }
}

fn apply_error_fallback(
    session: &mut crate::cognition::epistemic_session::EpistemicSession,
    evidence: &str,
    typed_max_rel: f32,
    h_id: uuid::Uuid,
) -> (&'static str, f32) {
    use crate::epistemic_engine::CriticResponse;
    let conformance_failed = current_evidence_has_conformance_failure(evidence);
    let has_compile = evidence.contains(crate::evidence_markers::tag::COMPILE_OK) && !conformance_failed;
    let has_patch = evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK) && !conformance_failed;
    let has_recon = [crate::evidence_markers::tag::READ_CHUNK_OK, crate::evidence_markers::tag::READ_OK, crate::evidence_markers::tag::READ_FUNCTION_OK, crate::evidence_markers::tag::SEARCH_CODE_OK]
        .iter()
        .any(|m| evidence.contains(m));

    let (tag, mod_val, maybe_eval) = if has_compile {
        (
            "eval_err_fallback:compile",
            0.35,
            Some(CriticResponse {
                critique:
                    "Deterministic physical compiler check passed; evaluator fallback applied."
                        .to_string(),
                confidence_modifier: 0.35,
                approved: true,
            }),
        )
    } else if has_patch {
        (
            "eval_err_fallback:patch_only",
            0.0,
            Some(CriticResponse {
                critique: "Deterministic AST patch applied without compiler verification; evaluator fallback applied."
                    .to_string(),
                confidence_modifier: 0.0,
                approved: true,
            }),
        )
    } else if has_recon {
        (
            "eval_err_fallback:recon",
            0.0,
            Some(CriticResponse {
                critique: "Evaluator unavailable; recon evidence recorded with neutral modifier."
                    .to_string(),
                confidence_modifier: 0.0,
                approved: true,
            }),
        )
    } else if typed_max_rel >= 0.85 && !conformance_failed {
        (
            "eval_err_fallback:typed_verified",
            0.20,
            Some(CriticResponse {
                critique: "Typed physical evidence verified; evaluator fallback applied."
                    .to_string(),
                confidence_modifier: 0.20,
                approved: true,
            }),
        )
    } else {
        ("eval_err_fallback:unrecorded", 0.0, None)
    };
    if let Some(fallback_eval) = maybe_eval {
        session.record_evidence(evidence, &fallback_eval, h_id);
    }
    (tag, mod_val)
}

pub(crate) fn deterministic_checks_pass(
    has_required_artifacts: bool,
    det_artifacts_verified: bool,
    contract_satisfied: bool,
    physical_ready: bool,
    compile_remediation_resolved: bool,
    has_unread_gap: bool,
) -> bool {
    let contract_ok = contract_satisfied || physical_ready;
    if has_required_artifacts {
        det_artifacts_verified && contract_ok
    } else {
        contract_ok && compile_remediation_resolved && !has_unread_gap
    }
}

impl CorticalLoop {
    pub(super) async fn handle_evaluate(
        &mut self,
        session: &mut EpistemicSession,
        _mission: &str,
        input: EvaluationInput,
    ) -> Result<CortexState> {
        let EvaluationInput {
            evidence,
            executed_action,
            belief,
            is_halt_action,
            mutation_path,
            typed_evidence,
        } = input;

        self.log(
            "\x1b[33m>> [CORTEX] Evaluating physical evidence against strategy...\x1b[0m"
                .to_string(),
        );
        session.budget.record_call();

        let h_id = session.best_hypothesis_id.unwrap_or_default();
        // The Cortex force-pins `halt` for read-only audits once coverage is complete,
        // but the graph hypothesis still reads `read_file:...`. Judge the halt against
        // what it was actually asked to do.
        let graph_h_content = session
            .active_strategy
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| session.graph.content_of(h_id));
        let unresolved_pytest =
            super::strategize::unresolved_pytest_conformance_failure(&session.local_evidence);
        let h_content = evaluator_strategy_label(
            &graph_h_content,
            &evidence,
            is_halt_action,
            session.contract.read_only,
            unresolved_pytest,
            mutation_path.as_deref(),
        );
        // HARD EPISTEMIC BOUNDARY:
        // The evaluator receives ONLY:
        //   - the exact action(s) that physically crossed the ActionGate
        //   - the physical evidence produced by those action(s)
        //
        // Historical evidence remains available to the Cortex/session, but
        // must NOT be mixed into the evaluator's current-turn evidence.
        // Keep the authoritative full action in the execution/audit record,
        // but bound the representation sent to the LLM evaluator. Large
        // write_file payloads must not consume the light-model context window.
        let evaluator_action = truncate_action_for_evaluator(&executed_action, 2000);

        // The action is supplied separately as ACTION TAKEN. Do not duplicate
        // it inside the physical-evidence context.
        let eval_evidence_context =
            format!("PHYSICAL EVIDENCE PRODUCED BY THOSE ACTION(S):\n{}", evidence);

        // HALT TURNS ONLY: a halt's own evidence is just the [HALT] line, so the
        // evaluator cannot see the success markers that justify it, and the HALT
        // RULE in its prompt ("this turn or earlier in context") never applies.
        // Append the recent success-marker lines from the session. Every other
        // turn keeps the strict current-turn-only boundary above.
        let eval_evidence_context = if is_halt_action {
            let n = session.contract.required_artifact_paths.len().saturating_mul(3).max(6);
            let support = crate::halt_support::success_marker_lines(&session.local_evidence, n);
            if support.is_empty() {
                eval_evidence_context
            } else {
                format!(
                    "{}\nSESSION SUCCESS MARKERS (earlier in this node):\n{}",
                    eval_evidence_context, support
                )
            }
        } else {
            eval_evidence_context
        };

        match EpistemicEngine::evaluate_evidence(
            &self.client,
            &self.api_key,
            &h_content,
            &evaluator_action,
            &eval_evidence_context,
        )
        .await
        {
            Err(e) => {
                self.log(format!("\x1b[31m>> [CORTEX FATAL] Evaluator panicked: {}\x1b[0m", e));

                let typed_max_rel =
                    typed_evidence.iter().map(|r| r.reliability).fold(0.0_f32, f32::max);
                let (tag, mod_val) = apply_error_fallback(session, &evidence, typed_max_rel, h_id);
                let after =
                    session.graph.nodes.get(&h_id).map(|n| n.belief_score).unwrap_or(belief);
                append_eval_journal(
                    session.best_hypothesis_id,
                    &h_content,
                    tag.into(),
                    &evidence,
                    belief,
                    after,
                    mod_val,
                );
                Ok(CortexState::Strategize)
            }
            Ok(eval) => {
                if is_halt_action
                    && crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                        .lines()
                        .any(|line| line.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED))
                {
                    self.log(
                        "\x1b[1;33m>> [CORTEX] HALT rejected: unresolved deliverable write-conformance failure.\x1b[0m"
                            .to_string(),
                    );
                    session.local_evidence.push_str(
                        "[HALT_REJECTED] A deliverable failed conformance. Correct the file and pass conformance verification before halting.\n",
                    );
                    append_eval_journal(
                        session.best_hypothesis_id,
                        &h_content,
                        "halt_rejected:write_conformance".into(),
                        &evidence,
                        belief,
                        belief,
                        eval.confidence_modifier,
                    );
                    return Ok(CortexState::Strategize);
                }

                // Search relevance must inspect the action that actually
                // executed, never the strategist's natural-language proposal.
                let executed_action_lower = executed_action.to_ascii_lowercase();
                let mut search_relevance_score: Option<f32> = None;
                let is_search_like = !executed_action_lower.contains("halt")
                    && (executed_action_lower.contains("search_code")
                        || executed_action_lower.contains("search_memory"));
                if is_search_like {
                    let query_hint = executed_action
                        .lines()
                        .filter_map(|line| serde_json::from_str::<AgentAction>(line).ok())
                        .filter_map(|action| match action {
                            AgentAction::SearchCode { query, .. }
                            | AgentAction::SearchMemory { query, .. } => Some(query),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");

                    if query_hint.trim().is_empty() {
                        self.log(
                            "[SEARCH RELEVANCE] No query could be extracted from executed action JSON."
                                .to_string(),
                        );
                        session.record_evidence(&evidence, &eval, h_id);
                        let after = session
                            .graph
                            .nodes
                            .get(&h_id)
                            .map(|n| n.belief_score)
                            .unwrap_or(belief);
                        append_eval_journal(
                            session.best_hypothesis_id,
                            &h_content,
                            "search_empty_query".into(),
                            &evidence,
                            belief,
                            after,
                            eval.confidence_modifier,
                        );
                        return Ok(CortexState::Strategize);
                    }

                    let rel = score_search_relevance(&query_hint, &evidence);
                    search_relevance_score = Some(rel);
                    if !should_raise_belief(rel, 0.45) {
                        let mut eval = eval;
                        if eval.confidence_modifier > 0.0 {
                            eval.confidence_modifier = 0.0;
                        }
                        session.record_evidence(&evidence, &eval, h_id);
                        Self::floor_hypothesis_belief_after_failure(session, h_id, belief, 0.15);
                        let after = session
                            .graph
                            .nodes
                            .get(&h_id)
                            .map(|n| n.belief_score)
                            .unwrap_or(belief);
                        append_eval_journal(
                            session.best_hypothesis_id,
                            &h_content,
                            format!("low_relevance:{:.2}", rel),
                            &evidence,
                            belief,
                            after,
                            eval.confidence_modifier,
                        );
                        return Ok(CortexState::Strategize);
                    }
                }
                // PROGRESS FLOOR & SEARCH RELEVANCE BOOST:
                // 1) High-relevance search hits raise belief rather than only clamping down.
                // 2) If this action's evidence reduced unmet non-belief conditions, it is
                //    progress and may not be penalized.
                let mut eval = eval;
                let ev_trim = evidence.trim_start();
                if (ev_trim.starts_with("[ACTION FAILED]")
                    || ev_trim.starts_with("[REPLACE_LINES_REJECTED]")
                    || ev_trim.starts_with("[DIFF_PATCH_REJECTED]")
                    || ev_trim.starts_with(crate::evidence_markers::tag::WRITE_NOOP))
                    && !evidence.contains("_OK]")
                    && eval.confidence_modifier > 0.0
                {
                    eval.confidence_modifier = 0.0;
                }
                let is_read_or_search_only = is_read_or_search_only_evidence(&evidence);
                if is_read_or_search_only
                    && session.contract.is_mutation_task
                    && eval.confidence_modifier > 0.15
                {
                    self.log(format!(
                        "\x1b[1;33m>> [EVAL CALIBRATION]\x1b[0m Clamped read/search modifier on mutation task: {:.2} -> 0.15",
                        eval.confidence_modifier
                    ));
                    eval.confidence_modifier = 0.15;
                }
                if current_evidence_has_conformance_failure(&evidence)
                    && eval.confidence_modifier > 0.0
                {
                    self.log(format!(
                        "\x1b[1;33m>> [EVAL CALIBRATION]\x1b[0m Clamped modifier after conformance failure: {:.2} -> 0.00",
                        eval.confidence_modifier
                    ));
                    eval.confidence_modifier = 0.0;
                }
                if let Some(rel) = search_relevance_score {
                    if rel >= 0.70 {
                        let boosted = ((rel - 0.50) * 0.50).clamp(0.10, 0.25);
                        if boosted > eval.confidence_modifier {
                            self.log(format!(
                                "\x1b[1;36m>> [SEARCH RELEVANCE] High relevance ({:.2}); raising modifier {:.2} -> {:.2}\x1b[0m",
                                rel, eval.confidence_modifier, boosted
                            ));
                            eval.confidence_modifier = boosted;
                            eval.approved = true;
                        }
                    }
                }
                {
                    use crate::completion_engine::CompletionCondition as CC;
                    let conds: Vec<CC> = session
                        .contract
                        .conditions
                        .iter()
                        .filter(|c| !matches!(c, CC::MinBeliefScore(_)))
                        .cloned()
                        .collect();
                    // Evidence may already have been appended by execute.rs.
                    // Recover a pre-action view by stripping one trailing copy of
                    // `evidence` when present; otherwise use local_evidence as-is
                    // and synthesize the after view.
                    let pre_view = {
                        let ev = evidence.as_str();
                        if let Some(pos) = session.local_evidence.rfind(ev) {
                            let mut s = session.local_evidence.clone();
                            s.replace_range(pos..pos + ev.len(), "");
                            s
                        } else {
                            session.local_evidence.clone()
                        }
                    };
                    let before = crate::outcome_verifier::OutcomeVerifier::unmet_conditions(
                        &pre_view, 1.0, &conds,
                    )
                    .len();
                    let after_current = crate::outcome_verifier::OutcomeVerifier::unmet_conditions(
                        &session.local_evidence,
                        1.0,
                        &conds,
                    )
                    .len();
                    let after_synth = if session.local_evidence.contains(evidence.as_str()) {
                        after_current
                    } else {
                        let after_ev = format!("{}\n{}", session.local_evidence, evidence);
                        crate::outcome_verifier::OutcomeVerifier::unmet_conditions(
                            &after_ev, 1.0, &conds,
                        )
                        .len()
                    };
                    let after = after_current.min(after_synth);
                    let is_no_match_search =
                        evidence.contains("No code matches found in specified path.");
                    // A halt that admits an unmet criterion / gate refusal reaches
                    // `after < before` only because HaltDelivered itself became satisfied.
                    // That is not progress; do not floor its (negative) modifier.
                    let halt_admits_failure = ev_trim.starts_with(crate::evidence_markers::tag::HALT) && {
                        let l = ev_trim.to_ascii_lowercase();
                        [
                            "not met",
                            "unmet",
                            "not satisfied",
                            "refused",
                            "refusal",
                            "could not",
                            "unable to",
                            "cannot ",
                            "incomplete",
                            "no command output",
                        ]
                        .iter()
                        .any(|m| l.contains(m))
                    };
                    if after < before
                        && eval.confidence_modifier < 0.10
                        && !is_no_match_search
                        && !halt_admits_failure
                    {
                        self.log(format!(
                            "\x1b[1;36m>> [PROGRESS FLOOR] unmet {} -> {}; modifier {:.2} -> 0.10\x1b[0m",
                            before, after, eval.confidence_modifier
                        ));
                        eval.confidence_modifier = 0.10;
                    }
                }
                self.log(format!(
                    "\x1b[33m>> [EVALUATION]\x1b[0m {} (Modifier: {:.2})",
                    eval.critique, eval.confidence_modifier
                ));
                session.record_evidence(&evidence, &eval, h_id);
                let eval_after = session
                    .graph
                    .nodes
                    .get(&h_id)
                    .map(|n| n.belief_score)
                    .unwrap_or((belief + eval.confidence_modifier).clamp(0.0, 1.0));

                // Do NOT floor on the success path. restore_floor is reserved for
                // genuine failures (low-relevance branch above, parse faults, etc.).
                // Unconditional flooring here kept belief pinned near 0.15 despite
                // positive confidence modifiers in live runs.

                let has_unwritten_artifacts = !session.contract.read_only
                    && session.contract.required_artifact_paths.iter().any(|a| {
                        let marker_ok = format!("[WRITE_OK] {}", a.path);
                        let accepted_ok = format!("[WRITE_ACCEPTED] {}", a.path);
                        !crate::evidence_markers::has_artifact_write(
                            &session.local_evidence,
                            &a.path,
                        ) && !session.local_evidence.contains(&marker_ok)
                            && !session.local_evidence.contains(&accepted_ok)
                    });

                if is_halt_action && has_unwritten_artifacts {
                    self.log(format!("\x1b[1;33m>> [CORTEX] Terminal HALT rejected: Required deliverable(s) {:?} not yet written.\x1b[0m",
                        session.contract.required_artifact_paths.iter().map(|a| &a.path).collect::<Vec<_>>()));
                    if let Some(pos) = session.local_evidence.rfind(evidence.as_str()) {
                        session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                    }
                    session.local_evidence.push_str("\n[HALT_REJECTED] You cannot halt. The required output deliverable has not been written yet. You MUST write the final file now.\n");
                    append_eval_journal(
                        session.best_hypothesis_id,
                        &h_content,
                        "halt_rejected:unwritten_artifacts".into(),
                        &evidence,
                        belief,
                        eval_after,
                        eval.confidence_modifier,
                    );
                    return Ok(CortexState::Strategize);
                }

                // DETERMINISTIC HALT-CLAIM GATE (read-only audits): every backticked
                // symbol in the report must exist in evidence actually read.
                if is_halt_action && session.contract.read_only {
                    let corpus = crate::cortical::halt_claims::verification_corpus(
                        &session.local_evidence,
                        &evidence,
                    );
                    let bad = crate::cortical::halt_claims::unverified_symbols_in_halt(
                        &executed_action,
                        &corpus,
                    );
                    if !bad.is_empty() {
                        self.log(format!(
                            "\x1b[1;31m>> [HALT CLAIM GATE] Unverified symbols in report: {:?}. Rejecting halt.\x1b[0m",
                            bad
                        ));
                        if let Some(pos) = session.local_evidence.rfind(evidence.as_str()) {
                            session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                        }
                        session.local_evidence.push_str(&format!(
                            "\n[HALT_REJECTED_SYMBOLS] Report named symbols not found in any file content read: {}. Re-read the relevant ranges and cite only functions that appear in the evidence.\n",
                            bad.join(", ")
                        ));
                        append_eval_journal(
                            session.best_hypothesis_id,
                            &h_content,
                            "halt_rejected:unverified_symbols".into(),
                            &evidence,
                            belief,
                            eval_after,
                            eval.confidence_modifier,
                        );
                        return Ok(CortexState::Strategize);
                    }
                }

                // HALT REPORT GATE: the report must be findings, not process or intent.
                if is_halt_action
                    && session.contract.read_only
                    && session.contract.required_artifact_paths.is_empty()
                {
                    let corpus = crate::cortical::halt_claims::verification_corpus(
                        &session.local_evidence,
                        &evidence,
                    );
                    let report = crate::cortical::halt_claims::report_text(&executed_action);
                    let defects = crate::cortical::halt_claims::report_defects(&report, &corpus);
                    if !defects.is_empty() {
                        self.log(format!(
                            "\x1b[1;31m>> [HALT REPORT GATE] Rejecting halt: {:?}\x1b[0m",
                            defects
                        ));
                        if let Some(pos) = session.local_evidence.rfind(evidence.as_str()) {
                            session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                        }
                        session.local_evidence.push_str(&format!(
                            "\n[HALT_REJECTED_REPORT] The halt `reasoning` field is this node's report. Do NOT call write_file unless this node's objective names a file to write; a later node writes the final file. Put the audit in the halt, citing only symbols present in THIS node's own evidence: each large function by name with its line range, plus concrete findings. Defects: {}\n",
                            defects.join("; ")
                        ));
                        append_eval_journal(
                            session.best_hypothesis_id,
                            &h_content,
                            "halt_rejected:report_defects".into(),
                            &evidence,
                            belief,
                            eval_after,
                            eval.confidence_modifier,
                        );
                        return Ok(CortexState::Strategize);
                    }
                }

                let current_belief = session
                    .graph
                    .nodes
                    .get(&h_id)
                    .map(|n| n.belief_score)
                    .unwrap_or(belief)
                    .max(belief + eval.confidence_modifier);

                let deterministic_contract_satisfied =
                    crate::completion_engine::SubgoalCompletionEngine::evaluate(
                        &session.contract,
                        &session.local_evidence,
                        if is_halt_action && session.contract.read_only {
                            1.0
                        } else {
                            current_belief
                        },
                    );

                // Physical-only completion: allow halt when all non-belief conditions
                // are met even if MinBeliefScore is unmet.
                let physical_completion_ready = is_halt_action
                    && !deterministic_contract_satisfied
                    && crate::outcome_verifier::OutcomeVerifier::physical_contract_satisfied(
                        &session.local_evidence,
                        current_belief,
                        &session.contract.conditions,
                    );

                // VERIFY-READ GATE: a written artifact must be read back (READ_OK after
                // VERIFY_READ_PENDING) before a halt can complete the mission. Bounded:
                // after 3 rejections the halt is allowed so the run cannot livelock.
                if is_halt_action && (deterministic_contract_satisfied || physical_completion_ready)
                {
                    let mut pending: Vec<String> = Vec::new();
                    for line in session.local_evidence.lines() {
                        let t = line.trim();
                        if let Some(p) = t.strip_prefix("[VERIFY_READ_PENDING]") {
                            let p = p.trim().to_string();
                            if !p.is_empty() && !pending.contains(&p) {
                                pending.push(p);
                            }
                        } else if let Some(p) = t.strip_prefix(crate::evidence_markers::tag::READ_OK) {
                            let p = p.trim();
                            pending.retain(|q| q.as_str() != p);
                        }
                    }
                    let prior_rejects =
                        session.local_evidence.matches("[HALT_REJECTED_VERIFY_READ]").count();
                    if !pending.is_empty() && prior_rejects < 3 {
                        self.log(format!(
                            "\x1b[1;33m>> [CORTEX] HALT rejected: artifact(s) {:?} written but never read back.\x1b[0m",
                            pending
                        ));
                        if let Some(pos) = session.local_evidence.rfind(evidence.as_str()) {
                            session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                        }
                        session.local_evidence.push_str(&format!(
                            "\n[HALT_REJECTED_VERIFY_READ] Cannot halt: {} was written but not read back. read_file it now, check every file:line citation against the READ_OK body, then halt.\n",
                            pending.join(", ")
                        ));
                        append_eval_journal(
                            session.best_hypothesis_id,
                            &h_content,
                            "halt_rejected:verify_read_pending".into(),
                            &evidence,
                            belief,
                            eval_after,
                            eval.confidence_modifier,
                        );
                        return Ok(CortexState::Strategize);
                    }
                }

                let term_gate =
                    crate::cortical::terminal_gate::TerminalGate::evaluate(session, current_belief);

                if is_halt_action
                    && deterministic_contract_satisfied
                    && term_gate.is_command_halt_satisfied()
                {
                    self.log(
                        "\x1b[1;36m>> [CORTEX TERMINAL] Deterministic command contract satisfied by physical CMD_OK evidence. No additional model verification required. Node complete.\x1b[0m"
                            .to_string(),
                    );
                    append_eval_journal(
                        session.best_hypothesis_id,
                        &h_content,
                        executed_action.chars().take(80).collect(),
                        &evidence,
                        belief,
                        current_belief.max(0.95),
                        eval.confidence_modifier,
                    );

                    {
                        let conds: Vec<String> = session
                            .contract
                            .conditions
                            .iter()
                            .map(|c| format!("{:?}", c))
                            .collect();
                        let label = crate::episodic::canonical_strategy_label(
                            &h_content,
                            &session.local_evidence,
                        );
                        if !label.is_empty() {
                            crate::episodic::record_outcome_with_signature(
                                &self.client,
                                "http://127.0.0.1:9380/v1/embeddings",
                                &session.contract.objective,
                                &conds,
                                &label,
                                crate::episodic::EpisodeOutcome::Completed,
                                &format!("{:?}", h_id),
                            )
                            .await;
                        }
                    }
                    return Ok(CortexState::Complete {
                        belief: current_belief.max(0.95),
                        evidence: session.collect_evidence(h_id),
                    });
                }

                let eval_unresolved = [
                    "must verify",
                    "not verified",
                    "unverified",
                    "cannot confirm",
                    "unable to verify",
                ]
                .iter()
                .any(|p| eval.critique.to_ascii_lowercase().contains(p));

                if is_halt_action
                    && !eval_unresolved
                    && (deterministic_contract_satisfied || physical_completion_ready)
                    && (eval.confidence_modifier >= 0.0
                        || session.contract.read_only
                        || (deterministic_contract_satisfied
                            && crate::outcome_verifier::conformance_passed_and_current(
                                &session.local_evidence,
                            )))
                {
                    let strategy_for_verification = format!(
                        "MISSION OBJECTIVE:\n{}\n\nCURRENT STRATEGY:\n{}",
                        session.contract.objective, h_content
                    );

                    self.log(
                        "\x1b[1;35m>> [CORTEX] HALT proposed. Running node-level epistemic verification...\x1b[0m"
                            .to_string(),
                    );

                    let sanitized_history = {
                        let mut kept = Vec::new();
                        let mut in_halt = false;
                        for line in session.local_evidence.lines() {
                            let t = line.trim_start();
                            if t.starts_with(crate::evidence_markers::tag::HALT) {
                                in_halt = true;
                                continue;
                            }
                            if in_halt {
                                if t.starts_with('[')
                                    && t.find(']').is_some_and(|i| {
                                        i >= 3
                                            && t[1..i].chars().all(|c| {
                                                c.is_ascii_uppercase()
                                                    || c.is_ascii_digit()
                                                    || matches!(c, '_' | ' ' | '-' | ':')
                                            })
                                    })
                                {
                                    in_halt = false;
                                } else {
                                    continue;
                                }
                            }
                            if !line.contains("[HALT_REJECTED")
                                && !line.contains("[LOOP_VETO]")
                                && !line.contains("[CRITIC_REPEAT_VETO]")
                            {
                                kept.push(line);
                            }
                        }
                        kept.join("\n")
                    };

                    let verification_evidence = format!(
                        "CURRENT-TURN PHYSICAL EVIDENCE:\n{}\n\n                         HISTORICAL TASK EVIDENCE (CONTEXT ONLY):\n{}",
                        evidence, sanitized_history
                    );
                    for p in &session.contract.required_artifact_paths {
                        let is_doc = p.path.ends_with(".md") || p.path.ends_with(".txt");
                        if !is_doc {
                            continue;
                        }
                        let Ok(raw_body) = std::fs::read_to_string(&p.path) else {
                            continue;
                        };
                        let mut defs = super::write_gate::deliverable_contract_defects(
                            &session.contract.objective,
                            &raw_body,
                        );
                        let (fence, ending, tiny) =
                            super::write_gate::deliverable_truncation_flags(&raw_body, true);
                        if fence {
                            defs.push("unclosed ``` fence".into());
                        }
                        if ending {
                            defs.push("truncated ending".into());
                        }
                        if tiny {
                            defs.push("too short".into());
                        }
                        if !defs.is_empty() {
                            let msg = defs.join("; ");
                            self.log(format!(
                                "\x1b[1;33m>> [CORTEX] Terminal HALT rejected: \
`{}` invalid: {}\x1b[0m",
                                p.path, msg
                            ));
                            if let Some(pos) = session.local_evidence.rfind(evidence.as_str()) {
                                session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                            }
                            session.local_evidence.push_str(&format!(
                                "\n[HALT_REJECTED] Deliverable `{}` fails \
verification: {}. Rewrite the complete artifact before halting.\n",
                                p.path, msg
                            ));
                            append_eval_journal(
                                session.best_hypothesis_id,
                                &h_content,
                                "halt_rejected:artifact_contract".into(),
                                &evidence,
                                belief,
                                eval_after,
                                eval.confidence_modifier,
                            );
                            return Ok(CortexState::Strategize);
                        }
                    }

                    // A write-artifact mission is judged on the artifact itself: the evidence
                    // otherwise holds only `[WRITE_OK] <path>`, never the content.
                    let mut halt_summary_mismatch: Option<(String, String)> = None;
                    let verification_evidence = {
                        let mut v = verification_evidence;
                        for p in &session.contract.required_artifact_paths {
                            if let Ok(body) = std::fs::read_to_string(&p.path) {
                                if halt_summary_mismatch.is_none()
                                    && crate::cortical::halt_claims::is_report_artifact(&p.path)
                                {
                                    if let Some(reason) = crate::cortical::halt_claims::halt_root_cause_conflicts_with_artifact(
                                        &executed_action,
                                        &body,
                                    ) {
                                        halt_summary_mismatch = Some((p.path.clone(), reason));
                                    }
                                }
                                let body: String = body.chars().take(12_000).collect();
                                v.push_str(&format!(
                                    "\n\nARTIFACT CONTENT ({}):\n{}",
                                    p.path, body
                                ));
                            }
                        }
                        v
                    };

                    let _ = halt_summary_mismatch;
                    // G-14: strict Rust deterministic artifact verifier.
                    // Runs with no retry bypass; non-artifact contracts remain false.
                    let (det_artifacts_verified, det_defects): (bool, Vec<String>) = if session
                        .contract
                        .required_artifact_paths
                        .is_empty()
                    {
                        (false, Vec::new())
                    } else {
                        let mut errs = Vec::new();
                        for p in &session.contract.required_artifact_paths {
                            let meta = match std::fs::symlink_metadata(&p.path) {
                                Ok(m) => m,
                                Err(e) => {
                                    errs.push(format!("`{}` missing or unreadable: {e}", p.path));
                                    continue;
                                }
                            };
                            if meta.file_type().is_symlink() {
                                errs.push(format!(
                                    "`{}` is a symlink (regular file required)",
                                    p.path
                                ));
                                continue;
                            }
                            if !meta.is_file() {
                                errs.push(format!("`{}` is not a regular file", p.path));
                                continue;
                            }
                            if meta.len() == 0 {
                                errs.push(format!("`{}` is empty", p.path));
                                continue;
                            }
                            let is_doc = p.path.ends_with(".md") || p.path.ends_with(".txt");
                            if is_doc {
                                let raw_body = match std::fs::read_to_string(&p.path) {
                                    Ok(b) => b,
                                    Err(e) => {
                                        errs.push(format!("`{}` UTF-8 read failed: {e}", p.path));
                                        continue;
                                    }
                                };
                                let mut defs = super::write_gate::deliverable_contract_defects(
                                    &session.contract.objective,
                                    &raw_body,
                                );
                                let (fence, ending, tiny) =
                                    super::write_gate::deliverable_truncation_flags(
                                        &raw_body, true,
                                    );
                                if fence {
                                    defs.push("unclosed ``` fence".into());
                                }
                                if ending {
                                    defs.push("truncated ending".into());
                                }
                                if tiny {
                                    defs.push("too short".into());
                                }
                                if crate::cortical::halt_claims::is_report_artifact(&p.path) {
                                    if let Some(reason) =
                                        crate::cortical::halt_claims::halt_root_cause_conflicts_with_artifact(
                                            &executed_action,
                                            &raw_body,
                                        )
                                    {
                                        defs.push(format!(
                                            "halt summary contradicts artifact: {reason}"
                                        ));
                                    }
                                }
                                if !defs.is_empty() {
                                    errs.push(format!(
                                        "`{}` failed verification: {}",
                                        p.path,
                                        defs.join("; ")
                                    ));
                                }
                            }
                        }
                        (errs.is_empty(), errs)
                    };
                    let det_checks_passed = deterministic_checks_pass(
                        !session.contract.required_artifact_paths.is_empty(),
                        det_artifacts_verified,
                        deterministic_contract_satisfied,
                        physical_completion_ready,
                        term_gate.compile_remediation_resolved,
                        term_gate.has_unread_gap,
                    );

                    if !det_defects.is_empty() {
                        let msg = det_defects.join(" | ");
                        self.log(format!(
                            "\x1b[1;33m>> [CORTEX] Deterministic artifact verifier rejected HALT: {}\x1b[0m",
                            msg
                        ));
                        session.local_evidence.push_str(&format!(
                            "\n[HALT_REJECTED_SUMMARY_MISMATCH] Deterministic artifact verifier failed: {}. Fix the artifact(s) and retry.\n",
                            msg
                        ));
                        session.forget_last_halt();
                        append_eval_journal(
                            session.best_hypothesis_id,
                            &h_content,
                            "halt_rejected:deterministic_artifact_verifier".into(),
                            &evidence,
                            belief,
                            eval_after,
                            eval.confidence_modifier,
                        );
                        return Ok(CortexState::Strategize);
                    }

                    match EpistemicEngine::verify_outcome(
                        &self.client,
                        &self.api_key,
                        &strategy_for_verification,
                        &executed_action,
                        &verification_evidence,
                    )
                    .await
                    .map(|mut r| {
                        // Artifact contracts require all deliverables verified on disk;
                        // non-artifact contracts require contract + clean gates.
                        r.deterministic_checks_passed = det_checks_passed;
                        r
                    }) {
                        Ok(report)
                            if report.goal_satisfied
                                && report.model_review_passed
                                && report.deterministic_checks_passed
                                && report.evidence_confidence >= 0.75 =>
                        {
                            self.log(format!(
                                "\x1b[1;36m>> [CORTEX TERMINAL] DAG node passed deterministic gates and model review. Confidence: {:.2}. Node complete.\x1b[0m",
                                report.evidence_confidence
                            ));
                            let final_belief = belief.max(report.evidence_confidence).max(0.95);
                            append_eval_journal(
                                session.best_hypothesis_id,
                                &h_content,
                                executed_action.chars().take(80).collect(),
                                &evidence,
                                belief,
                                final_belief,
                                eval.confidence_modifier,
                            );

                            {
                                let conds: Vec<String> = session
                                    .contract
                                    .conditions
                                    .iter()
                                    .map(|c| format!("{:?}", c))
                                    .collect();
                                let label = crate::episodic::canonical_strategy_label(
                                    &h_content,
                                    &session.local_evidence,
                                );
                                if !label.is_empty() {
                                    crate::episodic::record_outcome_with_signature(
                                        &self.client,
                                        "http://127.0.0.1:9380/v1/embeddings",
                                        &session.contract.objective,
                                        &conds,
                                        &label,
                                        crate::episodic::EpisodeOutcome::Completed,
                                        &format!("{:?}", h_id),
                                    )
                                    .await;
                                }
                            }
                            return Ok(CortexState::Complete {
                                belief: final_belief,
                                evidence: session.collect_evidence(h_id),
                            });
                        }

                        Ok(report) => {
                            {
                                let conds: Vec<String> = session
                                    .contract
                                    .conditions
                                    .iter()
                                    .map(|c| format!("{:?}", c))
                                    .collect();
                                let label = crate::episodic::canonical_strategy_label(
                                    &h_content,
                                    &session.local_evidence,
                                );
                                if !label.is_empty() {
                                    crate::episodic::record_outcome_with_signature(
                                        &self.client,
                                        "http://127.0.0.1:9380/v1/embeddings",
                                        &session.contract.objective,
                                        &conds,
                                        &label,
                                        crate::episodic::EpisodeOutcome::HaltRejected,
                                        &format!("{:?}", h_id),
                                    )
                                    .await;
                                }
                            }
                            self.log(format!(
                                "\x1b[1;33m>> [CORTEX] HALT rejected at mission level. goal_satisfied={} model_review_passed={} deterministic_checks_passed={} confidence={:.2}. Continuing.\x1b[0m",
                                report.goal_satisfied,
                                report.model_review_passed,
                                report.deterministic_checks_passed,
                                report.evidence_confidence
                            ));
                            if let Some(pos) = session.local_evidence.rfind(evidence.as_str()) {
                                session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                            }

                            let conf_note = if report.evidence_confidence < 0.75 {
                                format!(
                                    "confidence={:.2} < 0.75 required",
                                    report.evidence_confidence
                                )
                            } else {
                                format!("confidence={:.2}", report.evidence_confidence)
                            };
                            session.local_evidence.push_str(&format!(
                                "\n[HALT_REJECTED] Mission verification failed (goal_satisfied={} model_review_passed={} deterministic_checks_passed={} {}): {}\n",
                                report.goal_satisfied,
                                report.model_review_passed,
                                report.deterministic_checks_passed,
                                conf_note,
                                report.rationale
                            ));
                            session.forget_last_halt();
                            append_eval_journal(
                                session.best_hypothesis_id,
                                &h_content,
                                "halt_rejected:verify_outcome".into(),
                                &evidence,
                                belief,
                                eval_after,
                                eval.confidence_modifier,
                            );

                            return Ok(CortexState::Strategize);
                        }

                        Err(e) => {
                            self.log(format!(
                                "\x1b[1;33m>> [CORTEX] HALT verification unavailable: {}. Continuing mission instead of terminating.\x1b[0m",
                                e
                            ));
                            if let Some(pos) = session.local_evidence.rfind(evidence.as_str()) {
                                session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                            }
                            session.forget_last_halt();
                            append_eval_journal(
                                session.best_hypothesis_id,
                                &h_content,
                                "halt_rejected:verify_err".into(),
                                &evidence,
                                belief,
                                eval_after,
                                eval.confidence_modifier,
                            );

                            return Ok(CortexState::Strategize);
                        }
                    }
                }

                if is_halt_action && !deterministic_contract_satisfied && !physical_completion_ready
                {
                    let unmet = crate::outcome_verifier::OutcomeVerifier::unmet_conditions(
                        &session.local_evidence,
                        current_belief,
                        &session.contract.conditions,
                    );
                    let halt_diag = {
                        let has_halt = session
                            .local_evidence
                            .lines()
                            .any(|l| l.trim_start().starts_with(crate::evidence_markers::tag::HALT));
                        let cited = crate::halt_gate::cited_ranges(&session.local_evidence);
                        let gate = crate::halt_gate::halt_range_gate(&session.local_evidence);
                        let ledgers: Vec<String> =
                            crate::coverage::CoverageLedger::ingest_all_files(
                                &session.local_evidence,
                            )
                            .iter()
                            .map(|l| format!("{:?}/{:.0}%", l.total_lines(), l.coverage_pct()))
                            .collect();
                        format!(
                            " [diag has_halt={} cited={:?} gate={:?} ledgers={:?}]",
                            has_halt, cited, gate, ledgers
                        )
                    };
                    eprintln!("[HALT UNMET] {:?}{}", unmet, halt_diag);
                    eprintln!("[HALT UNMET] {:?}{}", unmet, halt_diag);
                    self.log(format!(
                        "\x1b[1;33m>> [CORTEX] HALT rejected: deterministic completion contract is not satisfied. Unmet: {:?}\x1b[0m",
                        unmet
                    ));
                    if let Some(pos) = session.local_evidence.rfind(evidence.as_str()) {
                        session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                    }
                    session.local_evidence.push_str(&format!(
                        "\n[HALT_REJECTED] Deterministic completion contract not satisfied. Unmet: {:?}{}\n",
                        unmet, halt_diag
                    ));
                    append_eval_journal(
                        session.best_hypothesis_id,
                        &h_content,
                        "halt_rejected:contract_unmet".into(),
                        &evidence,
                        belief,
                        eval_after,
                        eval.confidence_modifier,
                    );
                    return Ok(CortexState::Strategize);
                }

                if eval.confidence_modifier < 0.0 {
                    if let Some(path) = mutation_path.as_ref().filter(|path| {
                        evidence.lines().any(|l| {
                            let t = l.trim_start();
                            (t.starts_with(crate::evidence_markers::tag::WRITE_OK)
                                || t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK)
                                || t.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                                || t.starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK)
                                || t.starts_with(crate::evidence_markers::tag::ATOMIC_PATCH_OK))
                                && t.contains(path.as_str())
                        })
                    }) {
                        // argv form: a path containing shell metacharacters
                        // cannot be interpreted as a second command.
                        let revert_res = crate::revert::revert_mutation_path(path);
                        let revert_ok = revert_res.is_ok();
                        let rev_label =
                            if revert_ok { "revert:eval_ok" } else { "revert:eval_failed" };
                        let rev_detail = match &revert_res {
                            Ok(()) => format!("reverted {path}"),
                            Err(e) => format!("revert failed for {path}: {e}"),
                        };
                        if let crate::journal::PersistState::Failed(err) =
                            crate::journal::try_append_global_state(
                                crate::journal::audit_event_record(
                                    "evaluate",
                                    rev_label,
                                    "negative_confidence",
                                    path,
                                    eval.confidence_modifier,
                                    &rev_detail,
                                ),
                            )
                        {
                            self.log(format!(
                                "\x1b[1;31m>> [JOURNAL_PERSIST_FAILED] {}: {}\x1b[0m",
                                rev_label, err
                            ));
                            session.local_evidence.push_str(&format!(
                                "[JOURNAL_PERSIST_FAILED] {}: {}\n",
                                rev_label, err
                            ));
                        }

                        if revert_ok {
                            // Only on a confirmed successful revert may the
                            // evidence and the active mutation-path entry be
                            // discarded. A failed revert leaves the source
                            // mutated on disk; removing the evidence would
                            // erase the only record that a mutation occurred.
                            session.active_mutation_paths.retain(|p| p != path);
                            if let Some(pos) = session.local_evidence.rfind(evidence.as_str()) {
                                session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                            }
                        } else {
                            session.local_evidence.push_str(
                                "[NEGATIVE_CONFIDENCE_REVERT_FAILED] Mutation revert did not succeed. Evidence preserved and active mutation path retained.\n",
                            );
                        }
                    }
                }

                // Generic harness: unresolved conformance must not leave high belief.
                if has_unresolved_conformance_failure(&session.local_evidence) {
                    if let Some(n) = session.graph.nodes.get_mut(&h_id) {
                        if n.belief_score > 0.45 {
                            n.belief_score = 0.45;
                        }
                    }
                }

                let final_after =
                    session.graph.nodes.get(&h_id).map(|n| n.belief_score).unwrap_or(eval_after);
                append_eval_journal(
                    session.best_hypothesis_id,
                    &h_content,
                    executed_action.chars().take(80).collect(),
                    &evidence,
                    belief,
                    final_after,
                    eval.confidence_modifier,
                );

                if let Some(updated_node) = session.graph.nodes.get(&h_id) {
                    self.log(format!(
                        "\x1b[1;32m>> [CORTEX] Strategy Belief updated to {:.2}\x1b[0m",
                        updated_node.belief_score
                    ));
                }
                Ok(CortexState::Strategize)
            }
        }
    }
}

fn append_eval_journal(
    h_id: Option<Uuid>,
    strategy: &str,
    action_type: String,
    evidence: &str,
    belief_before: f32,
    belief_after: f32,
    eval_modifier: f32,
) {
    crate::journal::append_global(crate::journal::TurnRecord {
        node_id: journal_node_id(h_id),
        turn: 0,
        strategy: strategy.to_string(),
        action_type,
        evidence_hash: crate::journal::hash_bytes(evidence.as_bytes()),
        evidence_len: evidence.len(),
        belief_before,
        belief_after,
        eval_modifier,
        unmet_before: Vec::new(),
        unmet_after: Vec::new(),
        provider: None,
        latency_ms: None,
        prev_hash: String::new(),
        record_hash: String::new(),
    });
}

fn journal_node_id(h_id: Option<Uuid>) -> String {
    h_id.map(|id| format!("{:?}", id)).unwrap_or_else(|| "none".to_string())
}

fn evidence_has_line_marker(clean: &str, marker: &str) -> bool {
    clean.lines().any(|l| l.trim_start().starts_with(marker))
}

fn is_read_or_search_only_evidence(evidence: &str) -> bool {
    let t = evidence.trim_start();
    let is_ro = t.starts_with(crate::evidence_markers::tag::READ_OK)
        || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
        || t.starts_with(crate::evidence_markers::tag::READ_FUNCTION_OK)
        || t.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK);
    if !is_ro {
        return false;
    }
    let clean = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    !evidence_has_line_marker(&clean, crate::evidence_markers::tag::CMD_OK)
        && !evidence_has_line_marker(&clean, crate::evidence_markers::tag::WRITE_OK)
        && !evidence_has_line_marker(&clean, "[WRITE_ACCEPTED]")
}

fn current_evidence_has_conformance_failure(evidence: &str) -> bool {
    if is_read_or_search_only_evidence(evidence) {
        return false;
    }
    let clean = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    evidence_has_line_marker(&clean, crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        || evidence_has_line_marker(&clean, ">> [WRITE CONFORMANCE] [WRITE_CONFORMANCE_FAILED]")
}

fn has_unresolved_conformance_failure(local_evidence: &str) -> bool {
    crate::evidence_ledger::EvidenceLedger::from_evidence(local_evidence)
        .facts(None)
        .conformance_currently_failed
}

#[cfg(test)]
mod eval_calibration_tests {
    use super::*;

    #[test]
    fn read_body_with_conformance_text_is_not_flagged_as_failure() {
        let ev = concat!(
            "[READ_OK] crates/runtime_core/src/outcome_verifier.rs\n",
            "FULL FILE CONTENT:\n",
            "[WRITE_CONFORMANCE_FAILED] inside file\n",
            "    // mentions [WRITE_OK] and [CMD_OK]\n",
            "    let _ = s.contains(\"[WRITE_CONFORMANCE_FAILED]\");\n",
        );
        assert!(is_read_or_search_only_evidence(ev));
        assert!(!current_evidence_has_conformance_failure(ev));
        assert!(!has_unresolved_conformance_failure(ev));
    }

    #[test]
    fn real_patch_failure_after_chunk_clears_on_pass() {
        let fail_ev = concat!(
            "[READ_CHUNK_OK] File: tests/t.py | Lines 1-10 of 20\n",
            "CONTENT:\n",
            "def test_a(): pass\n",
            "[PATCH_FUNCTION_OK] tests/t.py:test_a\n",
            "[WRITE_CONFORMANCE_FAILED] tests/t.py: pytest failed\n",
        );
        assert!(has_unresolved_conformance_failure(fail_ev));
        let pass_ev = format!("{fail_ev}[CONFORMANCE_PASSED] tests/t.py\n");
        assert!(!has_unresolved_conformance_failure(&pass_ev));
        assert!(current_evidence_has_conformance_failure(
            "[WRITE_OK] t.py\n[WRITE_CONFORMANCE_FAILED] t.py: err\n"
        ));
    }
}

#[cfg(test)]
mod eval_journal_tests {
    use super::journal_node_id;
    use uuid::Uuid;

    #[test]
    fn none_and_nil_uuid_produce_distinct_journal_node_ids() {
        assert_ne!(journal_node_id(None), journal_node_id(Some(Uuid::nil())));
        assert_eq!(journal_node_id(None), "none");
    }
}

#[cfg(test)]
mod evaluator_label_tests {
    use super::{evaluator_strategy_label, truncate_action_for_evaluator};

    #[test]
    fn forced_write_overrides_stale_read_hypothesis() {
        let label = evaluator_strategy_label(
            "read_file:src/executor.rs",
            "[WRITE_OK] mission_05_reliability_defect.md",
            false,
            true,
            false,
            Some("mission_05_reliability_defect.md"),
        );
        assert!(label.starts_with("write_file / patch deliverable:"));
        assert!(label.contains("mission_05_reliability_defect.md"));
    }

    #[test]
    fn truncate_action_marks_elision_and_preserves_short() {
        assert_eq!(truncate_action_for_evaluator("abc", 3), "abc");
        let out = truncate_action_for_evaluator("abcdef", 3);
        assert!(out.starts_with("abc\n"));
        assert!(out.contains("ACTION PAYLOAD ELIDED FOR EVALUATOR"));
    }
}

#[cfg(test)]
mod eval_err_fallback_patch_vs_compile_tests {
    use super::{apply_error_fallback, deterministic_checks_pass};
    use crate::cognition::epistemic_session::EpistemicSession;
    use crate::cognition_graph::NodeKind;
    use crate::completion_engine::{CompletionCondition as CC, SubgoalCompletionEngine};

    #[test]
    fn patch_only_fallback_stays_below_min_belief_on_halt() {
        let mut session = EpistemicSession::new("Patch src/lib.rs");
        session.contract.conditions = vec![CC::PatchMarkerAcquired, CC::MinBeliefScore(0.65)];
        let h_id = session.graph.add_node(
            NodeKind::Hypothesis,
            "patch_function:src/lib.rs:foo",
            0.50,
            100,
        );
        session.best_hypothesis_id = Some(h_id);

        let patch_ev = concat!(
            "[PATCH_FUNCTION_OK] src/lib.rs:foo\n",
            "Updated function 'foo' in src/lib.rs\n"
        );
        let (tag, mod_val) = apply_error_fallback(&mut session, patch_ev, 1.0, h_id);
        assert_eq!(tag, "eval_err_fallback:patch_only");
        assert!(mod_val.abs() < 1e-6);

        let belief = session.graph.nodes[&h_id].belief_score;
        assert!(belief < 0.65, "belief={belief}");
        assert!(!SubgoalCompletionEngine::evaluate(&session.contract, patch_ev, belief,));
        assert!(SubgoalCompletionEngine::evaluate(&session.contract, patch_ev, 0.7975,));
    }

    #[test]
    fn compile_ok_fallback_boosts_and_conformance_fail_blocks() {
        let mut session = EpistemicSession::new("Fix t.py");
        let h_id = session.graph.add_node(NodeKind::Hypothesis, "patch_function:t.py:f", 0.50, 100);
        session.best_hypothesis_id = Some(h_id);

        let bad_ev = concat!(
            "[PATCH_FUNCTION_OK] t.py:f\n",
            "[WRITE_CONFORMANCE_FAILED] t.py: pytest failed\n"
        );
        let (bad_tag, bad_mod) = apply_error_fallback(&mut session, bad_ev, 1.0, h_id);
        assert_eq!(bad_tag, "eval_err_fallback:unrecorded");
        assert!(bad_mod.abs() < 1e-6);

        let ok_ev = "[COMPILE_OK] Package(s) foo ok.\n";
        let (ok_tag, ok_mod) = apply_error_fallback(&mut session, ok_ev, 1.0, h_id);
        assert_eq!(ok_tag, "eval_err_fallback:compile");
        assert!((ok_mod - 0.35).abs() < 1e-6);
        let belief = session.graph.nodes[&h_id].belief_score;
        assert!((belief - 0.7975).abs() < 1e-4, "belief={belief}");
    }

    #[test]
    fn deterministic_checks_non_artifact_and_artifact_contracts() {
        assert!(deterministic_checks_pass(false, false, true, false, true, false));
        assert!(deterministic_checks_pass(false, false, false, true, true, false));
        assert!(!deterministic_checks_pass(false, false, true, false, false, false));
        assert!(!deterministic_checks_pass(false, false, true, false, true, true));
        assert!(!deterministic_checks_pass(true, false, true, false, true, false));
        assert!(deterministic_checks_pass(true, true, true, false, true, false));
    }
}
