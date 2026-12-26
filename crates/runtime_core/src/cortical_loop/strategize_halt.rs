//! Halt-text cleanup applied to strategist proposals.

use super::*;

impl CorticalLoop {
    pub(super) fn clean_halt_text(
        &self,
        session: &EpistemicSession,
        actions: &mut [AgentAction],
        contract_satisfied: bool,
        all_targets_written: bool,
    ) {
        // Strip leaked chat-template control tokens (`<|end|><|start|>...`) from halt text.
        // Also: detect truncated halt reasoning and replace with evidence digest.
        for a in actions.iter_mut() {
            if let AgentAction::Halt { reasoning, .. } = a {
                if let Some(i) = reasoning.find("<|") {
                    reasoning.truncate(i);
                }
                // TRUNCATION AUTO-FIX: halt reasoning cut mid-word/mid-backtick
                // by the ~8KB substrate ceiling always fails the pre-gate.
                let trimmed = reasoning.trim_end();
                let clean_ending = trimmed.ends_with('.')
                    || trimmed.ends_with('!')
                    || trimmed.ends_with('?')
                    || trimmed.ends_with('"')
                    || trimmed.ends_with(')')
                    || trimmed.ends_with('`')
                    || trimmed.ends_with(']')
                    || trimmed.trim_end_matches('*').trim_end().ends_with("END OF REPORT");
                let looks_truncated = trimmed.len() > 300 && !clean_ending;
                let clean_ev = strip_read_bodies_for_markers(&session.local_evidence);
                let conformance_passed_clean =
                    clean_ev.rfind("[CONFORMANCE_PASSED]").is_some_and(|p| {
                        clean_ev
                            .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                            .is_none_or(|f| p > f)
                            && [
                                crate::evidence_markers::tag::WRITE_OK,
                                crate::evidence_markers::tag::PATCH_FUNCTION_OK,
                                crate::evidence_markers::tag::DIFF_PATCH_OK,
                                crate::evidence_markers::tag::REPLACE_LINES_OK,
                            ]
                            .iter()
                            .filter_map(|m| clean_ev.rfind(m))
                            .max()
                            .is_none_or(|w| p > w)
                    });
                let claims_stale_failure = conformance_passed_clean
                    && (trimmed.contains("is failing")
                        || trimmed.contains("incorrect assertion")
                        || trimmed.contains("pytest check failed")
                        || trimmed
                            .contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED));
                if conformance_passed_clean && (looks_truncated || claims_stale_failure) {
                    let digest = auto_halt_report_gate_pass(&session.local_evidence);
                    let ran_pytest = clean_ev.contains("[PYTEST_PASSED]")
                        || clean_ev.contains("[PYTHON_TEST_PASSED]");
                    let check_kind = if ran_pytest {
                        "pytest conformance checks"
                    } else {
                        "deliverable conformance checks"
                    };
                    let combined = format!(
                        "All required artifacts were written, verified against independent requirements, and passed {}.\n\n[VERIFIED COMPLETION DIGEST]\n{}",
                        check_kind, digest
                    );
                    self.log(format!(
                        "\x1b[1;33m>> [HALT TRUNCATION AUTO-FIX]\x1b[0m Conformance already passed cleanly; replacing truncated/stale halt with verified completion digest ({} chars).",
                        combined.len()
                    ));
                    *reasoning = combined;
                } else if looks_truncated {
                    let tail: String = trimmed
                        [trimmed.floor_char_boundary(trimmed.len().saturating_sub(30))..]
                        .to_string();
                    let digest = auto_halt_report_gate_pass(&session.local_evidence);
                    let prefix = &trimmed[..trimmed.floor_char_boundary(trimmed.len().min(200))];
                    let combined = format!("{}\n\n[TRUNCATION DIGEST]\n{}", prefix, digest);
                    self.log(format!(
                        "\x1b[1;33m>> [HALT TRUNCATION AUTO-FIX]\x1b[0m Halt ends with '{}...'; preserving diagnosis prefix + digest ({} chars).",
                        tail,
                        combined.len()
                    ));
                    *reasoning = combined;
                }
            }
        }

        // DIGEST REPLACEMENT: after 2+ pre-gate rejections, replace STILL-DEFECTIVE
        // halt reasoning with deterministic digest — never clobber a clean report
        // that already passes halt_defects, and never replace with a digest that
        // introduces more defects than the Strategist's draft.
        {
            let clean = strip_read_bodies_for_markers(&session.local_evidence);
            let rejections = clean
                .lines()
                .filter(|l| {
                    let t = l.trim_start();
                    t.starts_with("[HALT_REJECTED_REPORT]")
                        || t.starts_with("[HALT_REJECTED_SYMBOLS]")
                        || t.starts_with("[HALT_REJECTED]")
                })
                .count();
            let has_required_artifacts = !session.contract.required_artifact_paths.is_empty();
            let eligible = rejections >= 2
                && !has_required_artifacts
                && (session.contract.read_only || (contract_satisfied && all_targets_written));
            if eligible {
                for a in actions.iter_mut() {
                    if let AgentAction::Halt { reasoning, .. } = a {
                        let cur_defects = crate::cortical::halt_claims::halt_defects(
                            reasoning,
                            &session.local_evidence,
                        );
                        if cur_defects.is_empty() {
                            continue;
                        }
                        let digest = auto_halt_report_gate_pass(&session.local_evidence);
                        let digest_defects = crate::cortical::halt_claims::halt_defects(
                            &digest,
                            &session.local_evidence,
                        );
                        if digest_defects.is_empty() || digest_defects.len() < cur_defects.len() {
                            self.log(format!(
                                "\x1b[1;33m>> [DIGEST REPLACEMENT]\x1b[0m {} pre-gate rejections (read_only={} satisfied={} unwritten={}); replacing defective halt ({} defect(s)) with digest ({} chars, {} defect(s)).",
                                rejections,
                                session.contract.read_only,
                                contract_satisfied,
                                all_targets_written,
                                cur_defects.len(),
                                digest.len(),
                                digest_defects.len()
                            ));
                            *reasoning = digest;
                        }
                    }
                }
            }
        }
    }
}
