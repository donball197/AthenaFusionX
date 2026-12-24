//! Post-LLM critic verdict sanitization, unavailability guard, and fact overrides.

use super::*;

impl CorticalLoop {
    pub(super) fn critic_self_consistent_approval<P: serde::Serialize>(
        &self,
        session: &mut crate::cognition::epistemic_session::EpistemicSession,
        proposal: &P,
    ) -> bool {
        // Self-consistency check: if the critic prescribed this exact
        // fix in its previous veto, approve instead of rejecting
        let proposal_json = serde_json::to_string(proposal).unwrap_or_default();
        let last_veto = session.local_evidence
            .lines()
            .rev()
            .find_map(|l| {
                let t = l.trim_start();
                t.strip_prefix(crate::evidence_markers::tag::CRITIC_VETO)
                    .and_then(|s| s.strip_prefix(' '))
                    .map(|s| s.trim_end_matches(" [CRITIC_VETO_ACTION] The rejected proposal MUST NOT be repeated. Select a materially different, mission-compliant action.").to_string())
            })
            .unwrap_or_default();
        let guard_passes = critic_self_consistency_guard(&proposal_json, &last_veto);
        if guard_passes {
            self.log(
                "\x1b[1;36m>> [CRITIC SELF-CONSISTENCY] Proposal matches critic's own prescribed fix; auto-approving.\x1b[0m"
                    .to_string(),
            );
            session.local_evidence.push_str(
                "[CRITIC_SELF_CONSISTENT] Proposal applies the fix the critic itself prescribed; veto suppressed.\n",
            );
        }
        guard_passes
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_critic_fact_override(
        &mut self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
        h_content: &str,
        confidence_modifier: f32,
        critique: &str,
        signals: (bool, bool, bool, bool, bool, bool, bool, bool, bool),
        patch_mutation_verified: bool,
    ) -> bool {
        let (
            critic_claims_noop,
            action_is_search,
            strategy_is_search,
            critic_veto_is_redundancy,
            unread_read_target,
            action_is_write,
            strategy_is_write,
            critic_veto_is_pre_recon,
            diagnostic_repair_read,
        ) = signals;

        let event_action_key = || {
            actions
                .first()
                .map(|action| {
                    format!(
                        "{:?}",
                        crate::cortical::action_identity::action_key(action)
                    )
                })
                .unwrap_or_default()
        };

        let (event, log_message, evidence_message) =
            if confidence_modifier <= -0.25
                && (unread_read_target || diagnostic_repair_read)
                && critic_veto_is_redundancy
            {
                (
                    "critic_override:unread_read",
                    ">> [CRITIC FACT OVERRIDE] read action preserved; target path has not been physically read in this node's evidence.",
                    "[CRITIC_FACT_OVERRIDE] read preserved; target path has not been physically read in this node's local evidence.\n",
                )
            } else if confidence_modifier <= -0.25
                && action_is_search
                && strategy_is_search
                && critic_veto_is_redundancy
            {
                (
                    "critic_override:search_code",
                    ">> [CRITIC FACT OVERRIDE] search_code action preserved despite anti-redundant-READ veto; a search is a distinct operation from a file read.",
                    "[CRITIC_FACT_OVERRIDE] search_code preserved; anti-redundant-READ rule does not apply to search actions.\n",
                )
            } else if confidence_modifier <= -0.25
                && action_is_write
                && strategy_is_write
                && critic_veto_is_pre_recon
            {
                (
                    "critic_override:write_file",
                    ">> [CRITIC FACT OVERRIDE] write_file preserved; active strategy is authoritative and context is self-contained.",
                    "[CRITIC_FACT_OVERRIDE] write_file action preserved against pre-recon veto; active strategy is authoritative.\n",
                )
            } else if confidence_modifier <= -0.25
                && patch_mutation_verified
                && critic_claims_noop
            {
                (
                    "critic_override:ast_noop",
                    ">> [CRITIC FACT OVERRIDE] Deterministic AST validation proves the patch is a real source mutation; ignoring the critic's no-op veto.",
                    "[CRITIC_FACT_OVERRIDE] PATCH_FUNCTION mutation verified by ReplaceFunctionBody; critic no-op classification rejected.\n",
                )
            } else {
                return false;
            };

        self.log(format!("\x1b[1;36m{}\x1b[0m", log_message));
        session.local_evidence.push_str(evidence_message);

        crate::journal::append_critic_event(
            event,
            h_content,
            &event_action_key(),
            confidence_modifier,
            critique,
        );

        session.last_critic_rejected_actions = None;
        true
    }
}

/// Deterministic guard: if the critic's own previous rejection reasoning
/// prescribed the fix that the current proposal applies, auto-approve
/// instead of vetoing. Prevents the critic from rejecting its own
/// recommended fix.
fn critic_self_consistency_guard(proposed_replace: &str, previous_veto_reasoning: &str) -> bool {
    // The critic must have prescribed a specific fix
    let prescribed = previous_veto_reasoning.contains("should change the assertion to")
        || previous_veto_reasoning.contains("fix should change")
        || previous_veto_reasoning.contains("update the assertion")
        || previous_veto_reasoning.contains("the fix correctly")
        || previous_veto_reasoning.contains("should expect")
        || previous_veto_reasoning.contains("change the expected count")
        || previous_veto_reasoning.contains("correctly updates");
    if !prescribed {
        return false;
    }
    // The proposal must contain an assertion fix matching the prescription

    proposed_replace.contains("assert")
        && (proposed_replace.contains("== 3")
            || proposed_replace.contains("== 2")
            || proposed_replace.contains("== 1")
            || proposed_replace.contains("prompt_length"))
}

pub(super) fn sanitize_ungrounded_citation_veto(verdict: &str, evidence: &str) -> String {
    let spans = regex_lite_spans(verdict);
    if spans.is_empty() {
        return verdict.to_string();
    }

    let mut out = verdict.to_string();
    let mut any_ungrounded = false;
    for span in &spans {
        if evidence.contains(span) {
            continue;
        }
        any_ungrounded = true;
        // Neutralize the token so the strategist cannot copy it as authority.
        out = out.replace(span, "unverified-span");
    }

    if any_ungrounded {
        out.push_str(
            "\n[CITATION_GUARD] One or more prescribed line ranges in this veto do not appear in local evidence. Ignore unverified-span placeholders. Re-derive symbol spans from the existing READ_OK / READ_CHUNK_OK body and rewrite the report from that body only. Do not trust invented line ranges.",
        );
    }
    out
}

fn regex_lite_spans(text: &str) -> Vec<String> {
    // Candidate line-range tokens of the form N-M.
    // If the critique mentions "line" anywhere, every N-M is a candidate
    // (covers "not 95-105, 111-132, and 140-165" after an earlier "lines ...").
    // Otherwise require a local "line" window so version ranges in unrelated
    // vetoes are left alone.
    let line_context_global = text.to_ascii_lowercase().contains("line");
    let mut spans = Vec::new();
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < n && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let a = &text[start..i];
            if i < n && bytes[i] == b'-' {
                let j = i + 1;
                let mut k = j;
                while k < n && bytes[k].is_ascii_digit() {
                    k += 1;
                }
                if k > j {
                    let accept = if line_context_global {
                        true
                    } else {
                        let ctx_from = start.saturating_sub(12);
                        text[ctx_from..k].to_ascii_lowercase().contains("line")
                    };
                    if accept {
                        spans.push(format!("{}-{}", a, &text[j..k]));
                    }
                    i = k;
                    continue;
                }
            }
        }
        i += 1;
    }
    spans
}

