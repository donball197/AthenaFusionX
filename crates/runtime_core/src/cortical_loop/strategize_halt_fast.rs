use super::*;

impl CorticalLoop {
    /// Synthesize a halt summary when conformance already passed.
    pub(super) fn conformance_halt_fast_path(
        &mut self,
        session: &mut EpistemicSession,
        proposal_strategy: &str,
        active_strategy: &str,
        unwritten_targets: &[String],
    ) -> Option<String> {
        let clean_ev_for_halt = strip_read_bodies_for_markers(&session.local_evidence);
        let conformance_passed_for_halt =
            clean_ev_for_halt.rfind("[CONFORMANCE_PASSED]").is_some_and(|p| {
                clean_ev_for_halt
                    .rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                    .is_none_or(|f| p > f)
                    && [
                        crate::evidence_markers::tag::WRITE_OK,
                        crate::evidence_markers::tag::PATCH_FUNCTION_OK,
                        crate::evidence_markers::tag::DIFF_PATCH_OK,
                        crate::evidence_markers::tag::REPLACE_LINES_OK,
                    ]
                    .iter()
                    .filter_map(|m| clean_ev_for_halt.rfind(m))
                    .max()
                    .is_none_or(|w| p > w)
            });
        if proposal_strategy == "halt"
            && !session.contract.read_only
            && unwritten_targets.is_empty()
            && conformance_passed_for_halt
            && !halt_rejected_since_last_write(&session.local_evidence)
        {
            let digest = auto_halt_report_gate_pass(&session.local_evidence);
            let ran_pytest = clean_ev_for_halt.contains("[PYTEST_PASSED]")
                || clean_ev_for_halt.contains("[PYTHON_TEST_PASSED]");
            let check_kind = if ran_pytest {
                "pytest conformance checks"
            } else {
                "deliverable conformance checks"
            };
            let artifacts = session
                .contract
                .required_artifact_paths
                .iter()
                .map(|a| format!("`{}`", a.path))
                .collect::<Vec<_>>()
                .join(", ");
            let summary = if artifacts.is_empty() {
                format!(
                    "All required artifacts were written, verified against independent requirements, and passed {}.\n\n[VERIFIED COMPLETION DIGEST]\n{}",
                    check_kind, digest
                )
            } else {
                format!(
                    "Required artifact(s) {} were written, verified against independent requirements, and passed {}.\n\n[VERIFIED COMPLETION DIGEST]\n{}",
                    artifacts, check_kind, digest
                )
            };
            self.log(format!(
                "\x1b[1;35m>> [HALT FAST-PATH]\x1b[0m Conformance passed cleanly on `{}`; synthesizing `halt` directly ({} chars).",
                active_strategy,
                summary.len()
            ));
            Some(summary)
        } else {
            None
        }
    }
}
