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
        let ledger = crate::evidence_ledger::EvidenceLedger::from_evidence(&session.local_evidence);
        if proposal_strategy == "halt"
            && !session.contract.read_only
            && unwritten_targets.is_empty()
            && ledger.conformance_passed_clean()
            && !halt_rejected_since_last_write(&session.local_evidence)
        {
            let digest = auto_halt_report_gate_pass(&session.local_evidence);
            let ran_pytest = ledger.ran_pytest();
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