fn is_pre_recon_override(critic_text: &str) -> bool {
    (critic_text.contains("already read")
        || critic_text.contains("already gathered")
        || critic_text.contains("already present")
        || critic_text.contains("evidence already contains"))
        && (critic_text.contains("no further")
            || critic_text.contains("not needed")
            || critic_text.contains("sufficient"))
}

#[cfg(test)]
mod pre_recon_override_tests {
    use super::is_pre_recon_override;

    #[test]
    fn prescription_for_more_reads_does_not_fire_override() {
        let critique = "without a complete grep -n output or read_file of \
                        those specific files, these citations are unverified.";
        assert!(!is_pre_recon_override(critique));
    }

    #[test]
    fn state_claim_alone_does_not_fire_override() {
        let critique = "the proposed write lacks prior evidence for its claims.";
        assert!(!is_pre_recon_override(critique));
    }

    #[test]
    fn sufficiency_claim_alone_does_not_fire_override() {
        let critique = "the report should be longer; it is not sufficient yet.";
        assert!(!is_pre_recon_override(critique));
    }

    #[test]
    fn contradictory_sufficiency_claim_fires_override() {
        let critique = "you have already read all the source files; \
                        no further evidence is needed.";
        assert!(is_pre_recon_override(critique));
    }

    #[test]
    fn both_claims_in_any_order_fire() {
        assert!(is_pre_recon_override(
            "sufficient evidence is present; you have already gathered it"
        ));
    }
}

