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

    let retry_after_reject = actions.iter().any(|a| matches!(
        a,
        AgentAction::DiffPatch { .. } | AgentAction::ReplaceLines { .. }
    )) && session.local_evidence.lines().any(|l| {
        let t = l.trim_start();
        t.starts_with("[DIFF_PATCH_REJECTED]")
            || t.starts_with("[REPLACE_LINES_REJECTED]")
    });

    if !semantic_report_write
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
        if let AgentAction::ReadFile {
            _thought_process: None,
            path,
            ..
        } = a
        {
            session.contract.required_artifact_paths.iter().any(|art| {
                crate::evidence_paths::paths_equivalent(&art.path, path)
                    && verification_read_pending(
                        &session.local_evidence,
                        &art.path,
                    )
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
            AgentAction::WriteFile {
                _thought_process: None,
                path,
                ..
            }
            | AgentAction::ReplaceLines {
                _thought_process: None,
                path,
                ..
            }
            | AgentAction::PatchFunction {
                _thought_process: None,
                path,
                ..
            }
            | AgentAction::DiffPatch {
                _thought_process: None,
                path,
                ..
            } => {
                !crate::cortical::halt_claims::is_report_artifact(path)
                    && post_failure_code_repair_pending(
                        &session.local_evidence,
                        path,
                    )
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
    if CorticalLoop::post_failure_conformance_diagnostic_inspection(
        session,
        actions,
    ) {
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

    None
}
