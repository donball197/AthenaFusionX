//! Evaluator calibration, error fallback helpers, journal recording, and conformance calibration.

use super::*;
use uuid::Uuid;

pub(super) fn evaluator_strategy_label(
    graph_h_content: &str,
    evidence: &str,
    is_halt_action: bool,
    read_only: bool,
    unresolved_pytest: bool,
    mutation_path: Option<&str>,
) -> String {
    let is_read = evidence.contains(crate::evidence_markers::tag::READ_CHUNK_OK)
        || evidence.contains(crate::evidence_markers::tag::READ_OK);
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
        && graph_h_content
            .strip_prefix("read_file:")
            .is_some_and(|p| crate::cortical::halt_claims::is_report_artifact(p.trim()))
    {
        "read_file: verify the newly written report artifact on disk before halting".to_string()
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

pub(super) fn truncate_action_for_evaluator(action: &str, max_chars: usize) -> String {
    let mut iter = action.char_indices();
    if let Some((byte_end, _)) = iter.nth(max_chars) {
        format!(
            "{}\n[... ACTION PAYLOAD ELIDED FOR EVALUATOR CONTEXT ONLY; FULL PAYLOAD WAS WRITTEN TO DISK ...]",
            &action[..byte_end]
        )
    } else {
        action.to_string()
    }
}

pub(super) fn apply_error_fallback(
    session: &mut crate::cognition::epistemic_session::EpistemicSession,
    evidence: &str,
    typed_max_rel: f32,
    h_id: uuid::Uuid,
) -> (&'static str, f32) {
    use crate::epistemic_engine::CriticResponse;
    let conformance_failed = current_evidence_has_conformance_failure(evidence);
    let has_compile =
        evidence.contains(crate::evidence_markers::tag::COMPILE_OK) && !conformance_failed;
    let has_patch =
        evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK) && !conformance_failed;
    let has_recon = [
        crate::evidence_markers::tag::READ_CHUNK_OK,
        crate::evidence_markers::tag::READ_OK,
        crate::evidence_markers::tag::READ_FUNCTION_OK,
        crate::evidence_markers::tag::SEARCH_CODE_OK,
    ]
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
    #[allow(clippy::too_many_arguments)]
    pub(super) fn calibrate_search_and_progress(
        &mut self,
        session: &mut EpistemicSession,
        h_id: Uuid,
        h_content: &str,
        executed_action: &str,
        evidence: &str,
        belief: f32,
        eval: crate::epistemic_engine::CriticResponse,
    ) -> std::result::Result<crate::epistemic_engine::CriticResponse, CortexState> {
        let (mut eval, search_relevance_score) = self.score_executed_search(
            session,
            h_id,
            h_content,
            executed_action,
            evidence,
            belief,
            eval,
        )?;

        let ev_trim = evidence.trim_start();
        let is_failed_action_without_ok = (ev_trim
            .starts_with(crate::evidence_markers::tag::ACTION_FAILED)
            || ev_trim.starts_with(crate::evidence_markers::tag::REPLACE_LINES_REJECTED)
            || ev_trim.starts_with(crate::evidence_markers::tag::DIFF_PATCH_REJECTED)
            || ev_trim.starts_with(crate::evidence_markers::tag::WRITE_NOOP))
            && !evidence.contains("_OK]");
        if is_failed_action_without_ok && eval.confidence_modifier > 0.0 {
            eval.confidence_modifier = 0.0;
        }
        let expects_failure = session.contract.conditions.iter().any(|c| {
            matches!(c, crate::completion_engine::CompletionCondition::ExpectedFailureEvidenced)
        });
        if expects_failure
            && !current_evidence_has_conformance_failure(evidence)
            && ev_trim.starts_with(crate::evidence_markers::tag::CMD_ERR)
            && crate::orchestrator_v2::verifier::expected_failure_evidenced(evidence)
        {
            eval.confidence_modifier = eval.confidence_modifier.max(0.15);
        } else if expects_failure
            && eval.confidence_modifier < 0.0
            && !current_evidence_has_conformance_failure(evidence)
            && (ev_trim.starts_with(crate::evidence_markers::tag::CMD_ERR)
                || ev_trim.starts_with(crate::evidence_markers::tag::WRITE_OK)
                || evidence.contains(crate::evidence_markers::tag::EXPECTED_COMPILE_ERROR))
        {
            eval.confidence_modifier =
                if evidence.contains(crate::evidence_markers::tag::EXPECTED_COMPILE_ERROR) {
                    0.15
                } else {
                    0.0
                };
        }
        if is_read_or_search_only_evidence(evidence)
            && session.contract.is_mutation_task
            && eval.confidence_modifier > 0.15
        {
            self.log(format!(
                "\x1b[1;33m>> [EVAL CALIBRATION]\x1b[0m Clamped read/search modifier on mutation task: {:.2} -> 0.15",
                eval.confidence_modifier
            ));
            eval.confidence_modifier = 0.15;
        }
        if current_evidence_has_conformance_failure(evidence) && eval.confidence_modifier > 0.0 {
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

        self.apply_progress_floor(session, evidence, &mut eval, is_failed_action_without_ok);
        Ok(eval)
    }

    #[allow(clippy::too_many_arguments)]
    fn score_executed_search(
        &mut self,
        session: &mut EpistemicSession,
        h_id: Uuid,
        h_content: &str,
        executed_action: &str,
        evidence: &str,
        belief: f32,
        mut eval: crate::epistemic_engine::CriticResponse,
    ) -> std::result::Result<(crate::epistemic_engine::CriticResponse, Option<f32>), CortexState>
    {
        let executed_action_lower = executed_action.to_ascii_lowercase();
        let is_search_like = !executed_action_lower.contains("halt")
            && (executed_action_lower.contains("search_code")
                || executed_action_lower.contains("search_memory"));
        if !is_search_like {
            return Ok((eval, None));
        }

        let query_hint = executed_action
            .lines()
            .filter_map(|line| serde_json::from_str::<AgentAction>(line).ok())
            .filter_map(|action| match action {
                AgentAction::SearchCode { query, .. } | AgentAction::SearchMemory { query, .. } => {
                    Some(query)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");

        if query_hint.trim().is_empty() {
            self.log(
                "[SEARCH RELEVANCE] No query could be extracted from executed action JSON."
                    .to_string(),
            );
            session.record_evidence(evidence, &eval, h_id);
            let after = session.graph.nodes.get(&h_id).map(|n| n.belief_score).unwrap_or(belief);
            append_eval_journal(
                session.best_hypothesis_id,
                h_content,
                "search_empty_query".into(),
                evidence,
                belief,
                after,
                eval.confidence_modifier,
            );
            return Err(CortexState::Strategize);
        }

        let rel = score_search_relevance(&query_hint, evidence);
        if !should_raise_belief(rel, 0.45) {
            if eval.confidence_modifier > 0.0 {
                eval.confidence_modifier = 0.0;
            }
            session.record_evidence(evidence, &eval, h_id);
            Self::floor_hypothesis_belief_after_failure(session, h_id, belief, 0.15);
            let after = session.graph.nodes.get(&h_id).map(|n| n.belief_score).unwrap_or(belief);
            append_eval_journal(
                session.best_hypothesis_id,
                h_content,
                format!("low_relevance:{:.2}", rel),
                evidence,
                belief,
                after,
                eval.confidence_modifier,
            );
            return Err(CortexState::Strategize);
        }
        Ok((eval, Some(rel)))
    }

    fn apply_progress_floor(
        &self,
        session: &EpistemicSession,
        evidence: &str,
        eval: &mut crate::epistemic_engine::CriticResponse,
        is_failed_action_without_ok: bool,
    ) {
        use crate::completion_engine::CompletionCondition as CC;
        let conds: Vec<CC> = session
            .contract
            .conditions
            .iter()
            .filter(|c| !matches!(c, CC::MinBeliefScore(_)))
            .cloned()
            .collect();
        let pre_view = if let Some(pos) = session.local_evidence.rfind(evidence) {
            let mut s = session.local_evidence.clone();
            s.replace_range(pos..pos + evidence.len(), "");
            s
        } else {
            session.local_evidence.clone()
        };
        let before =
            crate::outcome_verifier::OutcomeVerifier::unmet_conditions(&pre_view, 1.0, &conds)
                .len();
        let after_current = crate::outcome_verifier::OutcomeVerifier::unmet_conditions(
            &session.local_evidence,
            1.0,
            &conds,
        )
        .len();
        let after_synth = if session.local_evidence.contains(evidence) {
            after_current
        } else {
            let after_ev = format!("{}\n{}", session.local_evidence, evidence);
            crate::outcome_verifier::OutcomeVerifier::unmet_conditions(&after_ev, 1.0, &conds).len()
        };
        let after = after_current.min(after_synth);
        let ev_trim = evidence.trim_start();
        let is_no_match_search = evidence.contains("No code matches found in specified path.");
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
            && !is_failed_action_without_ok
        {
            self.log(format!(
                "\x1b[1;36m>> [PROGRESS FLOOR] unmet {} -> {}; modifier {:.2} -> 0.10\x1b[0m",
                before, after, eval.confidence_modifier
            ));
            eval.confidence_modifier = 0.10;
        }
    }
}

pub(super) fn append_eval_journal(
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

pub(super) fn is_read_or_search_only_evidence(evidence: &str) -> bool {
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
        && !evidence_has_line_marker(&clean, crate::evidence_markers::tag::WRITE_ACCEPTED)
}

pub(super) fn current_evidence_has_conformance_failure(evidence: &str) -> bool {
    if is_read_or_search_only_evidence(evidence) {
        return false;
    }
    let clean = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    evidence_has_line_marker(&clean, crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
        || evidence_has_line_marker(&clean, ">> [WRITE CONFORMANCE] [WRITE_CONFORMANCE_FAILED]")
}

pub(super) fn has_unresolved_conformance_failure(local_evidence: &str) -> bool {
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
