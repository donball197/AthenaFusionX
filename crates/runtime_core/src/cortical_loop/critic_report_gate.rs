use super::*;

impl CorticalLoop {
    pub(in crate::cortical_loop) fn report_content_consistency_gate(
        &self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
    ) -> Option<CortexState> {
        // REPORT_CONTENT_CONSISTENCY_GATE (Phase 3): before a report write_file
        // crosses the executor or critic bypass, verify its backticked symbol
        // claims against READ_OK/evidence. Prevents fabricated reports from
        // landing and passing WritePathAcquired.
        if let Some(AgentAction::WriteFile { path, content, .. }) = actions.first() {
            use crate::completion_engine::CompletionCondition as CC;
            use crate::cortical::halt_claims as hc;
            if hc::is_report_artifact(path) {
                let allow_obj = !session.contract.conditions.iter().any(|c| {
                    matches!(
                        c,
                        CC::ReadMarkerAcquired
                            | CC::ReadPathAcquired { .. }
                            | CC::ReadFullPathAcquired { .. }
                            | CC::ReadFunctionMarkerAcquired { .. }
                            | CC::SearchMarkerAcquired
                            | CC::SearchTermAcquired { .. }
                            | CC::SearchCheckedAcquired { .. }
                            | CC::SourceCodeEvidenceRequired
                            | CC::CommandMarkerAcquired
                            | CC::CommandExecutionVerified { .. }
                    )
                });
                if !allow_obj
                    && crate::completion_engine::requires_semantic_verification(
                        &session.contract.objective,
                    )
                    && content.trim().len() < 1200
                    && content.matches('`').count() < 2
                {
                    self.log(format!(
                        ">> [CONTENT CONSISTENCY GATE] Rejecting contentless report stub `{}`: cites no backticked symbols or paths.",
                        path
                    ));
                    session.last_critic_rejected_actions = Some(
                        actions
                            .iter()
                            .map(crate::cortical::action_identity::action_key)
                            .collect::<Vec<_>>(),
                    );
                    session.last_critic_rejected_at_evidence_len =
                        Some(session.local_evidence.len());
                    session.local_evidence.push_str(&format!(
                        "\n[CRITIC_VETO] CONTENT CONSISTENCY GATE: report `{}` cites no backticked source symbols, file paths, or commands (appears to be a restated objective stub). Gather source evidence first and write a full grounded report naming observed symbols/paths in backticks. [CRITIC_VETO_ACTION] Do not repeat the stub.\n",
                        path
                    ));
                    return Some(CortexState::Strategize);
                }
                let bad = hc::write_report_unverified_with_suggestions(
                    path,
                    content,
                    &session.local_evidence,
                    &session.contract.objective,
                    allow_obj,
                );
                if !bad.is_empty() {
                    let names = bad
                        .iter()
                        .map(|(n, h)| match h {
                            Some(s) => format!("`{}` (did you mean `{}`?)", n, s),
                            None => format!("`{}`", n),
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    let all_typos = bad.iter().all(|(_, h)| h.is_some());
                    let guidance = if all_typos {
                        "Fix the symbol typo(s) using the exact verified identifier(s) shown above (already in READ_OK/evidence) and re-emit the write; do not re-read already-read files."
                    } else {
                        "Read the defining source file(s) with read_file/search_code before citing them, or remove unverified claims."
                    };
                    self.log(format!(
                        ">> [CONTENT CONSISTENCY GATE] Rejecting report `{}`: unverified symbol(s) {}",
                        path, names
                    ));
                    session.last_critic_rejected_actions = Some(
                        actions
                            .iter()
                            .map(crate::cortical::action_identity::action_key)
                            .collect::<Vec<_>>(),
                    );
                    session.last_critic_rejected_at_evidence_len =
                        Some(session.local_evidence.len());
                    session.local_evidence.push_str(&format!(
                        "\n[CRITIC_VETO] CONTENT CONSISTENCY GATE: report `{}` cites symbol(s) never seen in READ_OK/evidence: {}. {} [CRITIC_VETO_ACTION] Do not repeat the fabricated write.\n",
                        path, names, guidance
                    ));
                    return Some(CortexState::Strategize);
                }
                let absent = crate::cortical::halt_claims::write_report_unsupported_absences(
                    path,
                    content,
                    &session.local_evidence,
                );
                if !absent.is_empty() {
                    let names =
                        absent.iter().map(|n| format!("`{}`", n)).collect::<Vec<_>>().join(", ");
                    self.log(format!(
                        ">> [CONTENT CONSISTENCY GATE] Rejecting report `{}`: unsupported absence claim(s) {}",
                        path, names
                    ));
                    session.last_critic_rejected_actions = Some(
                        actions
                            .iter()
                            .map(crate::cortical::action_identity::action_key)
                            .collect::<Vec<_>>(),
                    );
                    session.last_critic_rejected_at_evidence_len =
                        Some(session.local_evidence.len());
                    session.local_evidence.push_str(&format!(
                        "\n[CRITIC_VETO] CONTENT CONSISTENCY GATE: report `{}` claims {} do not exist, but no search_code was ever run for them. Run search_code for each name before asserting absence, or remove the claim. [CRITIC_VETO_ACTION] Do not repeat the unsupported claim.\n",
                        path, names
                    ));
                    return Some(CortexState::Strategize);
                }
                let mut conflicts = crate::cortical::halt_claims::write_report_claim_conflicts(
                    path,
                    content,
                    &session.local_evidence,
                );
                let ol = session.contract.objective.to_ascii_lowercase();
                if !ol.contains("root cause") && !ol.contains("defect") && !ol.contains("bug") {
                    conflicts.retain(|c| !c.starts_with("root-cause symbol "));
                }
                if !conflicts.is_empty() {
                    let msg = conflicts.join(" | ");
                    self.log(format!(
                        ">> [CONTENT CONSISTENCY GATE] Rejecting report `{}`: claim conflicts with evidence: {}",
                        path, msg
                    ));
                    session.last_critic_rejected_actions = Some(
                        actions
                            .iter()
                            .map(crate::cortical::action_identity::action_key)
                            .collect::<Vec<_>>(),
                    );
                    session.last_critic_rejected_at_evidence_len =
                        Some(session.local_evidence.len());
                    session.local_evidence.push_str(&format!(
                        "\n[CRITIC_VETO] CONTENT CONSISTENCY GATE: report `{}` conflicts with source evidence: {}. Keep your current defect if it is genuinely evidenced in the source — cite and preserve existing passing tests listed above instead of switching to a different defect. Only abandon the defect (or report NO_DEFECT) if a test or source line directly disproves it. [CRITIC_VETO_ACTION] Do not repeat the conflicting claim.\n",
                        path, msg
                    ));
                    return Some(CortexState::Strategize);
                }
            }
        }

        None
    }
}
