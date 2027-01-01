use super::strip_read_bodies_for_markers;

/// True when the most recent halt-report rejection is newer than the most recent
/// successful physical evidence (a `[..._OK]` marker). The strategist has been told
/// its report lacks findings and has gathered nothing since.
/// True when any rejection marker appears after the most recent
/// `[WRITE_OK]`. Covers both rejection stages:
///   * `[CRITIC_VETO]` -- the Adversarial Critic rejected the artifact
///     content (before dispatch).
///   * `[HALT_REJECTED]` -- the mission verifier rejected the halt
///     (after dispatch). This is the marker that actually appeared in
///     the run where the loop relied on LLM variance to break out.
///
/// Distinct from `halt_rejected_since_last_evidence`, which only tracks
/// `[HALT_REJECTED_REPORT]` (report-shape rejections) and is used by the
/// mutation-halt branch to defer to the strategist after a thin report.
pub(in crate::cortical_loop) fn critic_veto_demands_halt(evidence: &str) -> bool {
    let clean = strip_read_bodies_for_markers(evidence);
    let Some(pos) = clean.rfind(crate::evidence_markers::tag::CRITIC_VETO) else {
        return false;
    };
    let tail = clean[pos..].to_ascii_lowercase();
    tail.contains("anti-redundant-read")
        || tail.contains("proceed directly to halt")
        || tail.contains("next action is `halt`")
        || tail.contains("next action is to halt")
}

pub(crate) fn critic_vetoed_halt_reasoning_only(evidence: &str) -> bool {
    let f = crate::evidence_ledger::EvidenceLedger::from_evidence(evidence).facts(None);
    match (f.last_standard_mutation, f.last_critic_veto) {
        (Some(w), Some(v)) => v > w && f.last_critic_veto_halt_only,
        _ => false,
    }
}

pub(in crate::cortical_loop) fn artifact_vetoed_after_last_write(evidence: &str) -> bool {
    crate::evidence_ledger::EvidenceLedger::from_evidence(evidence)
        .facts(None)
        .rejected_after_last_write
}

/// True while the artifact has been written fewer than 3 times, bounding
/// the critic-driven rewrite loop.
pub(in crate::cortical_loop) fn artifact_rewrite_available(evidence: &str, target: &str) -> bool {
    crate::evidence_ledger::EvidenceLedger::from_evidence(evidence)
        .facts(Some(target))
        .rewrite_available
}

pub(in crate::cortical_loop) fn rejection_requests_more_evidence(evidence: &str) -> bool {
    let clean = strip_read_bodies_for_markers(evidence);
    let mut last_rejection: Option<&str> = None;
    for line in clean.lines() {
        let t = line.trim_start();
        let is_progress = [
            crate::evidence_markers::tag::READ_OK,
            crate::evidence_markers::tag::READ_CHUNK_OK,
            crate::evidence_markers::tag::READ_FUNCTION_OK,
            crate::evidence_markers::tag::SEARCH_CODE_OK,
            crate::evidence_markers::tag::SEARCH_CHECKED_OK,
            crate::evidence_markers::tag::CMD_OK,
            crate::evidence_markers::tag::WRITE_OK,
        ]
        .iter()
        .any(|m| t.starts_with(m));
        if is_progress {
            last_rejection = None;
        } else if t.starts_with(crate::evidence_markers::tag::HALT_REJECTED_PREFIX)
            || t.starts_with(crate::evidence_markers::tag::CRITIC_VETO)
        {
            last_rejection = Some(t);
        }
    }
    let Some(last) = last_rejection else {
        return false;
    };
    let lower = last.to_ascii_lowercase();
    [
        "must be inspected",
        "must be read",
        "have been physically read",
        "not been physically read",
        "missing search",
        "missing read",
        "no read_ok",
        "no [read_ok]",
        "from [read_ok]",
        "prior [read_ok]",
        "propose `read_file`",
        "read_file` actions",
        "files must be",
    ]
    .iter()
    .any(|p| lower.contains(p))
}

pub(in crate::cortical_loop) fn should_reforce_halt_after_rejection(evidence: &str, read_only: bool) -> bool {
    if rejection_requests_more_evidence(evidence) {
        return false;
    }
    let Some(last) = evidence.lines().rev().find(|l| {
        let t = l.trim_start();
        t.starts_with(crate::evidence_markers::tag::HALT_REJECTED_REPORT)
            || t.starts_with(crate::evidence_markers::tag::HALT_REJECTED_SYMBOLS)
            || t.starts_with(crate::evidence_markers::tag::HALT_REJECTED)
    }) else {
        return false;
    };
    let t = last.trim_start();
    if t.starts_with(crate::evidence_markers::tag::HALT_REJECTED) {
        return read_only && !t.to_ascii_lowercase().contains("missing search");
    }
    t.contains("cited at lines")
        || t.contains("no verified source identifiers")
        || t.contains("meta-summary claims")
        || t.contains("appears truncated")
        || t.contains("symbols not found")
}

