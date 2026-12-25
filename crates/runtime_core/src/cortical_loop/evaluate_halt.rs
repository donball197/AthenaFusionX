//! Halt-specific evaluation, deterministic artifact checks, and node verification.

use super::evaluate_calibration::{append_eval_journal, deterministic_checks_pass};
use super::*;
use uuid::Uuid;

fn verify_halt_deterministic_artifacts(
    session: &EpistemicSession,
    executed_action: &str,
) -> (bool, Vec<String>) {
        if session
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
                                executed_action,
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
        }
}

impl CorticalLoop {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_halt_evaluation(
        &mut self,
        session: &mut EpistemicSession,
        h_id: Uuid,
        h_content: &str,
        executed_action: &str,
        evidence: &str,
        belief: f32,
        is_halt_action: bool,
        eval: &crate::epistemic_engine::CriticResponse,
        eval_after: f32,
    ) -> Option<CortexState> {
        let has_unwritten_artifacts = !session.contract.read_only
            && session.contract.required_artifact_paths.iter().any(|a| {
                let marker_ok = format!("{} {}", crate::evidence_markers::tag::WRITE_OK, a.path);
                let accepted_ok = format!("{} {}", crate::evidence_markers::tag::WRITE_ACCEPTED, a.path);
                !crate::evidence_markers::has_artifact_write(
                    &session.local_evidence,
                    &a.path,
                ) && !session.local_evidence.contains(&marker_ok)
                    && !session.local_evidence.contains(&accepted_ok)
            });

        if is_halt_action && has_unwritten_artifacts {
            self.log(format!("\x1b[1;33m>> [CORTEX] Terminal HALT rejected: Required deliverable(s) {:?} not yet written.\x1b[0m",
                session.contract.required_artifact_paths.iter().map(|a| &a.path).collect::<Vec<_>>()));
            if let Some(pos) = session.local_evidence.rfind(evidence) {
                session.local_evidence.replace_range(pos..pos + evidence.len(), "");
            }
            session.local_evidence.push_str("\n[HALT_REJECTED] You cannot halt. The required output deliverable has not been written yet. You MUST write the final file now.\n");
            append_eval_journal(
                session.best_hypothesis_id,
                h_content,
                "halt_rejected:unwritten_artifacts".into(),
                evidence,
                belief,
                eval_after,
                eval.confidence_modifier,
            );
            return Some(CortexState::Strategize);
        }

        // DETERMINISTIC HALT-CLAIM GATE (read-only audits): every backticked
        // symbol in the report must exist in evidence actually read.
        if is_halt_action && session.contract.read_only {
            let corpus = crate::cortical::halt_claims::verification_corpus(
                &session.local_evidence,
                evidence,
            );
            let bad = crate::cortical::halt_claims::unverified_symbols_in_halt(
                executed_action,
                &corpus,
            );
            if !bad.is_empty() {
                self.log(format!(
                    "\x1b[1;31m>> [HALT CLAIM GATE] Unverified symbols in report: {:?}. Rejecting halt.\x1b[0m",
                    bad
                ));
                if let Some(pos) = session.local_evidence.rfind(evidence) {
                    session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                }
                session.local_evidence.push_str(&format!(
                    "\n[HALT_REJECTED_SYMBOLS] Report named symbols not found in any file content read: {}. Re-read the relevant ranges and cite only functions that appear in the evidence.\n",
                    bad.join(", ")
                ));
                append_eval_journal(
                    session.best_hypothesis_id,
                    h_content,
                    "halt_rejected:unverified_symbols".into(),
                    evidence,
                    belief,
                    eval_after,
                    eval.confidence_modifier,
                );
                return Some(CortexState::Strategize);
            }
        }

        // HALT REPORT GATE: the report must be findings, not process or intent.
        if is_halt_action
            && session.contract.read_only
            && session.contract.required_artifact_paths.is_empty()
        {
            let corpus = crate::cortical::halt_claims::verification_corpus(
                &session.local_evidence,
                evidence,
            );
            let report = crate::cortical::halt_claims::report_text(executed_action);
            let defects = crate::cortical::halt_claims::report_defects(&report, &corpus);
            if !defects.is_empty() {
                self.log(format!(
                    "\x1b[1;31m>> [HALT REPORT GATE] Rejecting halt: {:?}\x1b[0m",
                    defects
                ));
                if let Some(pos) = session.local_evidence.rfind(evidence) {
                    session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                }
                session.local_evidence.push_str(&format!(
                    "\n[HALT_REJECTED_REPORT] The halt `reasoning` field is this node's report. Do NOT call write_file unless this node's objective names a file to write; a later node writes the final file. Put the audit in the halt, citing only symbols present in THIS node's own evidence: each large function by name with its line range, plus concrete findings. Defects: {}\n",
                    defects.join("; ")
                ));
                append_eval_journal(
                    session.best_hypothesis_id,
                    h_content,
                    "halt_rejected:report_defects".into(),
                    evidence,
                    belief,
                    eval_after,
                    eval.confidence_modifier,
                );
                return Some(CortexState::Strategize);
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
                if let Some(p) = t.strip_prefix(crate::evidence_markers::tag::VERIFY_READ_PENDING) {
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
                session.local_evidence.matches(crate::evidence_markers::tag::HALT_REJECTED_VERIFY_READ).count();
            if !pending.is_empty() && prior_rejects < 3 {
                self.log(format!(
                    "\x1b[1;33m>> [CORTEX] HALT rejected: artifact(s) {:?} written but never read back.\x1b[0m",
                    pending
                ));
                if let Some(pos) = session.local_evidence.rfind(evidence) {
                    session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                }
                session.local_evidence.push_str(&format!(
                    "\n[HALT_REJECTED_VERIFY_READ] Cannot halt: {} was written but not read back. read_file it now, check every file:line citation against the READ_OK body, then halt.\n",
                    pending.join(", ")
                ));
                append_eval_journal(
                    session.best_hypothesis_id,
                    h_content,
                    "halt_rejected:verify_read_pending".into(),
                    evidence,
                    belief,
                    eval_after,
                    eval.confidence_modifier,
                );
                return Some(CortexState::Strategize);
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
                h_content,
                executed_action.chars().take(80).collect(),
                evidence,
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
                    h_content,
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
            return Some(CortexState::Complete {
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

            return Some(
                self.run_halt_mission_verification(
                    session,
                    h_id,
                    h_content,
                    executed_action,
                    evidence,
                    belief,
                    eval,
                    eval_after,
                    deterministic_contract_satisfied,
                    physical_completion_ready,
                    term_gate.compile_remediation_resolved,
                    term_gate.has_unread_gap,
                )
                .await,
            );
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
            if let Some(pos) = session.local_evidence.rfind(evidence) {
                session.local_evidence.replace_range(pos..pos + evidence.len(), "");
            }
            session.local_evidence.push_str(&format!(
                "\n[HALT_REJECTED] Deterministic completion contract not satisfied. Unmet: {:?}{}\n",
                unmet, halt_diag
            ));
            append_eval_journal(
                session.best_hypothesis_id,
                h_content,
                "halt_rejected:contract_unmet".into(),
                evidence,
                belief,
                eval_after,
                eval.confidence_modifier,
            );
            return Some(CortexState::Strategize);
        }

        None
    }

    fn check_halt_doc_contracts(
        &mut self,
        session: &mut EpistemicSession,
        h_content: &str,
        evidence: &str,
        belief: f32,
        eval_after: f32,
        eval_modifier: f32,
    ) -> Option<CortexState> {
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
                if let Some(pos) = session.local_evidence.rfind(evidence) {
                    session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                }
                session.local_evidence.push_str(&format!(
                    "\n[HALT_REJECTED] Deliverable `{}` fails \
verification: {}. Rewrite the complete artifact before halting.\n",
                    p.path, msg
                ));
                append_eval_journal(
                    session.best_hypothesis_id,
                    h_content,
                    "halt_rejected:artifact_contract".into(),
                    evidence,
                    belief,
                    eval_after,
                    eval_modifier,
                );
                return Some(CortexState::Strategize);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_halt_mission_verification(
        &mut self,
        session: &mut EpistemicSession,
        h_id: Uuid,
        h_content: &str,
        executed_action: &str,
        evidence: &str,
        belief: f32,
        eval: &crate::epistemic_engine::CriticResponse,
        eval_after: f32,
        deterministic_contract_satisfied: bool,
        physical_completion_ready: bool,
        compile_remediation_resolved: bool,
        has_unread_gap: bool,
    ) -> CortexState {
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
                if !line.contains(crate::evidence_markers::tag::HALT_REJECTED_PREFIX)
                    && !line.contains(crate::evidence_markers::tag::LOOP_VETO)
                    && !line.contains(crate::evidence_markers::tag::CRITIC_REPEAT_VETO)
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

        if let Some(state) = self.check_halt_doc_contracts(
            session,
            h_content,
            evidence,
            belief,
            eval_after,
            eval.confidence_modifier,
        ) {
            return state;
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
                            executed_action,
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

        let (det_artifacts_verified, mut det_defects) =
            verify_halt_deterministic_artifacts(session, executed_action);
        let det_checks_passed = deterministic_checks_pass(
            !session.contract.required_artifact_paths.is_empty(),
            det_artifacts_verified,
            deterministic_contract_satisfied,
            physical_completion_ready,
            compile_remediation_resolved,
            has_unread_gap,
        );

        det_defects.extend(crate::cortical::halt_claims::pass_count_conflicts(
            executed_action,
            &session.local_evidence,
        ));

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
                h_content,
                "halt_rejected:deterministic_artifact_verifier".into(),
                evidence,
                belief,
                eval_after,
                eval.confidence_modifier,
            );
            return CortexState::Strategize;
        }

        match EpistemicEngine::verify_outcome(
            &self.client,
            &self.api_key,
            &strategy_for_verification,
            executed_action,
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
                    h_content,
                    executed_action.chars().take(80).collect(),
                    evidence,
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
                        h_content,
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
                CortexState::Complete {
                    belief: final_belief,
                    evidence: session.collect_evidence(h_id),
                }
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
                        h_content,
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
                if let Some(pos) = session.local_evidence.rfind(evidence) {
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
                    h_content,
                    "halt_rejected:verify_outcome".into(),
                    evidence,
                    belief,
                    eval_after,
                    eval.confidence_modifier,
                );

                CortexState::Strategize
            }

            Err(e) => {
                self.log(format!(
                    "\x1b[1;33m>> [CORTEX] HALT verification unavailable: {}. Continuing mission instead of terminating.\x1b[0m",
                    e
                ));
                if let Some(pos) = session.local_evidence.rfind(evidence) {
                    session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                }
                session.forget_last_halt();
                append_eval_journal(
                    session.best_hypothesis_id,
                    h_content,
                    "halt_rejected:verify_err".into(),
                    evidence,
                    belief,
                    eval_after,
                    eval.confidence_modifier,
                );

                CortexState::Strategize
            }
        }

    }
}
