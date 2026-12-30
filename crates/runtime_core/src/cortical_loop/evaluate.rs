//! CorticalLoop::handle_evaluate orchestration.

use super::evaluate_calibration::{
    append_eval_journal, apply_error_fallback, evaluator_strategy_label,
    has_unresolved_conformance_failure, truncate_action_for_evaluator,
};
use super::*;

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
        let (h_content, evaluator_action, eval_evidence_context) = prepare_eval_inputs(
            session,
            h_id,
            &evidence,
            &executed_action,
            is_halt_action,
            mutation_path.as_deref(),
        );

        let result = match EpistemicEngine::evaluate_evidence(
            &self.client,
            &self.api_key,
            &h_content,
            &evaluator_action,
            &eval_evidence_context,
        )
        .await
        {
            Err(e) => {
                let typed_max_rel =
                    typed_evidence.iter().map(|r| r.reliability).fold(0.0_f32, f32::max);
                Ok(self.record_eval_error(
                    session,
                    h_id,
                    &h_content,
                    &evidence,
                    belief,
                    typed_max_rel,
                    &e,
                ))
            }
            Ok(eval) => {
                self.process_eval_response(
                    session,
                    h_id,
                    &h_content,
                    &executed_action,
                    &evidence,
                    belief,
                    is_halt_action,
                    mutation_path.as_deref(),
                    eval,
                )
                .await
            }
        };

        if !session.compile_remediation.is_active() && session.active_mutation_paths.is_empty() {
            session.mutation_snapshots.clear();
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn record_eval_error(
        &mut self,
        session: &mut EpistemicSession,
        h_id: uuid::Uuid,
        h_content: &str,
        evidence: &str,
        belief: f32,
        typed_max_rel: f32,
        err: &dyn std::fmt::Display,
    ) -> CortexState {
        self.log(format!("\x1b[31m>> [CORTEX FATAL] Evaluator panicked: {}\x1b[0m", err));
        let (tag, mod_val) = apply_error_fallback(session, evidence, typed_max_rel, h_id);
        let after = session.graph.nodes.get(&h_id).map(|n| n.belief_score).unwrap_or(belief);
        append_eval_journal(
            session.best_hypothesis_id,
            h_content,
            tag.into(),
            evidence,
            belief,
            after,
            mod_val,
        );
        CortexState::Strategize
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_eval_response(
        &mut self,
        session: &mut EpistemicSession,
        h_id: uuid::Uuid,
        h_content: &str,
        executed_action: &str,
        evidence: &str,
        belief: f32,
        is_halt_action: bool,
        mutation_path: Option<&str>,
        eval: crate::epistemic_engine::CriticResponse,
    ) -> Result<CortexState> {
        if is_halt_action
            && crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                .lines()
                .any(|line| {
                    line.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                })
        {
            self.reject_halt_for_write_conformance(
                session,
                h_content,
                evidence,
                belief,
                eval.confidence_modifier,
            );
            return Ok(CortexState::Strategize);
        }

        let eval = match self.calibrate_search_and_progress(
            session,
            h_id,
            h_content,
            executed_action,
            evidence,
            belief,
            eval,
        ) {
            Ok(e) => e,
            Err(state) => return Ok(state),
        };
        self.log(format!(
            "\x1b[33m>> [EVALUATION]\x1b[0m {} (Modifier: {:.2})",
            eval.critique, eval.confidence_modifier
        ));
        session.record_evidence(evidence, &eval, h_id);
        let eval_after = session
            .graph
            .nodes
            .get(&h_id)
            .map(|n| n.belief_score)
            .unwrap_or((belief + eval.confidence_modifier).clamp(0.0, 1.0));

        // Do NOT floor on the success path. restore_floor is reserved for
        // genuine failures (low-relevance branch above, parse faults, etc.).
        if let Some(state) = self
            .handle_halt_evaluation(
                session,
                h_id,
                h_content,
                executed_action,
                evidence,
                belief,
                is_halt_action,
                &eval,
                eval_after,
            )
            .await
        {
            return Ok(state);
        }

        let expects_failure = session.contract.conditions.iter().any(|c| {
            matches!(c, crate::completion_engine::CompletionCondition::ExpectedFailureEvidenced)
        });
        if eval.confidence_modifier < 0.0
            && !expects_failure
            && !evidence.contains(crate::evidence_markers::tag::EXPECTED_COMPILE_ERROR)
        {
            self.revert_negative_confidence_mutation(
                session,
                evidence,
                mutation_path,
                eval.confidence_modifier,
            );
        }

        Ok(self.finalize_eval_success(
            session,
            h_id,
            h_content,
            executed_action,
            evidence,
            belief,
            eval_after,
            eval.confidence_modifier,
        ))
    }

    fn reject_halt_for_write_conformance(
        &mut self,
        session: &mut EpistemicSession,
        h_content: &str,
        evidence: &str,
        belief: f32,
        confidence_modifier: f32,
    ) {
        self.log(
            "\x1b[1;33m>> [CORTEX] HALT rejected: unresolved deliverable write-conformance failure.\x1b[0m"
                .to_string(),
        );
        session.local_evidence.push_str(
            "[HALT_REJECTED] A deliverable failed conformance. Correct the file and pass conformance verification before halting.\n",
        );
        append_eval_journal(
            session.best_hypothesis_id,
            h_content,
            "halt_rejected:write_conformance".into(),
            evidence,
            belief,
            belief,
            confidence_modifier,
        );
    }

    fn revert_negative_confidence_mutation(
        &mut self,
        session: &mut EpistemicSession,
        evidence: &str,
        mutation_path: Option<&str>,
        confidence_modifier: f32,
    ) {
        let Some(path) = mutation_path.filter(|path| {
            evidence.lines().any(|l| {
                let t = l.trim_start();
                (t.starts_with(crate::evidence_markers::tag::WRITE_OK)
                    || t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK)
                    || t.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                    || t.starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK)
                    || t.starts_with(crate::evidence_markers::tag::ATOMIC_PATCH_OK))
                    && t.contains(*path)
            })
        }) else {
            return;
        };

        let revert_res = match session.mutation_snapshots.get(path) {
            Some(Ok(snap)) => {
                let report = snap.restore_and_verify_no_journal();
                if report.verified {
                    Ok(())
                } else {
                    Err(report.detail)
                }
            }
            Some(Err(e)) => Err(format!("no snapshot: {e}")),
            None => Err("no snapshot recorded".to_string()),
        };
        let revert_ok = revert_res.is_ok();
        let rev_label = if revert_ok { "revert:eval_ok" } else { "revert:eval_failed" };
        let rev_detail = match &revert_res {
            Ok(()) => format!("reverted {path}"),
            Err(e) => format!("revert failed for {path}: {e}"),
        };
        if let crate::journal::PersistState::Failed(err) =
            crate::journal::try_append_global_state(crate::journal::audit_event_record(
                "evaluate",
                rev_label,
                "negative_confidence",
                path,
                confidence_modifier,
                &rev_detail,
            ))
        {
            self.log(format!(
                "\x1b[1;31m>> [JOURNAL_PERSIST_FAILED] {}: {}\x1b[0m",
                rev_label, err
            ));
            session
                .local_evidence
                .push_str(&format!("[JOURNAL_PERSIST_FAILED] {}: {}\n", rev_label, err));
        }

        if revert_ok {
            // Only on a confirmed successful revert may the evidence and active
            // mutation-path entry be discarded. A failed revert leaves the
            // source mutated on disk.
            session.active_mutation_paths.retain(|p| p != path);
            session.mutation_snapshots.remove(path);
            if let Some(pos) = session.local_evidence.rfind(evidence) {
                session.local_evidence.replace_range(pos..pos + evidence.len(), "");
            }
        } else {
            if !session.active_mutation_paths.iter().any(|p| p == path) {
                session.active_mutation_paths.push(path.to_string());
            }
            session.local_evidence.push_str(
                "[NEGATIVE_CONFIDENCE_REVERT_FAILED] Mutation revert did not succeed. Evidence preserved and active mutation path retained.\n",
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_eval_success(
        &mut self,
        session: &mut EpistemicSession,
        h_id: uuid::Uuid,
        h_content: &str,
        executed_action: &str,
        evidence: &str,
        belief: f32,
        eval_after: f32,
        confidence_modifier: f32,
    ) -> CortexState {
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
            h_content,
            executed_action.chars().take(80).collect(),
            evidence,
            belief,
            final_after,
            confidence_modifier,
        );

        if let Some(updated_node) = session.graph.nodes.get(&h_id) {
            self.log(format!(
                "\x1b[1;32m>> [CORTEX] Strategy Belief updated to {:.2}\x1b[0m",
                updated_node.belief_score
            ));
        }
        CortexState::Strategize
    }
}

fn prepare_eval_inputs(
    session: &EpistemicSession,
    h_id: uuid::Uuid,
    evidence: &str,
    executed_action: &str,
    is_halt_action: bool,
    mutation_path: Option<&str>,
) -> (String, String, String) {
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
        evidence,
        is_halt_action,
        session.contract.read_only,
        unresolved_pytest,
        mutation_path,
    );
    // HARD EPISTEMIC BOUNDARY: keep historical evidence out of non-halt turns
    // and bound large write_file payloads sent to the LLM evaluator.
    let evaluator_action = truncate_action_for_evaluator(executed_action, 2000);
    let eval_evidence_context =
        format!("PHYSICAL EVIDENCE PRODUCED BY THOSE ACTION(S):\n{}", evidence);

    // HALT TURNS ONLY: append recent success-marker lines so the evaluator
    // sees the grounding for halting.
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
    (h_content, evaluator_action, eval_evidence_context)
}