/// Count consecutive `[HALT_REJECTED_REPORT]` entries since the last new
/// evidence marker. Used to decide when to re-force halt despite rejections.
pub(in crate::cortical_loop) fn halt_rejection_count(evidence: &str) -> usize {
    let clean = strip_read_bodies_for_markers(evidence);
    let mut count = 0;
    let mut saw_evidence_since = false;
    for line in clean.lines() {
        let t = line.trim_start();
        if crate::evidence_markers::starts_with_any(
            t,
            &[
                crate::evidence_markers::tag::READ_OK,
                crate::evidence_markers::tag::READ_CHUNK_OK,
                crate::evidence_markers::tag::SEARCH_CODE_OK,
                crate::evidence_markers::tag::CMD_OK,
                crate::evidence_markers::tag::WRITE_OK,
                crate::evidence_markers::tag::PATCH_FUNCTION_OK,
            ],
        ) {
            saw_evidence_since = true;
            count = 0;
        } else if t.starts_with(crate::evidence_markers::tag::HALT_REJECTED_PREFIX)
            && !saw_evidence_since
        {
            count += 1;
        } else if t.starts_with(crate::evidence_markers::tag::HALT_REJECTED_PREFIX) {
            // New evidence arrived since last rejection; reset
            count = 1;
            saw_evidence_since = false;
        }
    }
    count
}

pub(in crate::cortical_loop) fn halt_rejected_since_last_evidence(evidence: &str) -> bool {
    let mut last_reject: Option<usize> = None;
    let mut last_ok: Option<usize> = None;
    for (i, l) in evidence.lines().enumerate() {
        let t = l.trim_start();
        if t.starts_with(crate::evidence_markers::tag::HALT_REJECTED_PREFIX) {
            last_reject = Some(i);
        } else if t
            .strip_prefix('[')
            .and_then(|r| r.split(']').next())
            .map(|m| m.ends_with("_OK"))
            .unwrap_or(false)
        {
            last_ok = Some(i);
        }
    }
    match (last_reject, last_ok) {
        (Some(r), Some(o)) => r > o,
        (Some(_), None) => true,
        _ => false,
    }
}

/// True when a halt rejection or critic veto is newer than the last mutation
/// marker. Used only by the mutation-complete branch: the cortex must rewrite
/// the artifact (and may run recon first) before halt is forced again.
pub(in crate::cortical_loop) fn halt_rejected_since_last_write(evidence: &str) -> bool {
    let cleaned = strip_read_bodies_for_markers(evidence);
    let mut last_reject: Option<usize> = None;
    let mut last_write: Option<usize> = None;
    let mut pending_verifies: Vec<(usize, String)> = Vec::new();
    let mut read_ok_lines: Vec<(usize, String)> = Vec::new();
    for (i, l) in cleaned.lines().enumerate() {
        let t = l.trim_start();
        let lower = t.to_ascii_lowercase();
        let halt_text_only_mismatch = t
            .starts_with(crate::evidence_markers::tag::HALT_REJECTED_SUMMARY_MISMATCH)
            && (lower.contains("rewrite the halt text")
                || lower.contains("do not modify files")
                || lower.contains("do not modify or rewrite files"));
        if !halt_text_only_mismatch
            && (t.starts_with(crate::evidence_markers::tag::HALT_REJECTED_PREFIX)
                || t.starts_with(crate::evidence_markers::tag::CRITIC_VETO))
        {
            last_reject = Some(i);
        } else if crate::evidence_markers::starts_with_any(
            t,
            &crate::evidence_markers::MUTATION_TAGS,
        ) {
            last_write = Some(i);
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::VERIFY_READ_PENDING)
        {
            let path = rest.trim().to_string();
            if !path.is_empty() {
                pending_verifies.push((i, path));
            }
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::READ_OK) {
            let path = rest.trim().to_string();
            if !path.is_empty() {
                read_ok_lines.push((i, path));
            }
        }
    }
    match (last_reject, last_write) {
        (Some(r), Some(w)) if r > w => {
            if pending_verifies.iter().any(|(p_idx, p_path)| {
                *p_idx >= w
                    && *p_idx < r
                    && read_ok_lines
                        .iter()
                        .any(|(ro_idx, ro_path)| *ro_idx > r && ro_path == p_path)
            }) {
                return false;
            }
            true
        }
        (Some(_), Some(_)) => false,
        (Some(_), None) => true,
        _ => false,
    }
}
