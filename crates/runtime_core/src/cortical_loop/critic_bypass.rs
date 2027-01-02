//! Deterministic LLM-critic bypass rules.
//! Order is precedence.

use super::*;

/// Returns the log line of the first matching rule.
#[allow(clippy::ptr_arg)]
pub(super) fn deterministic_bypass(
    session: &EpistemicSession,
    actions: &Vec<AgentAction>,
) -> Option<&'static str> {
    // 1. AdvancesContract
    let semantic_report_write = actions.iter().any(|a| match a {
        AgentAction::WriteFile { path, .. } => {
            crate::cortical::halt_claims::is_report_artifact(path)
                && crate::completion_engine::requires_semantic_verification(
                    &session.contract.objective,
                )
        }
        _ => false,
    });

    let retry_after_reject = actions.iter().any(|a| match a {
        AgentAction::DiffPatch { path, .. } | AgentAction::ReplaceLines { path, .. } => {
            path_patch_reject_streak(&session.local_evidence, path) >= 2
        }
        _ => false,
    });

    let json_write = actions.iter().any(|a| {
        matches!(a, AgentAction::WriteFile { path, content, .. }
            if path.ends_with(".json")
                && !is_grounded_first_write(path, content, &session.contract.objective))
    });

    if !semantic_report_write
        && !json_write
        && !retry_after_reject
        && crate::contract_status::proposal_advances_contract(
            actions,
            &session.contract,
            &session.local_evidence,
        )
    {
        return Some(
            "\x1b[1;36m>> [CRITIC BYPASS] Proposal advances contract deterministically; LLM critic skipped.\x1b[0m",
        );
    }

    // 2. PostWriteVerificationRead
    // A read_file on a required artifact that has already been written
    // ([WRITE_OK]) but not yet read back ([READ_OK]) is mandatory.
    // The artifact exists, the action is non-destructive, and executing
    // it satisfies ReadPathAcquired.
    //
    // The critic has been observed to misread stale strategist reasoning
    // as a write attempt and anchor on PATH_NOT_FOUND events that pre-date
    // a successful WRITE_OK.
    //
    // Confirmed blocker of plan 40cfaaba (2026-11-12): turns 33-60
    // exhausted on exactly this veto loop.
    let verification_read = actions.iter().any(|a| {
        if let AgentAction::ReadFile { _thought_process: None, path, .. } = a {
            session.contract.required_artifact_paths.iter().any(|art| {
                crate::evidence_paths::paths_equivalent(&art.path, path)
                    && verification_read_pending(&session.local_evidence, &art.path)
            })
        } else {
            false
        }
    });

    if verification_read {
        return Some(
            "\x1b[1;36m>> [CRITIC BYPASS] Post-write verification read of required artifact; LLM critic skipped.\x1b[0m",
        );
    }

    // 3. PreWriteSourceRefRead
    // Mandatory pre-write source inspection.
    if CorticalLoop::should_bypass_source_ref_read(session, actions) {
        return Some(
            "\x1b[1;36m>> [CRITIC BYPASS] Pre-write source_ref read; LLM critic skipped.\x1b[0m",
        );
    }

    // 4. VetoMandatedReconPivot
    // A deterministic recon pivot required by an earlier critic veto.
    if CorticalLoop::should_bypass_veto_pivot_recon(actions, session) {
        return Some(
            "\x1b[1;36m>> [CRITIC BYPASS] Veto-mandated recon pivot; LLM critic skipped.\x1b[0m",
        );
    }

    // 5. PostFailureCodeRepair
    // Once a non-report source or test file was written/patched and a
    // subsequent verification run or write conformance check failed,
    // blocking follow-up edits via the LLM critic deadlocks the repair
    // cycle. Anti-loop and AST/patch guards already ran above; execute
    // so verification can re-run against the updated file.
    if !session.contract.read_only && !actions.is_empty() {
        let post_failure_repair = actions.iter().all(|a| match a {
            AgentAction::WriteFile { _thought_process: None, path, .. }
            | AgentAction::ReplaceLines { _thought_process: None, path, .. }
            | AgentAction::PatchFunction { _thought_process: None, path, .. }
            | AgentAction::DiffPatch { _thought_process: None, path, .. } => {
                !crate::cortical::halt_claims::is_report_artifact(path)
                    && (post_failure_code_repair_pending(&session.local_evidence, path)
                        || (!retry_after_reject
                            && crate::cortical::recovery::patch_phase_forced_for_path(
                                &session.local_evidence,
                                path,
                            )
                            && read_is_fresh(&session.local_evidence, path)))
            }
            _ => false,
        });

        if post_failure_repair {
            return Some(
                "\x1b[1;36m>> [CRITIC BYPASS] Post-failure source/test repair; LLM critic skipped.\x1b[0m",
            );
        }
    }

    // 6. PostFailureDiagnosticInspection
    // Decision logic remains in the existing deterministic helper.
    if CorticalLoop::post_failure_conformance_diagnostic_inspection(session, actions) {
        return Some(
            "\x1b[1;36m>> [CRITIC BYPASS] Post-failure conformance diagnostic inspection; LLM critic skipped.\x1b[0m",
        );
    }

    // 7. WritePhaseCitationLookup
    if is_write_phase_citation_lookup(session, actions) {
        return Some(
            "\x1b[1;36m>> [CRITIC BYPASS] Write-phase citation lookup; LLM critic skipped.\x1b[0m",
        );
    }

    // 8. StuckForcedReread
    // When `[STUCK_FORCED_REREAD]` mandates reading a stale conformance path,
    // letting the LLM critic run causes CRITICAL RULE 5 [ANTI-REDUNDANT-READ]
    // to veto the forced re-read and deadlock the node.
    if is_stuck_forced_reread(&session.local_evidence, actions) {
        return Some(
            "\x1b[1;36m>> [CRITIC BYPASS] Stuck-recovery forced re-read; LLM critic skipped.\x1b[0m",
        );
    }

    None
}