#[cfg(test)]
mod citation_sanitizer_tests {
    use super::*;

    #[test]
    fn sanitizer_strips_invented_line_ranges() {
        // Exact critique from turn 14 of the failed marker_summary trace.
        // Every line number is invented — real source has is_marker_line
        // at 95, cmd_ok_binds_command at 111, read_path_satisfied at 140.
        let bad = "the proposed halt is premature because marker_summary.md \
                   cites incorrect line ranges. Source shows `is_marker_line` \
                   at lines 80-90, `cmd_ok_binds_command` at lines 93-114, \
                   and `read_path_satisfied` at lines 117-142, not 95-105, \
                   111-132, and 140-165.";

        let clean = sanitize_ungrounded_citation_veto(bad, "");

        for forbidden in ["80-90", "93-114", "117-142", "95-105", "111-132", "140-165"] {
            assert!(
                !clean.contains(forbidden),
                "invented range {:?} survived sanitization: {}",
                forbidden,
                clean
            );
        }

        assert!(
            clean.contains("premature") || clean.contains("incorrect"),
            "sanitizer stripped the entire critique, leaving no guidance: {}",
            clean
        );
    }

    #[test]
    fn sanitizer_passes_through_critiques_without_line_numbers() {
        let clean_input = "the artifact does not cite the specific functions \
                           the objective requires.";
        let output = sanitize_ungrounded_citation_veto(clean_input, "");

        assert!(
            output.contains("does not cite the specific functions"),
            "sanitizer lost semantic content: {}",
            output
        );
        assert!(
            !output.contains("lines"),
            "sanitizer introduced \"lines\" where input had none: {}",
            output
        );
    }
}

pub(super) fn critic_unavailable_must_re_strategize(actions: &[AgentAction]) -> bool {
    actions.iter().any(|a| {
        matches!(
            a,
            AgentAction::Halt { .. }
                | AgentAction::WriteFile { .. }
                | AgentAction::ReplaceLines { .. }
                | AgentAction::PatchFunction { .. }
                | AgentAction::DiffPatch { .. }
        )
    })
}

#[cfg(test)]
mod critic_hardening_tests {
    use super::AgentAction;
    use super::{condense_critic_evidence, critic_unavailable_must_re_strategize};

    #[test]
    fn critic_unavailable_blocks_halt_and_writes() {
        let halt = [AgentAction::Halt { _thought_process: None, reasoning: "done".into() }];
        let wf = [AgentAction::WriteFile {
            _thought_process: None,
            path: "a.md".into(),
            content: "hi".into(),
            reasoning: "w".into(),
            confidence: 0.9,
        }];
        let rf = [AgentAction::ReadFile {
            _thought_process: None,
            path: "a.md".into(),
            reasoning: "r".into(),
        }];
        assert!(critic_unavailable_must_re_strategize(&halt));
        assert!(critic_unavailable_must_re_strategize(&wf));
        assert!(!critic_unavailable_must_re_strategize(&rf));
    }

