use super::*;

/// A written artifact that still needs a verification read.
pub(super) fn auto_verify_path(session: &EpistemicSession) -> Option<String> {
    let obj_lower = session.contract.objective.to_ascii_lowercase();
    let verify_read_all = (obj_lower.contains("read_file")
        || obj_lower.contains("read both back")
        || obj_lower.contains("read both files")
        || obj_lower.contains("read the files")
        || obj_lower.contains("read it back")
        || obj_lower.contains("read back")
        || obj_lower.contains("read all"))
        && (obj_lower.contains("after writing")
            || obj_lower.contains("after modification")
            || obj_lower.contains("verify")
            || obj_lower.contains("exist on disk")
            || obj_lower.contains("confirm"));
    session.contract.required_artifact_paths.iter().map(|a| a.path.to_string()).find(|p| {
        let is_report = p.ends_with(".md") || p.ends_with(".txt");
        let contract_requires_read = session.contract.conditions.iter().any(|c| match c {
            crate::completion_engine::CompletionCondition::ReadPathAcquired { path }
            | crate::completion_engine::CompletionCondition::ReadFullPathAcquired { path } => {
                crate::evidence_paths::paths_equivalent(path, p)
            }
            _ => false,
        });
        if !is_report && !verify_read_all && !contract_requires_read {
            return false;
        }
        if !is_report && !crate::evidence_markers::has_artifact_write(&session.local_evidence, p) {
            return false;
        }
        // Look only at evidence AFTER the most recent write of
        // this path, so a rewrite triggers a fresh verification
        // read (the earlier READ_OK is now stale).
        let since_write_start = last_artifact_mutation_offset(&session.local_evidence, p);
        let since_write = &session.local_evidence[since_write_start..];
        !crate::evidence_markers::has_read_ok_for_path(since_write, p)
    })
}

/// Read loops have been vetoed since the last edit or failure.
pub(super) fn read_loop_vetoed_since_edit(session: &EpistemicSession) -> bool {
    let clean = strip_read_bodies_for_markers(&session.local_evidence);
    let lines: Vec<&str> = clean.lines().collect();
    let last_edit_or_fail = lines
        .iter()
        .rposition(|l| {
            let t = l.trim_start();
            t.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                || t.starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK)
                || t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK)
                || t.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
        })
        .unwrap_or(0);
    let read_vetoes = lines
        .iter()
        .skip(last_edit_or_fail)
        .filter(|l| {
            let t = l.trim_start();
            t.starts_with(crate::evidence_markers::tag::LOOP_VETO)
                && (t.contains("read_file_chunk:") || t.contains("read_file:"))
        })
        .count();
    let has_gap = session
        .coverage
        .largest_interior_gap()
        .or_else(|| session.coverage.largest_gap())
        .is_some();
    read_vetoes >= 2 || (read_vetoes >= 1 && !has_gap)
}

/// Target of a forced re-read that has not happened yet.
pub(crate) fn stuck_forced_reread_target_in_evidence(local_evidence: &str) -> Option<String> {
    let clean = strip_read_bodies_for_markers(local_evidence);
    clean.rfind(crate::evidence_markers::tag::STUCK_FORCED_REREAD).and_then(|pos| {
        let line = clean[pos..].lines().next().unwrap_or("");
        let target = line
            .split("read_file:")
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .map(|s| s.trim_end_matches('.').to_string());
        target.filter(|t| {
            let tail = &clean[pos..];
            !crate::evidence_markers::has_read_ok_for_path(tail, t)
        })
    })
}

/// Target of a forced re-read that has not happened yet.
pub(super) fn stuck_forced_reread_target(session: &EpistemicSession) -> Option<String> {
    stuck_forced_reread_target_in_evidence(&session.local_evidence)
}