fn is_stuck_forced_reread(local_evidence: &str, actions: &[AgentAction]) -> bool {
    if actions.len() != 1 {
        return false;
    }
    let Some(forced_target) =
        crate::cortical_loop::strategize::stuck_forced_reread_target_in_evidence(local_evidence)
    else {
        return false;
    };
    match &actions[0] {
        AgentAction::ReadFile { path, .. } | AgentAction::ReadFileChunk { path, .. } => {
            crate::evidence_paths::paths_equivalent(&forced_target, path)
        }
        _ => false,
    }
}

fn line_mentions_path(line: &str, path: &str) -> bool {
    line.split(|c: char| c.is_whitespace() || matches!(c, '`' | '\'' | '"' | ':' | ','))
        .any(|tok| !tok.is_empty() && crate::evidence_paths::paths_equivalent(tok, path))
}

fn path_patch_reject_streak(evidence: &str, path: &str) -> usize {
    let clean = crate::cortical::util::strip_read_bodies_for_markers(evidence);
    let mut streak = 0usize;
    for line in clean.lines() {
        let t = line.trim_start();
        if (t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_REJECTED)
            || t.starts_with(crate::evidence_markers::tag::REPLACE_LINES_REJECTED))
            && line_mentions_path(t, path)
        {
            streak += 1;
        } else if (t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK)
            || t.starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK)
            || t.starts_with(crate::evidence_markers::tag::WRITE_OK)
            || t.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
            || t.starts_with(crate::evidence_markers::tag::READ_OK)
            || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK))
            && line_mentions_path(t, path)
        {
            streak = 0;
        }
    }
    streak
}

#[cfg(test)]
mod retry_streak_tests {
    use super::path_patch_reject_streak;

    #[test]
    fn reject_streak_is_path_and_epoch_scoped() {
        let ev = "[DIFF_PATCH_REJECTED] a.toml NOT applied\n[DIFF_PATCH_OK] Applied changes to a.toml\n[DIFF_PATCH_REJECTED] b.json NOT applied\n";
        assert_eq!(path_patch_reject_streak(ev, "a.toml"), 0);
        assert_eq!(path_patch_reject_streak(ev, "b.json"), 1);
        let ev2 = format!("{}[DIFF_PATCH_REJECTED] b.json\n", ev);
        assert_eq!(path_patch_reject_streak(&ev2, "b.json"), 2);
    }
}

/// First creation of a file whose content the objective quotes verbatim.
fn is_grounded_first_write(path: &str, content: &str, objective: &str) -> bool {
    let body = content.trim();
    body.len() >= 4
        && matches!(std::path::Path::new(path).try_exists(), Ok(false))
        && objective.contains(body)
}

#[cfg(test)]
mod json_first_write_tests {
    use super::is_grounded_first_write as ok;

    #[test]
    fn json_first_write() {
        let obj = r#"create config.json containing {"retries": 3}."#;
        let p = std::env::temp_dir().join(format!("gfw_{}.json", std::process::id()));
        let p = p.to_str().unwrap();
        let _ = std::fs::remove_file(p);
        assert!(ok(p, r#"{"retries": 3}"#, obj));
        assert!(!ok(p, r#"{"retries": 5}"#, obj));
        assert!(!ok(p, "[1,2,3]", obj));
        std::fs::write(p, "x").unwrap();
        assert!(!ok(p, r#"{"retries": 3}"#, obj));
        std::fs::remove_file(p).unwrap();
    }
}

#[cfg(test)]
mod stuck_forced_reread_bypass_tests {
    use super::is_stuck_forced_reread;
    use crate::agent_protocol::AgentAction;

    fn read_action(path: &str) -> Vec<AgentAction> {
        vec![AgentAction::ReadFile {
            path: path.to_string(),
            _thought_process: None,
            reasoning: String::new(),
        }]
    }

    #[test]
    fn bypasses_forced_reread_until_read_ok_arrives() {
        let ev = "[READ_OK] tmp/stress/a3/test_slugify.py
                  [STUCK_FORCED_REREAD] Stuck during conformance repair. The next action MUST be read_file:tmp/stress/a3/test_slugify.py to see the current file state.
";
        assert!(is_stuck_forced_reread(ev, &read_action("./tmp/stress/a3/test_slugify.py")));
        assert!(!is_stuck_forced_reread(ev, &read_action("tmp/stress/a3/other.py")));

        let after = format!(
            "{ev}[READ_OK] tmp/stress/a3/test_slugify.py
"
        );
        assert!(!is_stuck_forced_reread(&after, &read_action("tmp/stress/a3/test_slugify.py")));
    }
}