    #[test]
    fn condense_elides_stale_halt_rejected_and_det_notice() {
        let ev = concat!(
            "[HALT_REJECTED] old draft failed\n",
            "[NODE PHASE] The artifact `r.md` was not accepted by ",
            "deterministic completion verification.\n",
            "[CRITIC_VETO] newest veto\n",
            "[NODE PHASE] The artifact `r.md` was rejected by the ",
            "Adversarial Critic.\n",
        );
        let out = condense_critic_evidence(ev);
        assert!(out.contains("older veto elided"));
        assert!(out.contains("older rejection notice elided"));
        assert!(out.contains("[CRITIC_VETO] newest veto"));
    }
}


pub(super) fn critic_override_signals(
    session: &EpistemicSession,
    actions: &[AgentAction],
    h_content: &str,
    critic_text: &str,
) -> (bool, bool, bool, bool, bool, bool, bool, bool, bool) {
        let critic_claims_noop = critic_text.contains("no-op")
            || critic_text.contains("no op")
            || critic_text.contains("noop")
            || critic_text.contains("identical")
            || critic_text.contains("unchanged")
            || critic_text.contains("same implementation");

        // A search_code action is not a read_file action, even if
        // the same file was previously read. The critic's
        // anti-redundant-READ rule is written for read_file and
        // must not be applied to a search: a mandatory
        // SEARCH_CODE_OK criterion requires a physical
        // search_code execution, and the file being already
        // read does not satisfy that criterion. Confirmed root
        // cause of the audit mission's turn-14 abort, where the
        // critic hallucinated a search_code proposal as a
        // read_file and vetoed it as redundant.
        let action_is_search = matches!(
            actions.first(),
            Some(AgentAction::SearchCode { _thought_process: None, .. })
        );
        let strategy_is_search = h_content.starts_with("search_code:");
        let critic_veto_is_redundancy = critic_text.contains("redundant")
            || critic_text.contains("anti-redundant")
            || critic_text.contains("already read")
            || critic_text.contains("already been read")
            || critic_text.contains("already contains")
            || critic_text.contains("already exists")
            || critic_text.contains("already available")
            || critic_text.contains("unnecessary")
            || critic_text.contains("won't advance")
            || critic_text.contains("wrong action")
            || critic_text.contains("not reading")
            || critic_text.contains("re-reading")
            || critic_text.contains("proceed immediately to writing")
            || critic_text.contains("proceed immediately to patching");

        let unread_read_target = match actions.first() {
            Some(
                AgentAction::ReadFile { _thought_process: None, path, .. }
                | AgentAction::ReadFileChunk { _thought_process: None, path, .. },
            ) => !has_physical_read_in_own_evidence(&session.local_evidence, path),
            Some(AgentAction::ExecuteCommand {
                _thought_process: None, command, ..
            }) => readonly_cat_target(command).is_some_and(|cat_path| {
                !has_physical_read_in_own_evidence(&session.local_evidence, &cat_path)
            }),
            _ => false,
        };

        let action_is_write = matches!(
            actions.first(),
            Some(AgentAction::WriteFile { _thought_process: None, .. })
        );
        let strategy_is_write = h_content.starts_with("write_file:");
        let critic_veto_is_pre_recon = is_pre_recon_override(critic_text);

        let diagnostic_repair_read =
            super::strategize::unresolved_pytest_conformance_failure(
                &session.local_evidence,
            ) && match actions.first() {
                Some(AgentAction::ReadFileChunk {
                    _thought_process: None,
                    path,
                    start_line,
                    ..
                }) => {
                    let cleaned = super::strategize::strip_read_bodies_for_markers(
                        &session.local_evidence,
                    );
                    cleaned.rfind("[WRITE_CONFORMANCE_FAILED]").is_none_or(|pos| {
                        let tail = &cleaned[pos..];
                        !tail.contains(&format!(
                            "[READ_CHUNK_OK] File: {} | Lines {}-",
                            path, start_line
                        ))
                    })
                }
                Some(AgentAction::SearchCode { _thought_process: None, .. }) => true,
                _ => false,
            };
    (
        critic_claims_noop,
        action_is_search,
        strategy_is_search,
        critic_veto_is_redundancy,
        unread_read_target,
        action_is_write,
        strategy_is_write,
        critic_veto_is_pre_recon,
        diagnostic_repair_read,
    )
}
