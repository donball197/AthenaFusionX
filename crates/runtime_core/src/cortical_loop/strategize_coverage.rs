use crate::cognition::epistemic_session::EpistemicSession;
use crate::cortical_loop::CorticalLoop;

impl CorticalLoop {
    /// Strategy overrides that force outstanding coverage gaps to be read.
    pub(super) fn apply_coverage_overrides<G: std::fmt::Display + Copy>(
        &self,
        session: &EpistemicSession,
        active_strategy: &mut String,
        coverage_gap: Option<(G, G)>,
        pytest_inspect_pending: bool,
        pytest_failure_unresolved: bool,
        reread_stuck: bool,
    ) {
        // COVERAGE GAP ESCAPE: when a gap exists and the strategy is locked
        // to surgical_edit, temporarily allow a read_file_chunk of the gap
        // range so the strategist can close the recon gap before continuing
        // repair. Only fires if the gap hasn't been addressed.
        if !pytest_inspect_pending && !pytest_failure_unresolved {
            if let Some((gap_s, gap_e)) = coverage_gap {
                let gap_target =
                    session.coverage.current_path().map(|p| p.to_string()).unwrap_or_default();
                let is_write_deliverable = session
                    .contract
                    .required_artifact_paths
                    .iter()
                    .any(|a| crate::evidence_paths::paths_equivalent(&a.path, &gap_target));
                if active_strategy.starts_with("surgical_edit")
                    && !gap_target.is_empty()
                    && !is_write_deliverable
                {
                    let already_got_gap = session.local_evidence.contains(&format!(
                        "[READ_CHUNK_OK] File: {} | Lines {}-",
                        gap_target, gap_s
                    ));
                    if !already_got_gap {
                        *active_strategy = format!("read_file_chunk:{}", gap_target);
                        self.log(format!(
                            "\x1b[1;33m>> [COVERAGE GAP ESCAPE]\x1b[0m Gap {}-{} of {}; overriding surgical lock to read gap range first.",
                            gap_s, gap_e, gap_target
                        ));
                    }
                }
            }
        }

        // A pinned `read_file:<path>` strategy narrows the strategist's native tool set to
        // read_file only, so a COVERAGE MANDATE that demands read_file_chunk cannot be
        // followed. While a gap is outstanding, pin the chunked read instead.
        let gap_for_active_path = active_strategy
            .strip_prefix("read_file:")
            .zip(session.coverage.current_path())
            .is_some_and(|(p, cur)| crate::evidence_paths::paths_equivalent(p.trim(), cur));
        if coverage_gap.is_some() && gap_for_active_path && !reread_stuck {
            *active_strategy = active_strategy.replacen("read_file:", "read_file_chunk:", 1);
        }
    }
}
