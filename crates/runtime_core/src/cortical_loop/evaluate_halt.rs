//! Halt-specific evaluation, deterministic artifact checks, and node verification.

use super::evaluate_calibration::{append_eval_journal, deterministic_checks_pass};
use super::*;
use uuid::Uuid;

fn verify_halt_deterministic_artifacts(
    session: &EpistemicSession,
    executed_action: &str,
) -> (bool, Vec<String>) {
    if session.contract.required_artifact_paths.is_empty() {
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
                errs.push(format!("`{}` is a symlink (regular file required)", p.path));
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
                if crate::cortical::halt_claims::is_report_artifact(&p.path) {
                    if let Some(reason) =
                        crate::cortical::halt_claims::halt_root_cause_conflicts_with_artifact(
                            executed_action,
                            &raw_body,
                        )
                    {
                        defs.push(format!("halt summary contradicts artifact: {reason}"));
                    }
                }
                if !defs.is_empty() {
                    errs.push(format!("`{}` failed verification: {}", p.path, defs.join("; ")));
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
        if is_halt_action && has_unwritten_required_artifacts(session) {
            self.log(format!(
                "\x1b[1;33m>> [CORTEX] Terminal HALT rejected: Required deliverable(s) {:?} not yet written.\x1b[0m",
                session.contract.required_artifact_paths.iter().map(|a| &a.path).collect::<Vec<_>>()
            ));
            return Some(reject_halt_to_strategize(
                session,
                h_content,
                "halt_rejected:unwritten_artifacts",
                evidence,
                "\n[HALT_REJECTED] You cannot halt. The required output deliverable has not been written yet. You MUST write the final file now.\n",
                belief,
                eval_after,
                eval.confidence_modifier,
                false,
            ));
        }

        if let Some(state) = self.check_readonly_halt_gates(
            session,
            h_content,
            executed_action,
            evidence,
            belief,
            is_halt_action,
            eval.confidence_modifier,
            eval_after,
        ) {
            return Some(state);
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
                if is_halt_action && session.contract.read_only { 1.0 } else { current_belief },
            );

        let physical_completion_ready = is_halt_action
            && !deterministic_contract_satisfied
            && crate::outcome_verifier::OutcomeVerifier::physical_contract_satisfied(
                &session.local_evidence,
                current_belief,
                &session.contract.conditions,
            );

        if is_halt_action && (deterministic_contract_satisfied || physical_completion_ready) {
            if let Some(state) = self.check_verify_read_pending_gate(
                session,
                h_content,
                evidence,
                belief,
                eval_after,
                eval.confidence_modifier,
            ) {
                return Some(state);
            }
        }

        let term_gate =
            crate::cortical::terminal_gate::TerminalGate::evaluate(session, current_belief);

        if is_halt_action
            && deterministic_contract_satisfied
            && term_gate.is_command_halt_satisfied()
        {
            return Some(
                self.complete_command_halt(
                    session,
                    h_id,
                    h_content,
                    executed_action,
                    evidence,
                    belief,
                    current_belief,
                    eval.confidence_modifier,
                )
                .await,
            );
        }

        let eval_unresolved = critique_claims_unresolved_work(
            &eval.critique,
            session.contract.read_only && !session.contract.required_artifact_paths.is_empty(),
        );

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

        if is_halt_action && !deterministic_contract_satisfied && !physical_completion_ready {
            return Some(self.reject_unmet_halt_contract(
                session,
                h_content,
                evidence,
                belief,
                current_belief,
                eval_after,
                eval.confidence_modifier,
            ));
        }

        if is_halt_action {
            let reason = if eval_unresolved {
                format!("evaluator flagged unresolved verification: {}", eval.critique)
            } else {
                format!(
                    "evaluator confidence below threshold ({:.2}): {}",
                    eval.confidence_modifier, eval.critique
                )
            };
            self.log(format!(
                "\x1b[1;33m>> [CORTEX] HALT rejected before mission verification: {}\x1b[0m",
                reason
            ));
            let marker = format!("\n[HALT_REJECTED] {}\n", reason);
            return Some(reject_halt_to_strategize(
                session,
                h_content,
                "halt_rejected:eval_gate",
                evidence,
                &marker,
                belief,
                eval_after,
                eval.confidence_modifier,
                true,
            ));
        }

        None
    }

    #[allow(clippy::too_many_arguments)]
    async fn complete_command_halt(
        &mut self,
        session: &EpistemicSession,
        h_id: Uuid,
        h_content: &str,
        executed_action: &str,
        evidence: &str,
        belief: f32,
        current_belief: f32,
        eval_modifier: f32,
    ) -> CortexState {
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
            eval_modifier,
        );
        self.record_halt_episode_outcome(
            session,
            h_id,
            h_content,
            crate::episodic::EpisodeOutcome::Completed,
        )
        .await;
        CortexState::Complete {
            belief: current_belief.max(0.95),
            evidence: session.collect_evidence(h_id),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_readonly_halt_gates(
        &mut self,
        session: &mut EpistemicSession,
        h_content: &str,
        executed_action: &str,
        evidence: &str,
        belief: f32,
        is_halt_action: bool,
        eval_modifier: f32,
        eval_after: f32,
    ) -> Option<CortexState> {
        if !(is_halt_action && session.contract.read_only) {
            return None;
        }
        let corpus =
            crate::cortical::halt_claims::verification_corpus(&session.local_evidence, evidence);
        let bad =
            crate::cortical::halt_claims::unverified_symbols_in_halt(executed_action, &corpus);
        if !bad.is_empty() {
            self.log(format!(
                "\x1b[1;31m>> [HALT CLAIM GATE] Unverified symbols in report: {:?}. Rejecting halt.\x1b[0m",
                bad
            ));
            let marker = format!(
                "\n[HALT_REJECTED_SYMBOLS] Report named symbols not found in any file content read: {}. Re-read the relevant ranges and cite only functions that appear in the evidence.\n",
                bad.join(", ")
            );
            return Some(reject_halt_to_strategize(
                session,
                h_content,
                "halt_rejected:unverified_symbols",
                evidence,
                &marker,
                belief,
                eval_after,
                eval_modifier,
                false,
            ));
        }

        if session.contract.required_artifact_paths.is_empty() {
            let report = crate::cortical::halt_claims::report_text(executed_action);
            let defects = crate::cortical::halt_claims::report_defects(&report, &corpus);
            if !defects.is_empty() {
                self.log(format!(
                    "\x1b[1;31m>> [HALT REPORT GATE] Rejecting halt: {:?}\x1b[0m",
                    defects
                ));
                let marker = format!(
                    "\n[HALT_REJECTED_REPORT] The halt `reasoning` field is this node's report. Do NOT call write_file unless this node's objective names a file to write; a later node writes the final file. Put the audit in the halt, citing only symbols present in THIS node's own evidence: each large function by name with its line range, plus concrete findings. Defects: {}\n",
                    defects.join("; ")
                );
                return Some(reject_halt_to_strategize(
                    session,
                    h_content,
                    "halt_rejected:report_defects",
                    evidence,
                    &marker,
                    belief,
                    eval_after,
                    eval_modifier,
                    false,
                ));
            }
        }
        None
    }

    fn check_verify_read_pending_gate(
        &mut self,
        session: &mut EpistemicSession,
        h_content: &str,
        evidence: &str,
        belief: f32,
        eval_after: f32,
        eval_modifier: f32,
    ) -> Option<CortexState> {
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
        let prior_rejects = session
            .local_evidence
            .matches(crate::evidence_markers::tag::HALT_REJECTED_VERIFY_READ)
            .count();
        if !pending.is_empty() && prior_rejects < 3 {
            self.log(format!(
                "\x1b[1;33m>> [CORTEX] HALT rejected: artifact(s) {:?} written but never read back.\x1b[0m",
                pending
            ));
            let marker = format!(
                "\n[HALT_REJECTED_VERIFY_READ] Cannot halt: {} was written but not read back. read_file it now, check every file:line citation against the READ_OK body, then halt.\n",
                pending.join(", ")
            );
            return Some(reject_halt_to_strategize(
                session,
                h_content,
                "halt_rejected:verify_read_pending",
                evidence,
                &marker,
                belief,
                eval_after,
                eval_modifier,
                false,
            ));
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn reject_unmet_halt_contract(
        &mut self,
        session: &mut EpistemicSession,
        h_content: &str,
        evidence: &str,
        belief: f32,
        current_belief: f32,
        eval_after: f32,
        eval_modifier: f32,
    ) -> CortexState {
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
                crate::coverage::CoverageLedger::ingest_all_files(&session.local_evidence)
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
        let marker = format!(
            "\n[HALT_REJECTED] Deterministic completion contract not satisfied. Unmet: {:?}{}\n",
            unmet, halt_diag
        );
        reject_halt_to_strategize(
            session,
            h_content,
            "halt_rejected:contract_unmet",
            evidence,
            &marker,
            belief,
            eval_after,
            eval_modifier,
            false,
        )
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
                    "\x1b[1;33m>> [CORTEX] Terminal HALT rejected: `{}` invalid: {}\x1b[0m",
                    p.path, msg
                ));
                let marker = format!(
                    "\n[HALT_REJECTED] Deliverable `{}` fails verification: {}. Rewrite the complete artifact before halting.\n",
                    p.path, msg
                );
                return Some(reject_halt_to_strategize(
                    session,
                    h_content,
                    "halt_rejected:artifact_contract",
                    evidence,
                    &marker,
                    belief,
                    eval_after,
                    eval_modifier,
                    false,
                ));
            }
        }
        None
    }

    async fn record_halt_episode_outcome(
        &self,
        session: &EpistemicSession,
        h_id: Uuid,
        h_content: &str,
        outcome: crate::episodic::EpisodeOutcome,
    ) {
        let conds: Vec<String> =
            session.contract.conditions.iter().map(|c| format!("{:?}", c)).collect();
        let label = crate::episodic::canonical_strategy_label(h_content, &session.local_evidence);
        if !label.is_empty() {
            crate::episodic::record_outcome_with_signature(
                &self.client,
                "http://127.0.0.1:9380/v1/embeddings",
                &session.contract.objective,
                &conds,
                &label,
                outcome,
                &format!("{:?}", h_id),
            )
            .await;
        }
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

        let verification_evidence =
            build_halt_verification_evidence(session, executed_action, evidence);
        let (det_artifacts_verified, det_defects) =
            verify_halt_deterministic_artifacts(session, executed_action);
        let det_checks_passed = deterministic_checks_pass(
            !session.contract.required_artifact_paths.is_empty(),
            det_artifacts_verified,
            deterministic_contract_satisfied,
            physical_completion_ready,
            compile_remediation_resolved,
            has_unread_gap,
        );

        if let Some(state) = self.check_halt_deterministic_defects(
            session,
            h_content,
            executed_action,
            evidence,
            belief,
            eval_after,
            eval.confidence_modifier,
            &det_defects,
        ) {
            return state;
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
            r.deterministic_checks_passed = det_checks_passed;
            r
        }) {
            Ok(report)
                if report.goal_satisfied
                    && report.model_review_passed
                    && report.deterministic_checks_passed
                    && report.evidence_confidence >= 0.75 =>
            {
                self.complete_verified_halt(
                    session,
                    h_id,
                    h_content,
                    executed_action,
                    evidence,
                    belief,
                    eval.confidence_modifier,
                    report.evidence_confidence,
                )
                .await
            }
            Ok(report) => {
                self.reject_verified_halt_report(
                    session,
                    h_id,
                    h_content,
                    evidence,
                    belief,
                    eval_after,
                    eval.confidence_modifier,
                    report.goal_satisfied,
                    report.model_review_passed,
                    report.deterministic_checks_passed,
                    report.evidence_confidence,
                    &report.rationale,
                )
                .await
            }
            Err(e) => {
                self.log(format!(
                    "\x1b[1;33m>> [CORTEX] HALT verification unavailable: {}. Continuing mission instead of terminating.\x1b[0m",
                    e
                ));
                reject_halt_to_strategize(
                    session,
                    h_content,
                    "halt_rejected:verify_err",
                    evidence,
                    "",
                    belief,
                    eval_after,
                    eval.confidence_modifier,
                    true,
                )
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_halt_deterministic_defects(
        &mut self,
        session: &mut EpistemicSession,
        h_content: &str,
        executed_action: &str,
        evidence: &str,
        belief: f32,
        eval_after: f32,
        eval_modifier: f32,
        det_defects: &[String],
    ) -> Option<CortexState> {
        let mut pc = crate::cortical::halt_claims::pass_count_conflicts(
            executed_action,
            &session.local_evidence,
        );
        pc.dedup();
        if !pc.is_empty() {
            let msg = pc.join(" | ");
            self.log(format!(">> [CORTEX] Pass-count gate rejected HALT: {msg}"));
            let marker = format!(
                "\n[HALT_REJECTED_SUMMARY_MISMATCH] {msg}. Rewrite the HALT text to match the command output. Do not modify files or add tests.\n"
            );
            return Some(reject_halt_to_strategize(
                session,
                h_content,
                "halt_rejected:pass_count_mismatch",
                evidence,
                &marker,
                belief,
                eval_after,
                eval_modifier,
                false,
            ));
        }

        if !det_defects.is_empty() {
            let msg = det_defects.join(" | ");
            self.log(format!(
                "\x1b[1;33m>> [CORTEX] Deterministic artifact verifier rejected HALT: {}\x1b[0m",
                msg
            ));
            let marker = format!(
                "\n[HALT_REJECTED_SUMMARY_MISMATCH] Deterministic artifact verifier failed: {}. Fix the artifact(s) and retry.\n",
                msg
            );
            return Some(reject_halt_to_strategize(
                session,
                h_content,
                "halt_rejected:deterministic_artifact_verifier",
                evidence,
                &marker,
                belief,
                eval_after,
                eval_modifier,
                true,
            ));
        }

        let mut qs = crate::cortical::halt_claims::quoted_signature_conflicts(
            executed_action,
            &session.local_evidence,
        );
        qs.dedup();
        if !qs.is_empty() {
            let msg = qs.join(" | ");
            self.log(format!(
                "\x1b[1;33m>> [CORTEX] HALT summary mismatch rejected (artifacts intact): {}\x1b[0m",
                msg
            ));
            let marker = format!(
                "\n[HALT_REJECTED_SUMMARY_MISMATCH] HALT text mismatch: {}. Rewrite the HALT text only to match READ_OK evidence. Do not modify or rewrite files.\n",
                msg
            );
            return Some(reject_halt_to_strategize(
                session,
                h_content,
                "halt_rejected:halt_summary_mismatch",
                evidence,
                &marker,
                belief,
                eval_after,
                eval_modifier,
                false,
            ));
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    async fn complete_verified_halt(
        &mut self,
        session: &EpistemicSession,
        h_id: Uuid,
        h_content: &str,
        executed_action: &str,
        evidence: &str,
        belief: f32,
        eval_modifier: f32,
        evidence_confidence: f32,
    ) -> CortexState {
        self.log(format!(
            "\x1b[1;36m>> [CORTEX TERMINAL] DAG node passed deterministic gates and model review. Confidence: {:.2}. Node complete.\x1b[0m",
            evidence_confidence
        ));
        let final_belief = belief.max(evidence_confidence).max(0.95);
        append_eval_journal(
            session.best_hypothesis_id,
            h_content,
            executed_action.chars().take(80).collect(),
            evidence,
            belief,
            final_belief,
            eval_modifier,
        );
        self.record_halt_episode_outcome(
            session,
            h_id,
            h_content,
            crate::episodic::EpisodeOutcome::Completed,
        )
        .await;
        CortexState::Complete { belief: final_belief, evidence: session.collect_evidence(h_id) }
    }

    #[allow(clippy::too_many_arguments)]
    async fn reject_verified_halt_report(
        &mut self,
        session: &mut EpistemicSession,
        h_id: Uuid,
        h_content: &str,
        evidence: &str,
        belief: f32,
        eval_after: f32,
        eval_modifier: f32,
        goal_satisfied: bool,
        model_review_passed: bool,
        deterministic_checks_passed: bool,
        evidence_confidence: f32,
        rationale: &str,
    ) -> CortexState {
        self.record_halt_episode_outcome(
            session,
            h_id,
            h_content,
            crate::episodic::EpisodeOutcome::HaltRejected,
        )
        .await;
        self.log(format!(
            "\x1b[1;33m>> [CORTEX] HALT rejected at mission level. goal_satisfied={} model_review_passed={} deterministic_checks_passed={} confidence={:.2}. Continuing.\x1b[0m",
            goal_satisfied, model_review_passed, deterministic_checks_passed, evidence_confidence
        ));
        let conf_note = if evidence_confidence < 0.75 {
            format!("confidence={:.2} < 0.75 required", evidence_confidence)
        } else {
            format!("confidence={:.2}", evidence_confidence)
        };
        let marker = format!(
            "\n[HALT_REJECTED] Mission verification failed (goal_satisfied={} model_review_passed={} deterministic_checks_passed={} {}): {}\n",
            goal_satisfied, model_review_passed, deterministic_checks_passed, conf_note, rationale
        );
        reject_halt_to_strategize(
            session,
            h_content,
            "halt_rejected:verify_outcome",
            evidence,
            &marker,
            belief,
            eval_after,
            eval_modifier,
            true,
        )
    }
}
fn has_unwritten_required_artifacts(session: &EpistemicSession) -> bool {
    !session.contract.read_only
        && session.contract.required_artifact_paths.iter().any(|a| {
            let marker_ok = format!("{} {}", crate::evidence_markers::tag::WRITE_OK, a.path);
            let accepted_ok =
                format!("{} {}", crate::evidence_markers::tag::WRITE_ACCEPTED, a.path);
            !crate::evidence_markers::has_artifact_write(&session.local_evidence, &a.path)
                && !session.local_evidence.contains(&marker_ok)
                && !session.local_evidence.contains(&accepted_ok)
        })
}

#[allow(clippy::too_many_arguments)]
fn reject_halt_to_strategize(
    session: &mut EpistemicSession,
    h_content: &str,
    journal_action: &str,
    evidence: &str,
    marker: &str,
    belief: f32,
    eval_after: f32,
    eval_modifier: f32,
    forget_halt: bool,
) -> CortexState {
    if let Some(pos) = session.local_evidence.rfind(evidence) {
        session.local_evidence.replace_range(pos..pos + evidence.len(), "");
    }
    if !marker.is_empty() {
        session.local_evidence.push_str(marker);
    }
    if forget_halt {
        session.forget_last_halt();
    }
    append_eval_journal(
        session.best_hypothesis_id,
        h_content,
        journal_action.into(),
        evidence,
        belief,
        eval_after,
        eval_modifier,
    );
    CortexState::Strategize
}

fn sanitize_halt_history(local_evidence: &str) -> String {
    let mut kept = Vec::new();
    let mut in_halt = false;
    for line in local_evidence.lines() {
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
}

fn build_halt_verification_evidence(
    session: &EpistemicSession,
    executed_action: &str,
    evidence: &str,
) -> String {
    let sanitized_history = sanitize_halt_history(&session.local_evidence);
    let mut v = format!(
        "CURRENT-TURN PHYSICAL EVIDENCE:\n{}\n\n                         HISTORICAL TASK EVIDENCE (CONTEXT ONLY):\n{}",
        evidence, sanitized_history
    );
    let mut halt_summary_mismatch: Option<(String, String)> = None;
    for p in &session.contract.required_artifact_paths {
        if let Ok(body) = std::fs::read_to_string(&p.path) {
            if halt_summary_mismatch.is_none()
                && crate::cortical::halt_claims::is_report_artifact(&p.path)
            {
                if let Some(reason) =
                    crate::cortical::halt_claims::halt_root_cause_conflicts_with_artifact(
                        executed_action,
                        &body,
                    )
                {
                    halt_summary_mismatch = Some((p.path.clone(), reason));
                }
            }
            let body: String = body.chars().take(12_000).collect();
            v.push_str(&format!("\n\nARTIFACT CONTENT ({}):\n{}", p.path, body));
        }
    }
    let _ = halt_summary_mismatch;
    v
}

fn critique_claims_unresolved_work(critique: &str, read_only_with_artifact: bool) -> bool {
    if read_only_with_artifact {
        return false;
    }
    let masked = critique
        .to_ascii_lowercase()
        .replace("unverified areas", "")
        .replace("unverified area", "")
        .replace("unverified gaps", "")
        .replace("unverified gap", "");
    ["must verify", "not verified", "unverified", "cannot confirm", "unable to verify"]
        .iter()
        .any(|p| masked.contains(p))
}

#[cfg(test)]
mod evaluate_halt_tests {
    use super::critique_claims_unresolved_work;

    #[test]
    fn read_only_artifact_and_section_names_do_not_trip_eval_unresolved() {
        assert!(!critique_claims_unresolved_work("Covers unverified areas.", true));
        assert!(!critique_claims_unresolved_work("Summarizes unverified areas cleanly.", false));
        assert!(critique_claims_unresolved_work("Tests are still not verified.", false));
    }
}
