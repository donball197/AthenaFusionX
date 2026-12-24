//! CorticalLoop::handle_critic (moved verbatim from cortical_loop.rs).

use super::*;


#[path = "critic_bypass.rs"]
mod critic_bypass;

fn tail_has_slice_without_mutation(tail: &str, path: &str) -> bool {
    let norm = path.trim_start_matches("./");
    let needle = format!("[CONFORMANCE_FILE_SLICE] {}", norm);
    let alt_needle = format!("[CONFORMANCE_FILE_SLICE] ./{}", norm);
    tail.rfind(&needle)
        .or_else(|| tail.rfind(&alt_needle))
        .is_some_and(|spos| {
            let after_slice = &tail[spos..];
            !after_slice.contains(crate::evidence_markers::tag::REPLACE_LINES_OK)
                && !after_slice.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
                && !after_slice.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
        })
}

impl CorticalLoop {

    fn veto_and_strategize(
        session: &mut EpistemicSession,
        actions: &[AgentAction],
        msg: impl AsRef<str>,
    ) -> CortexState {
        session.last_critic_rejected_actions = Some(
            actions
                .iter()
                .map(crate::cortical::action_identity::action_key)
                .collect(),
        );
        session.last_critic_rejected_at_evidence_len = Some(session.local_evidence.len());
        let m = msg.as_ref();
        session.local_evidence.push_str(m);
        if !m.ends_with('\n') {
            session.local_evidence.push('\n');
        }
        CortexState::Strategize
    }

    /// Deterministic protected-path gate. Returns Some(Strategize) on violation.
    fn protected_path_gate(
        &self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
    ) -> Option<CortexState> {
        use crate::cortical::protected_path as pp;
        let allowed: Vec<String> =
            session.contract.required_artifact_paths.iter().map(|a| a.path.clone()).collect();
        if let Some(msg) = actions.iter().find_map(|a| pp::protected_violation(a, &allowed)) {
            self.log(format!(">> [PROTECTED PATH GATE] {}", msg));
            return Some(Self::veto_and_strategize(
                session,
                actions,
                format!(
                    "\n[CRITIC_VETO] {} [CRITIC_VETO_ACTION] The rejected proposal MUST NOT be repeated. Select a materially different, mission-compliant action.\n",
                    msg
                ),
            ));
        }
        None
    }



    fn critic_self_consistent_approval<P: serde::Serialize>(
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
                t.strip_prefix("[CRITIC_VETO] ")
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


    /// Deterministic SOURCE_REF_READ_GATE.
    /// Returns Some(Strategize) when a mutation is proposed before required sources are read.
    fn source_ref_read_gate(
        &self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
    ) -> Option<CortexState> {
        if session.contract.read_only
            || actions.is_empty()
            || crate::evidence_markers::has_mutation_marker(&session.local_evidence)
            || super::strategize::unresolved_pytest_conformance_failure(&session.local_evidence)
            || crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence)
                .matches("[CRITIC_VETO] READ-BEFORE-WRITE GATE:")
                .count()
                >= 3
        {
            return None;
        }

        let mut gated_target: Option<String> = None;
        let mut missing_reads: Vec<String> = Vec::new();
        let targets: Vec<String> =
            session.contract.required_artifact_paths.iter().map(|a| a.path.clone()).collect();
        let has_open_gap = session
            .coverage
            .largest_interior_gap()
            .or_else(|| session.coverage.largest_gap())
            .is_some();

        for a in actions {
            let (mut_path, is_patch_edit) = match a {
                AgentAction::WriteFile { _thought_process: None, path, .. } => {
                    (Some(path.as_str()), false)
                }
                AgentAction::ReplaceLines { _thought_process: None, path, .. }
                | AgentAction::PatchFunction { _thought_process: None, path, .. }
                | AgentAction::DiffPatch { _thought_process: None, path, .. }
                | AgentAction::PatchFile { _thought_process: None, path, .. } => {
                    (Some(path.as_str()), true)
                }
                _ => (None, false),
            };
            if let Some(path) = mut_path {
                if !crate::cortical::halt_claims::is_report_artifact(path)
                    && crate::cortical::source_ref::is_code_or_test_path(path)
                    && !post_failure_code_repair_pending(&session.local_evidence, path)
                {
                    if gated_target.is_none() {
                        gated_target = Some(path.to_string());
                    }
                    if missing_reads.is_empty() {
                        missing_reads = crate::cortical::source_ref::unread_referenced_sources(
                            &session.contract.objective,
                            &targets,
                            &session.local_evidence,
                            session.coverage.current_path(),
                            has_open_gap,
                        );
                        missing_reads.retain(|m| std::path::Path::new(m).is_file());
                        if !is_patch_edit
                            && (!std::path::Path::new(path).is_file()
                                || crate::cortical::python_conformance::is_python_test_file(path))
                        {
                            missing_reads
                                .retain(|m| !super::strategize::is_deliverable_alias(m, path));
                        }
                    }
                    let existing_needs_read = std::path::Path::new(path).is_file()
                        && (is_patch_edit
                            || (!crate::cortical::python_conformance::is_python_test_file(path)
                                && !path.to_ascii_lowercase().contains("test_")))
                        && !crate::cortical::source_ref::source_read_satisfied(
                            &session.local_evidence,
                            path,
                        );
                    if existing_needs_read
                        && !missing_reads
                            .iter()
                            .any(|m| crate::evidence_paths::paths_equivalent(m, path))
                    {
                        missing_reads.push(path.to_string());
                    }
                }
            }
        }

        if let Some(t) = gated_target.as_deref() {
            if crate::cortical::source_ref::source_read_satisfied(&session.local_evidence, t) {
                missing_reads.retain(|m| !super::strategize::is_deliverable_alias(m, t));
            }
        }
        if let (Some(target_path), true) = (gated_target, !missing_reads.is_empty()) {
            let first_missing = missing_reads[0].clone();
            let listed = missing_reads.join(", ");
            self.log(format!(
                "\x1b[1;31m>> [SOURCE_REF READ GATE]\x1b[0m Rejecting mutation of `{}` before reading [{}].",
                target_path, listed
            ));
            return Some(Self::veto_and_strategize(
                session,
                actions,
                format!(
                    "\n[CRITIC_VETO] READ-BEFORE-WRITE GATE: Referenced/target source file(s) ({}) must be read before mutating `{}`. Run `read_file` on `{}` first. [CRITIC_VETO_ACTION] Issue `read_file` for `{}` now.\n",
                    listed, target_path, first_missing, first_missing
                ),
            ));
        }
        None
    }


    /// REPORT_GROUNDING_GATE — deterministic, runs before LLM critic.
    fn report_grounding_gate(
        &self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
        mission: &str,
    ) -> Option<CortexState> {
        let Some(AgentAction::WriteFile { path, content, .. }) = actions.first() else {
            return None;
        };

        use crate::cortical::halt_claims as hc;

        if !hc::is_report_artifact(path)
            || !(hc::wants_pub_items(&session.contract.objective)
                || hc::wants_pub_items(mission))
        {
            return None;
        }

        let (grounded, ungrounded) =
            hc::check_pub_claims_for_objective(
                content,
                &session.local_evidence,
                &session.contract.objective,
            );

        if ungrounded.is_empty() && !grounded.is_empty() {
            return None;
        }

        let names = ungrounded
            .iter()
            .map(|n| format!("`{}`", n))
            .collect::<Vec<_>>()
            .join(", ");

        let msg = if ungrounded.is_empty() {
            concat!(
                "GROUNDING GATE: the report cites no public item that the evidence defines as public (placeholders are rejected). ",
                "If the evidence already holds the search hits, write the COMPLETE report now from them, naming items as `pub fn name` or `pub struct Name`. ",
                "Otherwise gather evidence first (search_code for 'pub ' in each named file, or read_file_chunk the unread ranges)."
            )
            .to_string()
        } else {
            format!(
                concat!(
                    "GROUNDING GATE: the report names item(s) the evidence never shows as public definitions: {}. ",
                    "A call site, `use` import, `impl` header, pub(crate) or private item does not count. ",
                    "Read the defining file (search_code for 'pub ' in it, or read_file_chunk the unread ranges) ",
                    "or remove those names. Do not describe items you did not see."
                ),
                names
            )
        };

        self.log(format!(
            ">> [GROUNDING GATE] Report write rejected: {} ungrounded, {} grounded.",
            ungrounded.len(),
            grounded.len()
        ));

        // Preserve the original content-veto behavior: no graph edge.
        Some(Self::veto_and_strategize(
            session,
            actions,
            format!(
                "\n[CRITIC_VETO] {} [CRITIC_VETO_ACTION] The rejected proposal MUST NOT be repeated. Select a materially different, mission-compliant action.\n",
                msg
            ),
        ))
    }

    fn report_content_consistency_gate(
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
                if !ol.contains("root cause") && !ol.contains("defect")
                    && !ol.contains("bug") {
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

    /// FORBIDDEN REMOVAL GATE — preserves the original report-removal veto.
    fn forbidden_removal_gate(
        &self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
    ) -> Option<CortexState> {
        // FORBIDDEN REMOVAL GATE (report artifacts): a report that recommends
        // deleting protected source, CI, vendored, config or test trees is
        // rejected deterministically, before the critic LLM and before any
        // CRITIC FACT OVERRIDE branch can preserve the write.
        if let Some(AgentAction::WriteFile { path, content, .. }) = actions.first() {
            if crate::cortical::halt_claims::is_report_artifact(path) {
                let removal_vetoes =
                    session.local_evidence.matches("[CRITIC_VETO] Forbidden removal check").count();
                let removal_hit =
                    crate::cortical::forbidden_removal::halt_recommends_forbidden_removal(content);
                if removal_hit.is_some() && removal_vetoes >= 2 {
                    crate::journal::append_critic_event(
                        "critic_gate:forbidden_removal_released",
                        path,
                        "",
                        0.0,
                        removal_hit.as_deref().unwrap_or(""),
                    );
                }
                if let Some(removal) = removal_hit.filter(|_| removal_vetoes < 2) {
                    session.last_critic_rejected_actions = Some(
                        actions
                            .iter()
                            .map(crate::cortical::action_identity::action_key)
                            .collect::<Vec<_>>(),
                    );
                    session.last_critic_rejected_at_evidence_len =
                        Some(session.local_evidence.len());
                    session.local_evidence.push_str(&format!(
                        "\n[CRITIC_VETO] Forbidden removal check: the report proposes deleting a protected path ({removal}). Remove every recommendation to delete source, CI, vendored, config or test trees and rewrite from evidence.\n"
                    ));
                    crate::journal::append_critic_event(
                        "critic_gate:forbidden_removal",
                        path,
                        &actions
                            .first()
                            .map(|a| {
                                format!("{:?}", crate::cortical::action_identity::action_key(a))
                            })
                            .unwrap_or_default(),
                        0.0,
                        &removal,
                    );
                    return Some(CortexState::Strategize);
                }
            }
        }

        None
    }

    /// PATH GROUNDING GATE — rejects reports that cite ungrounded paths.
    fn path_grounding_gate(
        &self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
    ) -> Option<CortexState> {
        // PATH GROUNDING GATE (report artifacts): every workspace path a report
        // cites must exist on disk. Vetoes hallucinated crate/dir names. After two
        // vetoes it releases, so a report about a not-yet-created path cannot loop.
        if let Some(AgentAction::WriteFile { path, content, .. }) = actions.first() {
            if crate::cortical::halt_claims::is_report_artifact(path) {
                let missing =
                    crate::cortical::path_grounding::ungrounded_paths_on_disk_with_evidence(
                        content,
                        &session.local_evidence,
                    );
                if !missing.is_empty() {
                    let prior = session
                        .local_evidence
                        .matches("[CRITIC_VETO] Path grounding check")
                        .count();
                    let listed = missing.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
                    let action_key = actions
                        .first()
                        .map(|a| format!("{:?}", crate::cortical::action_identity::action_key(a)))
                        .unwrap_or_default();
                    if prior < 2 {
                        session.last_critic_rejected_actions = Some(
                            actions
                                .iter()
                                .map(crate::cortical::action_identity::action_key)
                                .collect::<Vec<_>>(),
                        );
                        session.last_critic_rejected_at_evidence_len =
                            Some(session.local_evidence.len());
                        session.local_evidence.push_str(&format!(
                            "\n[CRITIC_VETO] Path grounding check: the report cites paths that do not exist in the workspace ({listed}). List the real directory contents with read_file on the directory, then cite only paths you observed.\n"
                        ));
                        crate::journal::append_critic_event(
                            "critic_gate:ungrounded_paths",
                            path,
                            &action_key,
                            0.0,
                            &listed,
                        );
                        return Some(CortexState::Strategize);
                    }
                    crate::journal::append_critic_event(
                        "critic_gate:ungrounded_paths_released",
                        path,
                        &action_key,
                        0.0,
                        &listed,
                    );
                }
            }
        }

        None
    }

    /// SEMANTIC SUPPORT GATE — async; rejects reports lacking semantic support.
    async fn semantic_support_gate(
        &self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
    ) -> Option<CortexState> {
        // SEMANTIC SUPPORT GATE:
        // Run after deterministic report checks and before required-command bypass.
        if let Some(AgentAction::WriteFile { path, content, .. }) = actions.first() {
            if crate::cortical::halt_claims::is_report_artifact(path) {
                let defects = crate::cortical::semantic_support::semantic_support_defects(
                    content,
                    &session.local_evidence,
                )
                .await;

                if !defects.is_empty() {
                    let joined = defects.join("; ");
                    session.last_critic_rejected_actions = Some(
                        actions
                            .iter()
                            .map(crate::cortical::action_identity::action_key)
                            .collect::<Vec<_>>(),
                    );
                    session.last_critic_rejected_at_evidence_len =
                        Some(session.local_evidence.len());
                    session.local_evidence.push_str(&format!(
                        "\n[CRITIC_VETO] Semantic report support check: {}\n",
                        joined
                    ));
                    return Some(CortexState::Strategize);
                }
            }
        }

        None
    }

    fn repeat_veto_gate(
        &self,
        session: &mut EpistemicSession,
        current_action_keys: &Vec<String>,
    ) -> Option<CortexState> {
        // Evidence-growth gate: a retried action batch is repeat-vetoed until
        // a physical tool execution marker arrives in local_evidence. Using a
        // raw byte floor breaks when [CRITIC_VETO] + [NODE PHASE] chatter
        // exceeds 500 bytes.
        let evidence_unchanged = session.last_critic_rejected_at_evidence_len.is_none_or(|len| {
            let start = len.min(session.local_evidence.len());
            let tail = &session.local_evidence[start..];
            !tail.lines().any(|l| {
                let t = l.trim_start();
                t.starts_with(crate::evidence_markers::tag::READ_OK)
                    || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
                    || t.starts_with(crate::evidence_markers::tag::READ_FUNCTION_OK)
                    || t.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK)
                    || t.starts_with(crate::evidence_markers::tag::SEARCH_MEMORY_OK)
                    || t.starts_with(crate::evidence_markers::tag::CMD_OK)
                    || t.starts_with(crate::evidence_markers::tag::WRITE_OK)
                    || t.starts_with(crate::evidence_markers::tag::WRITE_NOOP)
                    || t.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                    || t.starts_with(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK)
                    || t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK)
                    || t.starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK)
                    || t.starts_with(crate::evidence_markers::tag::RUN_TESTS_OK)
                    || t.starts_with("[ACTION FAILED]")
            })
        });
        if session.last_critic_rejected_actions.as_ref() == Some(current_action_keys)
            && evidence_unchanged
        {
            self.log(
                "\x1b[1;31m>> [CRITIC REPEAT VETO] Exact previously rejected action batch proposed again; rejecting before critic re-evaluation.\x1b[0m"
                    .to_string(),
            );

            session.local_evidence.push_str(
                "[CRITIC_REPEAT_VETO] Exact action batch previously rejected by the Adversarial Critic was proposed again. Select a materially different action batch.\n",
            );

            // Spiral break: repeat vetoes since the last *_OK evidence marker.
            // Fires exactly once per streak (== 3) so a rejected halt cannot re-trigger it.
            let repeat_veto_count = {
                let clean =
                    super::strategize::strip_read_bodies_for_markers(&session.local_evidence);
                let mut n = 0usize;
                for l in clean.lines() {
                    let t = l.trim_start();
                    if t.starts_with("[CRITIC_REPEAT_VETO]") {
                        n += 1;
                    } else if t
                        .strip_prefix('[')
                        .and_then(|r| r.split(']').next())
                        .map(|m| m.ends_with("_OK"))
                        .unwrap_or(false)
                    {
                        n = 0;
                    }
                }
                n
            };
            let contract_ok = matches!(
                crate::contract_status::ContractEvaluator::evaluate(
                    &session.contract,
                    &session.local_evidence,
                    1.0,
                ),
                crate::contract_status::ContractStatus::Satisfied
            );
            let repair_loop_stuck = repeat_veto_count >= 3
                && super::strategize::unresolved_pytest_conformance_failure(
                    &session.local_evidence,
                );
            if repeat_veto_count == 3 && (contract_ok || repair_loop_stuck) {
                self.log(format!(
                    "\x1b[1;33m>> [CRITIC REPEAT SPIRAL]\x1b[0m {} repeat vetoes with no new evidence; proposing halt with aggregated evidence.",
                    repeat_veto_count
                ));
                return Some(CortexState::Critique {
                    actions: vec![AgentAction::Halt {
                        _thought_process: None,
                        reasoning: super::strategize::auto_halt_report_aggregated(
                            &session.local_evidence,
                        ),
                    }],
                    proposal: String::new(),
                    belief: 0.0,
                });
            }

            if repeat_veto_count >= 2
                && super::strategize::unresolved_pytest_conformance_failure(&session.local_evidence)
            {
                session.last_critic_rejected_actions = None;
                session.local_evidence.push_str(
                    "[DEADLOCK_PIVOT] Repeated critic vetoes during active pytest repair. Switch tactic immediately: inspect a different range/module with `read_file_chunk`/`search_code`, run targeted `pytest -k` via `execute_command`, or apply a `diff_patch`/`replace_lines` fix.\n",
                );
                self.log("\x1b[1;33m>> [DEADLOCK_PIVOT]\x1b[0m Cleared repeat-veto lock during pytest repair without killing hypothesis.".to_string());
                return Some(CortexState::Strategize);
            }

            if repeat_veto_count == 2 && !contract_ok && !session.contract.read_only {
                session.last_critic_rejected_actions = None;
                session.last_critic_rejected_at_evidence_len = None;
                session.local_evidence.push_str(
                    "[DEADLOCK_PIVOT] Repeated critic vetoes stalled progress on an unmet mutation contract. Switch action type or ground your edit payload from `[CURRENT_FILE_STATE]` / `[READ_OK]` (e.g., use `diff_patch`, `replace_lines`, or re-read the target file first).\n",
                );
                self.log(
                    "\x1b[1;33m>> [DEADLOCK_PIVOT]\x1b[0m Cleared repeat-veto lock on unmet mutation contract to break deadlock."
                        .to_string(),
                );
                return Some(CortexState::Strategize);
            }

            if let Some(h_id) = session.best_hypothesis_id {
                Self::decay_hypothesis_belief(session, h_id, 0.20);
                if let Some(node) = session.graph.nodes.get(&h_id) {
                    self.log(format!(
                        "\x1b[1;31m>> [CRITIC_REPEAT_VETO] Hypothesis belief decayed to {:.2} to force pivot\x1b[0m",
                        node.belief_score
                    ));
                }
            }

            return Some(CortexState::Strategize);
        }

        None
    }

    fn patch_payload_gate(
        &self,
        session: &mut EpistemicSession,
        actions: &[AgentAction],
    ) -> Option<CortexState> {
        // Payload guard: patch_function replaces a whole function item, so
        // new_body must contain that function's signature. Comment-only or
        // body-only payloads are rejected before critic/executor.
        for a in actions {
            if let AgentAction::PatchFunction {
                _thought_process: None,
                path,
                function_name,
                new_body,
                ..
            } = a
            {
                let needle = patch_signature_needle(path, function_name.trim());
                if !new_body.contains(&needle) {
                    self.log(format!(
                        "\x1b[1;31m>> [PATCH PAYLOAD REJECTED]\x1b[0m new_body for `{}` has no `{}` item.",
                        function_name, needle
                    ));
                    session.local_evidence.push_str(&format!(
                        "[PATCH_PAYLOAD_REJECTED] new_body must be the COMPLETE function item including its signature (`{}`), with any doc comment above it. Comment-only or body-only payloads are invalid.\n",
                        needle
                    ));
                    if let Some(h_id) = session.best_hypothesis_id {
                        Self::decay_hypothesis_belief(session, h_id, 0.10);
                    }
                    return Some(CortexState::Strategize);
                }
                if path.trim().ends_with(".py") {
                    let top_level_defs = new_body
                        .lines()
                        .filter(|l| l.starts_with("def ") || l.starts_with("async def "))
                        .count();
                    if top_level_defs > 1 {
                        self.log(format!(
                            "\x1b[1;31m>> [PATCH PAYLOAD REJECTED]\x1b[0m new_body for `{}` contains {} top-level def blocks; patch_function replaces only one function.",
                            function_name, top_level_defs
                        ));
                        session.local_evidence.push_str(&format!(
                            "[PATCH_PAYLOAD_REJECTED] `patch_function` replaces ONLY the single function `{}`, but `new_body` contained {} top-level `def` blocks (extra functions would be dropped). Keep ONLY `def {}(...):` in `new_body` (inline any local config/setup inside `{}` instead of adding a new helper), or emit separate `patch_function`/`diff_patch` actions.\n",
                            function_name, top_level_defs, function_name.trim(), function_name.trim()
                        ));
                        if let Some(h_id) = session.best_hypothesis_id {
                            Self::decay_hypothesis_belief(session, h_id, 0.05);
                        }
                        return Some(CortexState::Strategize);
                    }
                }
            }
        }

        None
    }

    async fn patch_mutation_fact_check(
        &mut self,
        session: &mut EpistemicSession,
        actions: &mut Vec<AgentAction>,
        current_action_keys: Vec<String>,
    ) -> (Option<CortexState>, bool) {
        // Deterministic PATCH_FUNCTION mutation fact check.
        //
        // The Adversarial Critic must remain responsible for safety and
        // mission-compliance judgments, but it must not be allowed to
        // misclassify a physically real AST mutation as a no-op.
        //
        // Use the exact same ReplaceFunctionBody strategy that the executor
        // will use. This is validation only: nothing is written here.
        let mut patch_mutation_verified = false;
        let mut idempotent_targets: Vec<(String, String)> = Vec::new();
        let mut comment_only_diffs: Vec<String> = Vec::new();
        let mut drop_indices: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
        let mut dropped_labels: Vec<String> = Vec::new();
        let mut quality_vetoes: Vec<String> = Vec::new();
        let conf_unresolved =
            super::strategize::unresolved_pytest_conformance_failure(&session.local_evidence);

        for (action_idx, action) in actions.iter().enumerate() {
            if let AgentAction::PatchFunction {
                _thought_process: None,
                path,
                function_name,
                new_body,
                ..
            } = action
            {
                let td = crate::cortical::python_conformance::python_test_tautology_defects(
                    path, new_body,
                );
                if !td.is_empty() {
                    quality_vetoes.push(format!("{}:{} ({})", path, function_name, td.join("; ")));
                } else if conf_unresolved
                    && crate::cortical::python_conformance::is_python_test_file(path)
                {
                    if let Ok(orig) = tokio::fs::read_to_string(path).await {
                        let old_body = extract_py_fn_for_critic(&orig, function_name.trim());
                        if old_body.contains(".shape ==")
                            && !new_body.contains(".shape ==")
                            && (new_body.contains(".shape[") || new_body.contains(".ndim"))
                        {
                            quality_vetoes.push(format!(
                                "{}:{} removed `.shape ==` for weaker `.shape[...]`/`.ndim`",
                                path, function_name
                            ));
                        }
                    }
                }
            } else if let AgentAction::DiffPatch {
                _thought_process: None,
                path,
                search,
                replace,
                ..
            } = action
            {
                let td = crate::cortical::python_conformance::python_test_tautology_defects(
                    path, replace,
                );
                if !td.is_empty() {
                    quality_vetoes.push(format!("{} ({})", path, td.join("; ")));
                } else if conf_unresolved
                    && crate::cortical::python_conformance::is_python_test_file(path)
                    && search.contains(".shape ==")
                    && !replace.contains(".shape ==")
                    && (replace.contains(".shape[") || replace.contains(".ndim"))
                {
                    quality_vetoes
                        .push(format!("{} removed `.shape ==` for weaker `.shape[...]`", path));
                }
            }
            if conf_unresolved {
                if let AgentAction::DiffPatch {
                    _thought_process: None,
                    path,
                    search,
                    replace,
                    ..
                } = action
                {
                    if let Ok(orig) = tokio::fs::read_to_string(path).await {
                        let s2 = crate::diff::strip_view_prefixes(search);
                        let r2 = crate::diff::strip_view_prefixes(replace);
                        let patched = crate::diff::DiffEngine::apply(&orig, search, replace)
                            .or_else(|e| {
                                if s2 != *search || r2 != *replace {
                                    crate::diff::DiffEngine::apply(&orig, &s2, &r2)
                                } else {
                                    Err(e)
                                }
                            });
                        if let Ok(p) = patched {
                            if crate::cortical::patch_classification::normalized_code_eq(&orig, &p)
                            {
                                comment_only_diffs.push(path.clone());
                                drop_indices.insert(action_idx);
                                dropped_labels.push(format!("DiffPatch:{}", path));
                            } else {
                                patch_mutation_verified = true;
                            }
                        }
                    }
                }
            }
            match classify_patch_action(action).await {
                Ok(PatchClass::Mutation { path, function_name }) => {
                    if conf_unresolved
                        && crate::cortical::patch_classification::
                            patch_action_changes_only_comments(action).await
                    {
                        self.log(format!(
                            "[PATCH_COMMENT_ONLY_NOOP] {}:{} changed only comments.",
                            path, function_name
                        ));
                        drop_indices.insert(action_idx);
                        dropped_labels.push(format!("{}:{}", path, function_name));
                        idempotent_targets.push((path, function_name));
                    } else {
                        patch_mutation_verified = true;
                        self.log(format!(
                            "[PATCH_MUTATION_VERIFIED] {}:{} produces a real source mutation.",
                            path, function_name
                        ));
                        session.local_evidence.push_str(&format!(
                            "[PATCH_MUTATION_VERIFIED] {}:{}\n",
                            path, function_name
                        ));
                    }
                }
                Ok(PatchClass::Idempotent { path, function_name }) => {
                    self.log(format!(
                        "[PATCH_IDEMPOTENT_OK] {}:{} requested function body is already satisfied.",
                        path, function_name
                    ));
                    if conf_unresolved {
                        drop_indices.insert(action_idx);
                        dropped_labels.push(format!("{}:{}", path, function_name));
                    }
                    idempotent_targets.push((path, function_name));
                    // REGRESSION FIX (idempotent-in-compound-mission):
                    // Do NOT push [PATCH_IDEMPOTENT_OK] into session evidence
                    // here. This is CRITIC time: no file write has occurred and
                    // no compiler check has run. The top-of-loop terminal gate
                    // treats [PATCH_IDEMPOTENT_OK] as a patch-contract satisfier,
                    // so pushing it now short-circuits Execute on the next turn --
                    // the executor never emits its own copy, the compiler critic
                    // never fires, and a mandatory [CMD_OK] criterion
                    // (e.g. `cargo check -p <pkg>`) can never be satisfied.
                    // The executor emits the identical marker after the action
                    // crosses the execution boundary (see
                    // RoboticExecutor::execute_motor_command); that post-execution
                    // emission is the one that must enter evidence.
                }
                Ok(PatchClass::NotPatch) => {}
                Err(e) => {
                    self.log(format!(
                        "[PATCH_MUTATION_CHECK] Unable to validate patch action: {}",
                        e
                    ));
                }
            }
        }

        if !quality_vetoes.is_empty() {
            let joined = quality_vetoes.join("; ");
            self.log(format!("\x1b[1;33m>> [CRITIC TEST QUALITY VETO]\x1b[0m {}", joined));
            session.local_evidence.push_str(&format!(
                "[CRITIC_VETO] Rejected tautological or weakened test patch: {}. Fix the actual setup/expected value cleanly without `or True`, `assert True`, or dropping `.shape ==` checks.\n",
                joined
            ));
            session.last_critic_rejected_actions = Some(current_action_keys);
            session.last_critic_rejected_at_evidence_len = Some(session.local_evidence.len());
            return (Some(CortexState::Strategize), patch_mutation_verified);
        }

        if !comment_only_diffs.is_empty() && !patch_mutation_verified && conf_unresolved {
            let joined = comment_only_diffs.join(", ");
            self.log(format!(
                "\x1b[1;33m>> [CRITIC NO-OP VETO]\x1b[0m DiffPatch on `{}` changed only comments/whitespace.",
                joined
            ));
            session.local_evidence.push_str(&format!(
                "[CRITIC_VETO] DiffPatch on `{}` only changed comments or whitespace while pytest is still failing. Modify actual assertions or setup code.\n",
                joined
            ));
            session.last_critic_rejected_actions = Some(current_action_keys);
            session.last_critic_rejected_at_evidence_len = Some(session.local_evidence.len());
            return (Some(CortexState::Strategize), patch_mutation_verified);
        }

        if !idempotent_targets.is_empty() && !patch_mutation_verified && conf_unresolved {
            for (p, fn_name) in &idempotent_targets {
                let stalled_tag = format!("[AST_TARGET_STALLED]:{}:{}", p, fn_name);
                let since_edit = session
                    .local_evidence
                    .rfind("[CONFORMANCE_EDIT_NOTE]")
                    .map(|i| &session.local_evidence[i..])
                    .unwrap_or(&session.local_evidence);
                if !since_edit.contains(&stalled_tag) {
                    session.local_evidence.push_str(&stalled_tag);
                    session.local_evidence.push('\n');
                }
            }
            let targets_str = idempotent_targets
                .iter()
                .map(|(p, f)| format!("{}:{}", p, f))
                .collect::<Vec<_>>()
                .join(", ");
            self.log(format!(
                "\x1b[1;33m>> [CRITIC NO-OP VETO]\x1b[0m PatchFunction on `{}` matches disk during unresolved pytest conformance; rejecting without re-running pytest.",
                targets_str
            ));
            session.local_evidence.push_str(&format!(
                "[CRITIC_VETO] PatchFunction on `{}` is a NO-OP (proposed body matches existing file; zero bytes changed while pytest is still failing). Do NOT re-emit the unchanged body. Patch the inner failing helper (e.g. `_ref_*`) with the actual fix, or move to the next failing test.\n",
                targets_str
            ));
            session.last_critic_rejected_actions = Some(current_action_keys);
            session.last_critic_rejected_at_evidence_len = Some(session.local_evidence.len());
            return (Some(CortexState::Strategize), patch_mutation_verified);
        }

        // BUG-19: a proposal that deterministically resolves at
        // least one unmet completion condition is contract-
        // progressing by construction. The LLM critic's role is
        // scope/safety review; "is this enough progress?" has a
        // deterministic answer (task 2: six parallel criteria
        // flattened into one node; each 1-of-6 search was approved
        // or vetoed at the LLM's whim).
        if patch_mutation_verified && !drop_indices.is_empty() {
            let before = actions.len();
            let mut keep_idx = 0usize;
            actions.retain(|_| {
                let keep = !drop_indices.contains(&keep_idx);
                keep_idx += 1;
                keep
            });
            self.log(format!(
                "\x1b[1;36m>> [CRITIC BATCH FILTER]\x1b[0m Dropped {}                 comment-only/no-op action(s) from batch ({} -> {}).",
                before - actions.len(),
                before,
                actions.len()
            ));
            session.local_evidence.push_str(&format!(
                "[CRITIC_BATCH_FILTERED] Skipped no-op edit(s): {}. Remaining real fixes applied.\n",
                dropped_labels.join(", ")
            ));
        }

        (None, patch_mutation_verified)
    }

    fn is_gap_continuation(
        session: &EpistemicSession,
        actions: &[AgentAction],
    ) -> bool {
        match actions {
            [AgentAction::ReadFileChunk { _thought_process: None, path, start_line, .. }] => {
                let gap = session
                    .coverage
                    .largest_interior_gap()
                    .or_else(|| session.coverage.largest_gap());
                match (gap, session.coverage.current_path()) {
                    (Some((gap_s, _)), Some(cur)) => {
                        crate::evidence_paths::paths_equivalent(path, cur)
                            && *start_line == (gap_s as usize)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn halt_deterministic_defects(
        session: &EpistemicSession,
        actions: &[AgentAction],
        mut defects: Vec<String>,
    ) -> Vec<String> {
        // Truncation guard: a report cut off mid-sentence (output token cap)
        // must not pass on length alone, but raw reasoning-tag fragments at
        // the tail are normalized before checking sentence punctuation.
        if let Some(AgentAction::Halt { reasoning, .. }) = actions.first() {
            let mut cleaned_reasoning = reasoning.clone();
            while let Some(start) = cleaned_reasoning.find("<think>") {
                if let Some(end_rel) = cleaned_reasoning[start..].find("</think>") {
                    let end = start + end_rel + "</think>".len();
                    cleaned_reasoning.replace_range(start..end, "");
                } else {
                    cleaned_reasoning.truncate(start);
                    break;
                }
            }
            let tail = cleaned_reasoning.trim_end();
            let tail = tail.trim_end_matches("{").trim_end_matches("</think>").trim_end();
            // A trailing criterion token the report must carry is not prose.
            let tail = strip_report_terminators(tail);
            let unclosed_backtick = cleaned_reasoning.matches('`').count() % 2 != 0;
            if unclosed_backtick || !tail.ends_with(['.', ')', '!', '`', '"']) {
                defects.push(format!(
                    "report appears truncated (ends with {:?}); finish the final sentence",
                    tail.chars()
                        .rev()
                        .take(12)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect::<String>()
                ));
            }
        }
        // COVERAGE GATE: a halt report is not acceptable while most of the file is unread.
        // The strategist's own claim of completeness is not evidence; the ledger is. This
        // mirrors the prompt's >=90% rule and only applies once a file read has
        // established a total line count.
        if let Some(total) = session.coverage.total_lines() {
            let pct = session.coverage.coverage_pct();
            if pct < 90.0 {
                let gap = session
                    .coverage
                    .largest_interior_gap()
                    .or_else(|| session.coverage.largest_gap());
                defects.push(format!(
                    "only {:.1}% of the {} lines have been read{}; read the remaining range with read_file_chunk before halting",
                    pct,
                    total,
                    gap.map(|(s, e)| format!(" (unread {}-{})", s, e)).unwrap_or_default()
                ));
            }
        }

        // FORBIDDEN REMOVAL GATE: a halt report that recommends
        // deleting protected source, CI, or vendored trees is
        // structurally unsafe regardless of how well the prose
        // matches the evidence. This runs before the semantic check
        // so a report can never trade "grounded prose" for
        // "catastrophic action plan."
        if let Some(AgentAction::Halt { reasoning, .. }) = actions.first() {
            if let Some(removal_msg) =
                crate::cortical::forbidden_removal::halt_recommends_forbidden_removal(
                    reasoning,
                )
            {
                defects.push(format!("Forbidden removal recommendation: the report proposes deleting a protected path ({removal_msg}); remove that recommendation"));
            }
        }

        defects
    }

    fn format_halt_rejection_log(defects: &[String]) -> String {
        format!(
            "\x1b[1;31m>> [HALT PRE-GATE] Rejecting halt: {:?}\x1b[0m",
            defects
        )
    }

    fn post_failure_conformance_diagnostic_inspection(
        session: &EpistemicSession,
        actions: &[AgentAction],
    ) -> bool {
        if session.contract.read_only
            || actions.len() != 1
            || !(super::strategize::unresolved_pytest_conformance_needs_inspection(
                &session.local_evidence,
            ) || super::strategize::unresolved_pytest_conformance_failure(
                &session.local_evidence,
            ))
        {
            return false;
        }

        let post_pytest_diagnostic = match &actions[0] {
            AgentAction::ReadFile { _thought_process: None, path, .. } => {
                let cleaned =
                    super::strategize::strip_read_bodies_for_markers(&session.local_evidence);
                let latest_fail_tail =
                    cleaned.rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED).map(|pos| &cleaned[pos..]);
                let slice_covers_path = latest_fail_tail
                    .is_some_and(|tail| tail_has_slice_without_mutation(tail, path));
                // After a successful mutation since the latest conformance failure (or overall
                // outside conformance recovery), line numbers in evidence are stale — allow re-read.
                let scope = latest_fail_tail.unwrap_or(cleaned.as_str());
                let mutation_succeeded = scope.contains(crate::evidence_markers::tag::REPLACE_LINES_OK)
                    || scope.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
                    || scope.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                    || scope.contains("[CONFORMANCE_EDIT_NOTE]");
                std::path::Path::new(path).exists()
                    && !slice_covers_path
                    && (!has_physical_read_in_own_evidence(&session.local_evidence, path)
                        || mutation_succeeded)
            }
            AgentAction::ReadFileChunk { _thought_process: None, path, start_line, .. } => {
                let cleaned =
                    super::strategize::strip_read_bodies_for_markers(&session.local_evidence);
                let latest_fail_tail =
                    cleaned.rfind(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED).map(|pos| &cleaned[pos..]);
                let slice_covers_path = latest_fail_tail
                    .is_some_and(|tail| tail_has_slice_without_mutation(tail, path));
                let norm = path.trim_start_matches("./");
                let unread_since_conformance_fail = latest_fail_tail.is_some_and(|tail| {
                    !tail.contains(&format!("[READ_OK] {}", path))
                        && !tail.contains(&format!("[READ_OK] {}", norm))
                        && !tail.contains(&format!("[READ_CHUNK_OK] File: {}", path))
                        && !tail.contains(&format!("[READ_CHUNK_OK] File: {}", norm))
                        && !slice_covers_path
                });
                let is_diagnostic_chunk_in_repair =
                    super::strategize::unresolved_pytest_conformance_failure(
                        &session.local_evidence,
                    ) && latest_fail_tail.is_some_and(|tail| {
                        tail.contains(norm)
                            && !tail.contains(&format!(
                                "[READ_CHUNK_OK] File: {} | Lines {}-",
                                path, start_line
                            ))
                            && !tail.contains(&format!(
                                "[READ_CHUNK_OK] File: {} | Lines {}-",
                                norm, start_line
                            ))
                            && tail.matches(crate::evidence_markers::tag::READ_CHUNK_OK).count() < 3
                    });
                std::path::Path::new(path).exists()
                    && !slice_covers_path
                    && (!has_physical_read_in_own_evidence(&session.local_evidence, path)
                        || unread_since_conformance_fail
                        || is_diagnostic_chunk_in_repair)
            }
            AgentAction::SearchCode { _thought_process: None, path, .. } => {
                std::path::Path::new(path).exists()
            }
            _ => false,
        };

        post_pytest_diagnostic
    }

    fn format_halt_rejection_evidence(defects: &[String]) -> String {
        format!(
            "\n[HALT_REJECTED_REPORT] The halt `reasoning` field IS the deliverable. Fix these defects and re-propose the full audit: {}\n",
            defects.join("; ")
        )
    }

    fn should_run_halt_semantic_support(defects: &[String]) -> bool {
        defects.is_empty()
    }

    fn halt_pre_gate_eligible(
        read_only: bool,
        required_artifact_paths_empty: bool,
        action_count: usize,
    ) -> bool {
        read_only && required_artifact_paths_empty && action_count == 1
    }

    fn halt_pre_gate_hint(defects: &[String]) -> &'static str {
        let joined = defects.join("; ");
        let hint: &str = if joined
            .contains("symbols not found in the file content read")
        {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] Your report backticked at least one name that does \
             not appear as a whole word in any [READ_OK]/[READ_CHUNK_OK] block acquired by THIS node. \
             Three remedies: (a) if this node's scope requires that file and you have not read it yet, \
             `read_file` it first; (b) if another file (such as a sibling DAG node's target) was NOT read \
             in this node, REMOVE its claims and backticked symbols and report ONLY findings from files \
             actually read or searched here; (c) if the name is a tool or status marker (e.g. `read_file`, \
             `search_code`, `[CMD_OK]`), remove the backticks -- tool names are not source symbols.\n"
        } else if joined.contains("no verified source identifiers cited in backticks") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] Your report has no verified source symbol. \
             You MUST wrap at least 3 function/struct/enum names in backticks and they MUST appear \
             in the file content you read. WRONG: 'the file has been read in full.' RIGHT: \
             '`score_search_relevance` computes a 0.0-1.0 relevance score. `classify_duplicate` \
             returns `Filter`/`Retry`/`Satisfied`. `reread_after_write_is_allowed_not_duplicate` \
             permits re-reads after writes.' List 3+ concrete findings, each naming a backticked \
             symbol and what it does.\n"
        } else if joined.contains("Forbidden removal") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] The report recommends deleting protected source, CI, vendored, config or test trees. Remove every deletion recommendation; this audit must not propose removing repository structure.\n"
        } else if joined.contains("Semantic support below threshold") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] The report prose is not semantically supported by your evidence corpus. Read the file(s) the report discusses with `read_file` and rewrite from that body, or remove claims that are not grounded in evidence you have actually acquired.\n"
        } else if joined.contains("must cite at least") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] The report is thin for the evidence on hand. Read \
             at least one file the searches already located before halting.\n"
        } else if joined.contains("cited at lines") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] You cited a line range that does not appear in \
             the coverage ledger. Use the exact ranges returned by `read_file_chunk`.\n"
        } else if joined.contains("report appears truncated") {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] The report was cut off mid-sentence. Finish the \
             final sentence.\n"
        } else if joined.contains("report is only")
            || joined.contains("report is too short")
        {
            "[AUTO_HALT_REJECT] [HALT_PRE_GATE_HINT] The report is below the minimum length for its \
             evidence corpus. Deliver the full findings, not a summary.\n"
        } else {
            ""
        };
        hint
    }


    #[allow(clippy::too_many_arguments)]
    fn apply_critic_fact_override(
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

    fn should_bypass_source_ref_read(
        session: &EpistemicSession,
        actions: &[AgentAction],
    ) -> bool {
        if session.contract.read_only
            || actions.len() != 1
            || crate::evidence_markers::has_mutation_marker(&session.local_evidence)
        {
            return false;
        }

        match &actions[0] {
            AgentAction::ReadFile { _thought_process: None, path, .. }
            | AgentAction::ReadFileChunk { _thought_process: None, path, .. }
                if std::path::Path::new(path).is_file() =>
            {
                let targets: Vec<String> = session
                    .contract
                    .required_artifact_paths
                    .iter()
                    .map(|a| a.path.clone())
                    .collect();

                let has_open_gap = session
                    .coverage
                    .largest_interior_gap()
                    .or_else(|| session.coverage.largest_gap())
                    .is_some();

                let unread = crate::cortical::source_ref::unread_referenced_sources(
                    &session.contract.objective,
                    &targets,
                    &session.local_evidence,
                    session.coverage.current_path(),
                    has_open_gap,
                );

                unread.iter().any(|u| {
                    crate::evidence_paths::paths_equivalent(u, path)
                }) || (targets
                    .iter()
                    .any(|t| crate::evidence_paths::paths_equivalent(t, path))
                    && !crate::cortical::python_conformance::is_python_test_file(path)
                    && !crate::cortical::source_ref::source_read_satisfied(
                        &session.local_evidence,
                        path,
                    ))
            }
            _ => false,
        }
    }

    fn should_bypass_veto_pivot_recon(
        actions: &[AgentAction],
        session: &EpistemicSession,
    ) -> bool {
        actions.len() == 1
            && matches!(
                &actions[0],
                AgentAction::ReadFile { _thought_process: None, .. }
                    | AgentAction::ReadFileChunk { _thought_process: None, .. }
                    | AgentAction::ReadFunction { _thought_process: None, .. }
                    | AgentAction::SearchCode { _thought_process: None, .. }
                    | AgentAction::SearchMemory { _thought_process: None, .. }
            )
            && super::strategize::veto_mandated_pivot_ok(&actions[0], session)
    }

    pub(super) async fn handle_critic(
        &mut self,
        turn: u32,
        session: &mut EpistemicSession,
        mission: &str,
        world_context: &str,
        input: CriticInput,
    ) -> Result<CortexState> {
        let CriticInput { actions, proposal, belief } = input;

          // PROTECTED_PATH_GATE (deterministic)
          if let Some(state) = self.protected_path_gate(session, &actions) {
              return Ok(state);
          }

          // SOURCE_REF_READ_GATE (deterministic)
          if let Some(state) = self.source_ref_read_gate(session, &actions) {
              return Ok(state);
          }

        let status =
            ContractEvaluator::evaluate(&session.contract, &session.local_evidence, belief);

        if status == ContractStatus::Satisfied
            && !session.contract.is_mutation_task
            && session.contract.required_artifact_paths.is_empty()
        {
            self.log(
                "\x1b[1;33m>> [SUBGOAL_COMPLETE] Non-mutating subgoal satisfied. Mission remains active.\x1b[0m"
                    .to_string(),
            );
        }

        let h_content = if let Some(h_id) = session.best_hypothesis_id {
            session.graph.content_of(h_id)
        } else {
            String::new()
        };

        let (actions, substituted) =
            crate::cortical::recovery::substitute_forced_read(&session.local_evidence, actions);
        if let Some(note) = substituted {
            self.log(format!("\x1b[1;36m{}\x1b[0m", note));
        }
        let mut actions = match self.filter_anti_loop(session, actions) {
            AntiLoopOutcome::Proceed(acts) => acts,
            AntiLoopOutcome::NeedsStrategize => return Ok(CortexState::Strategize),
            AntiLoopOutcome::StuckNodeFailed { belief, .. } => {
                return Ok(CortexState::Fail { belief });
            }
        };

        // NEXUS_FIX_LEDGER_BYPASS: next unread chunk is deterministic pagination; skip the critic.
        // Applies to both read_only and mutation contracts: a chunk read at the coverage
        // gap start is deterministic pagination in either case. Without this, mutation
        // missions call the critic 3-4x per file just to say "yes, read the next chunk".
        if actions.len() == 1 {
            if let Some((gap_start, _)) =
                session.coverage.largest_interior_gap().or_else(|| session.coverage.largest_gap())
            {
                let is_next_chunk = matches!(
                    &actions[0],
                    AgentAction::ReadFileChunk { _thought_process: None, start_line, .. }
                        if (*start_line as u64) == (gap_start as u64)
                );
                // conformance_guard: in repair mode, skip anti-redundant-read veto so
                // the strategist can re-read source to understand APIs
                let stripped_ev =
                    crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence);
                if stripped_ev.contains("CORTEX SURGICAL REPAIR")
                    || stripped_ev.contains("Pytest conformance failed")
                {
                    // In surgical repair mode, allow re-reading source files
                    // to understand APIs for test fixes
                } else if stripped_ev.contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED) {
                    self.log("\x1b[1;33m>> [CRITIC FORCED] Previous write failed conformance; LLM critic review required.\x1b[0m".to_string());
                    // fall through to LLM critic
                } else if is_next_chunk {
                    self.log(
                        "\x1b[1;36m>> [CRITIC BYPASS] Ledger-authoritative pagination; critic skipped.\x1b[0m"
                            .to_string(),
                    );
                    session.last_critic_rejected_actions = None;
                    return Ok(CortexState::Execute { actions, proposal, belief });
                }
            }
        }

        // REPORT_GROUNDING_GATE (deterministic)
        if let Some(state) =
            self.report_grounding_gate(session, &actions, mission)
        {
            return Ok(state);
        }

        // REPORT_CONTENT_CONSISTENCY_GATE (extracted)
        if let Some(state) = self.report_content_consistency_gate(session, &actions) {
            return Ok(state);
        }

        // FORBIDDEN REMOVAL GATE (deterministic extraction)
        if let Some(state) = self.forbidden_removal_gate(session, &actions) {
            return Ok(state);
        }

        // PATH GROUNDING GATE (deterministic extraction)
        if let Some(state) = self.path_grounding_gate(session, &actions) {
            return Ok(state);
        }

        // SEMANTIC SUPPORT GATE (extracted async helper)
        if let Some(state) = self.semantic_support_gate(session, &actions).await {
            return Ok(state);
        }

        // REQUIRED-COMMAND BYPASS: the exact command the directive requires is
        // mission-authoritative. Once every other condition is met (e.g. the patch
        // landed) the LLM critic has nothing left to judge, and it has been observed
        // vetoing this command on a stale reading of the evidence. The repeat-veto
        // latch then makes the identical (correct) proposal unrecoverable.
        if actions.len() == 1
            && is_required_verification_command(
                &session.contract.conditions,
                &session.local_evidence,
                &actions[0],
            )
        {
            self.log(
                "\x1b[1;36m>> [CRITIC BYPASS] Contract-required command with all other conditions met; LLM critic skipped.\x1b[0m"
                    .to_string(),
            );
            session.last_critic_rejected_actions = None;
            return Ok(CortexState::Execute { actions, proposal, belief });
        }

        if !session.contract.read_only && actions.len() == 1 {
            let unread_local_file = match actions.first() {
                Some(AgentAction::ReadFile { path, .. })
                | Some(AgentAction::ReadFileChunk { path, .. }) => {
                    let p = path.trim();
                    std::path::Path::new(p).is_file()
                        && !has_physical_read_in_own_evidence(&session.local_evidence, p)
                }
                _ => false,
            };
            if unread_local_file {
                self.log(
                    concat!(
                        "\x1b[1;36m>> [CRITIC BYPASS] Unread local",
                        " diagnostic read; critic skipped.\x1b[0m",
                    )
                    .to_string(),
                );
                session.last_critic_rejected_actions = None;
                return Ok(CortexState::Execute { actions, proposal, belief });
            }
        }

        if actions.len() == 1 && matches!(actions.first(), Some(AgentAction::Halt { .. })) {
            let tg = crate::cortical::terminal_gate::TerminalGate::evaluate(session, 1.0);
            if let Some(msg) = tg.should_bypass_halt_critic(session) {
                self.log(msg.to_string());
                session.last_critic_rejected_actions = None;
                return Ok(CortexState::Execute { actions, proposal, belief });
            }
        }

        // HALT PRE-GATE (read-only audits): the LLM critic is not authoritative on
        // halt reports (it has approved garbage and vetoed good reports from stale
        // evidence text). Symbols, substance and cited line ranges are checked
        // against the physical read ledger instead.
        let halt_check = match actions.first() {
            Some(AgentAction::Halt { reasoning, .. }) => {
                Some(crate::cortical::halt_claims::halt_defects_for_objective(
                    reasoning, &session.local_evidence, &session.contract.objective
                ))
            }
            _ => None,
        };
        if Self::halt_pre_gate_eligible(
            session.contract.read_only,
            session.contract.required_artifact_paths.is_empty(),
            actions.len(),
        ) {
            if let Some(defects) = halt_check {
                let mut defects = Self::halt_deterministic_defects(
                    session, &actions, defects,
                );
                // Tier 2 semantic support check for the Halt reasoning field.
                // Avoid an embedding request when deterministic checks already
                // require the report to be rewritten.
                if Self::should_run_halt_semantic_support(&defects) {
                    if let Some(AgentAction::Halt { reasoning, .. }) = actions.first() {
                        let semantic_defects =
                            crate::cortical::semantic_support::semantic_support_defects(
                                reasoning,
                                &session.local_evidence,
                            )
                            .await;
                        defects.extend(semantic_defects);
                    }
                }

                if defects.is_empty() {
                    self.log("\x1b[1;36m>> [CRITIC BYPASS] Halt report passed deterministic symbol, substance and line-range checks; LLM critic skipped.\x1b[0m".to_string());
                    session.last_critic_rejected_actions = None;
                    return Ok(CortexState::Execute { actions, proposal, belief });
                }
                self.log(Self::format_halt_rejection_log(&defects));
                session.local_evidence.push_str(
                    &Self::format_halt_rejection_evidence(&defects)
                );
                // HALT PRE-GATE HINT: name the specific corrective action per
                // defect class. Without this, the Cortex re-proposes the same
                // malformed report for many turns, burning budget without
                // acquiring the evidence it needs.
                {
                    let hint = Self::halt_pre_gate_hint(&defects);
                    if !hint.is_empty() {
                        session.local_evidence.push_str(hint);
                    }
                }
                return Ok(CortexState::Strategize);
            }
        }

        // DETERMINISTIC GAP CONTINUATION: a chunk read that starts at the ledger's
        // first unread line of the tracked path is never vetoed by the LLM critic
        // or the repeat-veto latch. It can only add coverage, and it is bounded
        // by the file's line count.
        let is_gap_continuation = Self::is_gap_continuation(session, &actions);
        if is_gap_continuation {
            self.log(
                "\x1b[1;36m>> [CRITIC BYPASS] Ledger gap continuation; LLM critic and repeat latch skipped.\x1b[0m"
                    .to_string(),
            );
            session.last_critic_rejected_actions = None;
            return Ok(CortexState::Execute { actions, proposal, belief });
        }

        // HARD CRITIC BOUNDARY:
        // A critic veto applies to the exact structured action batch that
        // the critic actually evaluated. Historical [CRITIC_VETO] text in
        // local_evidence is feedback, not a timeless control latch.
        //
        // Compare only after anti-loop filtering because `actions` here is
        // the exact batch that would otherwise cross the critic boundary.
        // action_key() is the canonical action identity, including the
        // PatchFunction new_body where applicable.
        {
            use crate::cortical::compile_gate::{compile_gate, rust_parses, Gate, Proposal};
            let (repairing, proposed) = match actions.as_slice() {
                [AgentAction::WriteFile { path, content, .. }] if path.ends_with(".rs") => {
                    let disk = std::fs::read_to_string(path).ok();
                    let broken = disk.as_deref().and_then(rust_parses) == Some(false);
                    let required = session.contract.required_artifact_paths.iter().any(|a| {
                        crate::evidence_paths::paths_equivalent(&a.path, path)
                    });
                    let p = match rust_parses(content) {
                        Some(parses) => Proposal::Write {
                            parses,
                            changed: disk.as_deref() != Some(content.as_str()),
                        },
                        None => Proposal::Other,
                    };
                    let active = session.compile_remediation.is_active();
                    (active && broken && required, p)
                }
                [AgentAction::PatchFunction { path, .. }] if path.ends_with(".rs") => {
                    let disk = std::fs::read_to_string(path).ok();
                    let p = match disk.as_deref().and_then(rust_parses) {
                        Some(false) => Proposal::Patch { disk_parses: false },
                        _ => Proposal::Other,
                    };
                    (false, p)
                }
                _ => (false, Proposal::Other),
            };
            match compile_gate(repairing, proposed) {
                Gate::Approve => {
                    self.log(">> [COMPILE GATE] Repair parses; critic skipped.".to_string());
                    session.last_critic_rejected_actions = None;
                    return Ok(CortexState::Execute { actions, proposal, belief });
                }
                Gate::Reject(why) => {
                    self.log(format!(">> [COMPILE GATE] Rejected: {}", why));
                    session
                        .local_evidence
                        .push_str(&format!("[CRITIC_VETO] {}\n", why));
                    return Ok(CortexState::Strategize);
                }
                Gate::AskCritic => {}
            }
        }

        let current_action_keys =
            actions.iter().map(crate::cortical::action_identity::action_key).collect::<Vec<_>>();

        if let Some(state) = self.repeat_veto_gate(session, &current_action_keys) {
            return Ok(state);
        }

        if let Some(state) = self.patch_payload_gate(session, &actions) {
            return Ok(state);
        }

        let (mutation_veto, patch_mutation_verified) = self
            .patch_mutation_fact_check(session, &mut actions, current_action_keys)
            .await;
        if let Some(state) = mutation_veto {
            return Ok(state);
        }

        if let Some(message) = critic_bypass::deterministic_bypass(session, &actions) {
            self.log(message.to_string());
            session.last_critic_rejected_actions = None;
            return Ok(CortexState::Execute { actions, proposal, belief });
        }

        self.log("\x1b[31m>> [RED TEAM] Criticizing proposal...\x1b[0m".to_string());
        session.budget.record_call();

        let critic_evidence = build_critic_evidence(session, &actions);
        match EpistemicEngine::criticize_proposal(
            &self.client,
            &self.api_key,
            mission,
            &h_content,
            &proposal,
            world_context,
            &critic_evidence,
        )
        .await
        {
            Err(e) => {
                self.log(format!("\x1b[33m>> [CRITIC BYPASS] Parser error ({}). Proceeding with execution.\x1b[0m", e));
                if critic_unavailable_must_re_strategize(&actions) {
                    session.local_evidence.push_str(&format!(
                        "\n[CRITIC_UNAVAILABLE] Refused halt/mutation without a critic verdict ({}).\n",
                        e
                    ));
                    let unavail = crate::cortical::util::strip_read_bodies_for_markers(
                        &session.local_evidence,
                    )
                    .matches("[CRITIC_UNAVAILABLE]")
                    .count();
                    if unavail >= 3 {
                        self.log(
                            "\x1b[1;31m>> [CRITIC UNAVAILABLE] Retry budget exhausted (3 failures); failing node.\x1b[0m"
                                .to_string(),
                        );
                        return Ok(CortexState::Fail { belief });
                    }
                    self.log(
                        "\x1b[1;31m>> [CRITIC UNAVAILABLE] Refusing \
                         halt/mutation without a critic verdict. \
                         Re-strategizing.\x1b[0m"
                            .to_string(),
                    );
                    return Ok(CortexState::Strategize);
                }
                session.last_critic_rejected_actions = None;
                Ok(CortexState::Execute { actions, proposal, belief })
            }
            Ok(critic) => {
                self.dump_debug(turn, "critic_output", &format!("{:?}", critic));
                self.log(format!(
                    "\x1b[31m>> [CRITIC] Verdict:\x1b[0m {} (Modifier: {:.2})",
                    critic.critique, critic.confidence_modifier
                ));

                // A deterministic source-level mutation fact outranks an
                // LLM claim that the patch is merely a no-op. Keep every
                // other critic veto intact.
                let trimmed_critique = critic.critique.trim();
                let is_empty_critic = trimmed_critique.is_empty()
                    || trimmed_critique == "Critic returned empty critique; failing closed.";
                if is_empty_critic {
                    session.last_critic_rejected_actions = None;
                    session.last_critic_rejected_at_evidence_len = None;
                    session.local_evidence.push_str(
                        "\n[CRITIC_EMPTY] Critic returned empty response; retrying without repeat-veto lock or belief penalty.\n",
                    );
                    let clean = crate::cortical::util::strip_read_bodies_for_markers(
                        &session.local_evidence,
                    );
                    let mut streak = 0usize;
                    for line in clean.lines().rev() {
                        let t = line.trim_start();
                        if t.starts_with("[CRITIC_EMPTY]") {
                            streak += 1;
                        } else if t.starts_with(crate::evidence_markers::tag::CRITIC_VETO)
                            || t.strip_prefix('[')
                                .and_then(|r| r.split(']').next())
                                .is_some_and(|m| m.ends_with("_OK"))
                        {
                            break;
                        }
                    }
                    if streak >= 6 {
                        self.log(
                            "\x1b[1;31m>> [CRITIC EMPTY] 6 consecutive empty critic responses; failing node.\x1b[0m"
                                .to_string(),
                        );
                        return Ok(CortexState::Fail { belief });
                    }
                    self.log(
                        "\x1b[1;33m>> [CRITIC EMPTY] Empty critique ignored; re-strategizing without belief decay.\x1b[0m"
                            .to_string(),
                    );
                    return Ok(CortexState::Strategize);
                }
                let critic_text = critic.critique.to_ascii_lowercase();
                let action_is_halt = actions.iter().any(|a| matches!(a, AgentAction::Halt { .. }));
                let critic_unresolved_prose = critic_prose_signals_unverified(&critic_text);
                if action_is_halt
                    && (critic.critique.trim().is_empty()
                        || !critic.approved
                        || critic.confidence_modifier < 0.0
                        || critic_unresolved_prose)
                {
                    self.log(
                        "\x1b[1;31m>> [CRITIC HALT BARRIER] Rejecting HALT: critic did not cleanly approve verification.\x1b[0m"
                            .to_string(),
                    );
                    let rejected_action_keys = actions
                        .iter()
                        .map(crate::cortical::action_identity::action_key)
                        .collect::<Vec<_>>();
                    session.last_critic_rejected_actions = Some(rejected_action_keys);
                    session.last_critic_rejected_at_evidence_len =
                        Some(session.local_evidence.len());
                    session.local_evidence.push_str(&format!(
                        "\n[CRITIC_VETO] HALT blocked by verification barrier: {} [CRITIC_VETO_ACTION] Verify all cited files/lines and evidence before halting.\n",
                        critic.critique.replace('\n', " ")
                    ));
                    return Ok(CortexState::Strategize);
                }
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
                ) = critic_override_signals(
                    session,
                    &actions,
                    &h_content,
                    &critic_text,
                );

                if self.apply_critic_fact_override(
                    session,
                    &actions,
                    &h_content,
                    critic.confidence_modifier,
                    &critic.critique,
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
                    ),
                    patch_mutation_verified,
                ) {
                    Ok(CortexState::Execute { actions, proposal, belief })
                } else if (critic.approved
                    && critic.confidence_modifier > -0.25
                    && !(action_is_write
                        && critic.confidence_modifier < 0.0
                        && (critic_text.contains("incomplete")
                            || critic_text.contains("only writes"))))
                    || self.critic_self_consistent_approval(session, &proposal)
                {
                    session.last_critic_rejected_actions = None;
                    Ok(CortexState::Execute { actions, proposal, belief })
                } else {
                    self.log("\x1b[33m>> [DIALECTIC FEEDBACK] Veto registered in graph. Re-strategizing...\x1b[0m".to_string());

                    // Preserve the exact proposal identity that the critic
                    // actually rejected. `actions` is already the filtered
                    // batch presented to the critic, so this must not use the
                    // original strategist batch.
                    let rejected_action_keys = actions
                        .iter()
                        .map(crate::cortical::action_identity::action_key)
                        .collect::<Vec<_>>();

                    session.last_critic_rejected_actions = Some(rejected_action_keys);
                    session.last_critic_rejected_at_evidence_len =
                        Some(session.local_evidence.len());

                    // Feed the critic's rejection back into the next
                    // Strategize -> Propose cycle. Graph-only feedback is not
                    // sufficient because the strategist receives local_evidence.
                    // Strip ungrounded line-span prescriptions so the strategist
                    // re-derives citations from READ_OK instead of obeying invented ranges.
                    let critique_flat = critic.critique.replace('\n', " ");
                    let guarded_critique =
                        sanitize_ungrounded_citation_veto(&critique_flat, &session.local_evidence);
                    let veto_feedback = format!(
                        "\n[CRITIC_VETO] {} [CRITIC_VETO_ACTION] The rejected proposal MUST NOT be repeated. Select a materially different, mission-compliant action.\n",
                        guarded_critique
                    );
                    session.local_evidence.push_str(&veto_feedback);

                    if let Some(h_id) = session.best_hypothesis_id {
                        let live_hypotheses = session.graph.live_hypothesis_count();
                        let obs_id = session.graph.add_node(
                            NodeKind::Observation,
                            &format!("[CRITIC_VETO] {}", critic.critique),
                            1.0,
                            75,
                        );
                        let is_edit_or_sole = strategy_is_write
                            || h_content.starts_with("patch_function:")
                            || h_content.starts_with("surgical_edit:")
                            || live_hypotheses <= 1
                            || matches!(actions.first(), Some(AgentAction::Halt { .. }));
                        session.graph.add_edge(
                            obs_id,
                            h_id,
                            EdgeRelation::Contradicts,
                            // Never drop a write/patch or sole hypothesis off a -0.40
                            // cliff on one critic veto; keep mild 0.10 decay so it can
                            // self-correct on the next turn.
                            if is_edit_or_sole { 0.10 } else { 0.40 },
                        );
                        session.graph.propagate_beliefs();
                    }
                    Ok(CortexState::Strategize)
                }
            }
        }
    }
}

fn build_critic_evidence(
    session: &EpistemicSession,
    actions: &[AgentAction],
) -> String {
    // NEXUS_FIX_LEDGER_NOTE: deterministic read ledger as authoritative fact for the critic
    let mut condensed_evidence = condense_critic_evidence(&session.local_evidence);
    let overwrite_targets: Vec<&str> = actions
        .iter()
        .filter_map(|a| match a {
            AgentAction::WriteFile { path, .. } => Some(path.as_str()),
            _ => None,
        })
        .collect();
    if !overwrite_targets.is_empty() {
        let lines: Vec<&str> = condensed_evidence.lines().collect();
        let mut filtered = Vec::with_capacity(lines.len());
        let mut i = 0usize;
        while i < lines.len() {
            let line = lines[i];
            if let Some(rest) = line.strip_prefix("[READ_OK] ") {
                let key = rest.trim();
                if overwrite_targets
                    .iter()
                    .any(|t| crate::evidence_paths::paths_equivalent(t, key))
                {
                    let mut j = i + 1;
                    while j < lines.len() && !critic_marker_line(lines[j]) {
                        j += 1;
                    }
                    filtered.push(format!(
                        "[READ_OK] {} (prior on-disk draft elided: proposed write_file replaces this file)",
                        key
                    ));
                    i = j;
                    continue;
                }
            }
            filtered.push(line.to_string());
            i += 1;
        }
        condensed_evidence = filtered.join("\n");
    }
    let critic_evidence = match session
        .coverage
        .largest_interior_gap()
        .or_else(|| session.coverage.largest_gap())
    {
        Some((gap_s, gap_e)) => format!(
            "{}\n\n[COVERAGE LEDGER - AUTHORITATIVE] Deterministic read ledger: unread range {}-{} of {} (coverage {:.1}%). A read_file_chunk starting at line {} is the correct next step and MUST NOT be vetoed as skipping lines.",
            condensed_evidence,
            gap_s,
            gap_e,
            session.coverage.total_lines().unwrap_or(0),
            session.coverage.coverage_pct(),
            gap_s
        ),
        None => match session.coverage.total_lines() {
            Some(total) => format!(
                "[COVERAGE LEDGER - AUTHORITATIVE] 100% of {} lines have been read; no unread range exists. Do NOT veto for unread lines.\n{}\n[COVERAGE LEDGER - AUTHORITATIVE] 100% of {} lines read.",
                total, condensed_evidence, total
            ),
            None => condensed_evidence.clone(),
        },
    };
    // NEXUS_FIX_PATH_FACTS: filesystem ground truth for read-path vetoes
    let path_facts: String = actions
        .iter()
        .filter_map(|a| match a {
            AgentAction::ReadFile { _thought_process: None, path, .. }
            | AgentAction::ReadFileChunk { _thought_process: None, path, .. } => Some(format!(
                "\n[FILESYSTEM FACT - AUTHORITATIVE] `{}` {} in the workspace.{}",
                path,
                if std::path::Path::new(path).is_dir() {
                    "EXISTS as a DIRECTORY (read_file on a directory is VALID: it returns a sorted listing of its entries; do NOT veto it for not being a file)"
                } else if std::path::Path::new(path).exists() {
                    "EXISTS"
                } else {
                    "does NOT exist"
                },
                if !has_physical_read_in_own_evidence(&session.local_evidence, path) {
                    " This path has NOT been physically read in this node's evidence yet; do NOT veto under [ANTI-REDUNDANT-READ]."
                } else {
                    ""
                }
            )),
            _ => None,
        })
        .collect();
    let critic_evidence = format!("{}{}", critic_evidence, path_facts);
    let conformance_fact = if super::strategize::unresolved_pytest_conformance_failure(
        &session.local_evidence,
    ) {
        "\n[CONFORMANCE FACT - AUTHORITATIVE] Any prior [WRITE_OK] is INVALIDATED by an unresolved [WRITE_CONFORMANCE_FAILED] (pytest failed). The deliverable is NOT complete. Do NOT claim the mission is accomplished per [WRITE_OK], and do NOT veto diagnostic read_file_chunk/search_code calls needed to locate failing test lines or inspect imported modules under [ANTI-REDUNDANT-READ]."
    } else {
        ""
    };
    let diff_fact: String = actions
        .iter()
        .filter_map(|a| match a {
            AgentAction::WriteFile { path, content, .. }
                if crate::cortical::halt_claims::is_report_artifact(path)
                    && content.to_ascii_lowercase().contains("```diff")
                    && super::write_gate::deliverable_contract_defects(
                        &session.contract.objective,
                        content,
                    )
                    .is_empty() =>
            {
                Some(format!(
                    concat!(
                        "\n[DIFF FORMAT FACT - AUTHORITATIVE] ",
                        "Deterministic write_gate ALREADY parsed ",
                        "the fenced ```diff block in `{}` and ",
                        "verified valid `---`/`+++` headers, `@@` ",
                        "hunk markers, and matching line counts ",
                        "(JSON escapes newlines as `\\n`). Do NOT ",
                        "veto for missing diff headers or `@@` ",
                        "markers.\n"
                    ),
                    path
                ))
            }
            _ => None,
        })
        .collect();
    let critic_evidence = format!(
        "{}{}{}{}",
        critic_evidence,
        contract_facts(&session.contract.conditions, &session.local_evidence),
        conformance_fact,
        diff_fact
    );
    // For write_file proposals, the proposal supersedes any prior version
    // of the same path still visible in local_evidence. Without this note,
    // the LLM critic compares the new content against the stale content
    // captured by an earlier [READ_OK] / earlier write and vetoes the
    // correction as a mismatch. The note is emitted unconditionally for
    // write_file actions; when no prior version exists the phrase "any
    // previous content" is vacuously satisfied and the note is harmless.
    let supersession_note: String = actions
        .iter()
        .filter_map(|a| {
            let (kind, path) = match a {
                AgentAction::WriteFile { path, .. } => ("write_file", path),
                AgentAction::ReplaceLines { path, .. } => ("replace_lines", path),
                AgentAction::PatchFunction { path, .. } => ("patch_function", path),
                AgentAction::DiffPatch { path, .. } => ("diff_patch", path),
                _ => return None,
            };
            Some(format!(
                "\n[CRITIC PROPOSAL AUTHORITY - {}] The proposed {} \
                 REPLACES/UPDATES any previous content of this path visible in \
                 evidence — it is a NEW edit NOT yet applied to disk. Judge the \
                 PROPOSAL CONTENT against SOURCE-CODE evidence (READ_OK, CMD_OK, CMD_ERR, \
                 SEARCH_CODE_OK). Do NOT reject it using prior [HALT_REJECTED], [PRIOR_CONFORMANCE_FAILED], [WRITE_CONFORMANCE_FAILED], [WRITE_TRUNCATION], or [CRITIC_VETO] claims that quoted an older draft.\n",
                path, kind
            ))
        })
        .collect();
    let critic_evidence = format!("{}{}", critic_evidence, supersession_note);
    let citation_note = concat!(
        "\n[CRITIC ACTION IDENTITY] The PROPOSED ACTION is the JSON object below. Judge its `type` field. The `reasoning` field is narrative — it may describe a prior action, a next action, or current rationale; do NOT infer type from reasoning. A `read_file` whose reasoning starts \"Write the report…\" is a read_file, not a write_file.\n",
        "\n[CRITIC CITATION DISCIPLINE] ",
        "Assert line numbers or symbol spans ONLY when those exact numbers ",
        "are visible in one of: (a) a READ_OK / READ_CHUNK_OK body in evidence; ",
        "(b) a SEARCH_CODE_OK / SEARCH_CHECKED_OK match list naming the file and line; ",
        "(c) a [CMD_OK] stdout block from a `grep -n` or `rg -n` command that names the file and line; or (d) a [CMD_ERR] stdout/stderr diagnostic block naming the file, line, column, or error code. ",
        "READ_OK and READ_CHUNK_OK bodies carry a line-range header but do NOT number ",
        "individual body lines, so a `grep -n` block in [CMD_OK] IS the authoritative ",
        "source for source-file line numbers and its output IS valid pairing evidence. ",
        "Do NOT reject a citation whose line/column appears in a [CMD_OK] `grep -n` or [CMD_ERR] diagnostic block; ",
        "that is the only way to obtain a line number from an unnumbered READ_OK body. ",
        "If a span is not visible in any of those sources, say unverified. Do NOT invent lines N-M ",
        "and do NOT hand the strategist a full replacement report filled with ",
        "guessed line ranges. Demand re-derivation from the traced source body.\n",
    );
    let typed_ledger = if session.typed_evidence.is_empty() {
        String::new()
    } else {
        let lines: Vec<String> = session
            .typed_evidence
            .iter()
            .rev()
            .take(12)
            .rev()
            .map(|r| r.render_ledger_line())
            .collect();
        format!("\n[TYPED EVIDENCE LEDGER]\n{}\n", lines.join("\n"))
    };
    let critic_evidence = format!("{}{}{}", critic_evidence, citation_note, typed_ledger);
    critic_evidence
}

// Text a patch_function `new_body` must contain for the file's language: the
// COMPLETE function item including its signature (per-language keyword; bare
// function name for unknown languages).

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

fn sanitize_ungrounded_citation_veto(verdict: &str, evidence: &str) -> String {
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

fn patch_signature_needle(path: &str, name: &str) -> String {
    let ext = std::path::Path::new(path.trim())
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "rs" | "zig" => format!("fn {}", name),
        "py" => format!("def {}", name),
        "go" => format!("func {}", name),
        "php" => format!("function {}", name),
        // Unknown language: at least require the function's own name.
        _ => name.to_string(),
    }
}

#[cfg(test)]
mod patch_needle_tests {
    use super::patch_signature_needle;

    #[test]
    fn rust_and_zig_require_fn_item() {
        assert_eq!(patch_signature_needle("src/lib.rs", "add"), "fn add");
        assert_eq!(patch_signature_needle("a.zig", "add"), "fn add");
    }

    #[test]
    fn python_requires_def_item() {
        assert_eq!(patch_signature_needle("math_ops.py", "divide"), "def divide");
        assert!("def divide(a, b):\n    return 0"
            .contains(&patch_signature_needle("math_ops.py", "divide")));
    }

    #[test]
    fn go_and_php_have_their_own_keywords() {
        assert_eq!(patch_signature_needle("m.go", "f"), "func f");
        assert_eq!(patch_signature_needle("m.php", "f"), "function f");
    }

    #[test]
    fn unknown_extensions_require_the_function_name() {
        assert_eq!(patch_signature_needle("x.js", "f"), "f");
        assert_eq!(patch_signature_needle("Makefile", "f"), "f");
        assert!(!"unrelated body".contains(&patch_signature_needle("x.js", "build")));
    }

    #[test]
    fn path_is_trimmed_and_case_insensitive() {
        assert_eq!(patch_signature_needle("  a/B.PY ", "g"), "def g");
    }
}

// (Removed local normalize_cmd — see crate::cmd_match::normalize_cmd,
//  which strips directive suffixes like 'and report stdout' so this
//  gate agrees with the strategy-match gate on the same command.)
use crate::cmd_match::normalize_cmd;

/// True when a required artifact was written and not read back since that write.
/// Epoch-aware: an older `[READ_OK]` does not count once a later `[WRITE_OK]`
/// replaced the file, so every rewrite gets its own verification read without
/// asking the LLM critic (which vetoed these as anti-redundant reads).
fn verification_read_pending(evidence: &str, path: &str) -> bool {
    let mut last_write: Option<usize> = None;
    let mut last_read: Option<usize> = None;
    for (idx, line) in evidence.lines().enumerate() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("[WRITE_OK]") {
            let p = rest.trim();
            let p =
                p.strip_prefix("Successfully synthesized and wrote report to ").unwrap_or(p).trim();
            if crate::evidence_paths::paths_equivalent(p, path) {
                last_write = Some(idx);
            }
        } else if let Some(rest) = t.strip_prefix("[READ_OK]") {
            if crate::evidence_paths::paths_equivalent(rest.trim(), path) {
                last_read = Some(idx);
            }
        }
    }
    match (last_write, last_read) {
        (Some(_), None) => true,
        (Some(w), Some(r)) => w > r,
        _ => false,
    }
}

/// True when a non-report file was previously written/patched and a newer
/// write-conformance or verification execution failure appears after that edit.
fn post_failure_code_repair_pending(evidence: &str, path: &str) -> bool {
    if crate::cortical::halt_claims::is_report_artifact(path) {
        return false;
    }
    let mentions_path = |line: &str| -> bool {
        line.split(|c: char| c.is_whitespace() || c == ':' || c == '`')
            .any(|tok| !tok.is_empty() && crate::evidence_paths::paths_equivalent(tok, path))
    };

    let mut last_mutation: Option<usize> = None;
    let mut last_conformance_fail: Option<usize> = None;
    let mut last_exec_fail: Option<usize> = None;

    for (idx, line) in evidence.lines().enumerate() {
        let t = line.trim_start();
        let is_mutation = (t.starts_with("[WRITE_OK]") && {
            let p = t
                .strip_prefix("[WRITE_OK]")
                .unwrap_or("")
                .trim()
                .strip_prefix("Successfully synthesized and wrote report to ")
                .unwrap_or_else(|| t.strip_prefix("[WRITE_OK]").unwrap_or("").trim())
                .trim();
            crate::evidence_paths::paths_equivalent(p, path)
        }) || ((t.starts_with("[REPLACE_LINES_OK]")
            || t.starts_with("[DIFF_PATCH_OK]")
            || t.starts_with("[PATCH_FUNCTION_OK]")
            || t.starts_with("[ATOMIC_PATCH_OK]"))
            && mentions_path(t));

        if is_mutation {
            last_mutation = Some(idx);
        } else if t.contains("[WRITE_CONFORMANCE_FAILED]") && mentions_path(t) {
            last_conformance_fail = Some(idx);
        } else if t.starts_with("[ACTION FAILED]")
            && !t.contains("PATH_NOT_FOUND")
            && !t.contains("No such file")
            && !t.contains("sandbox denied")
        {
            last_exec_fail = Some(idx);
        }
    }

    if let Some(cf) = last_conformance_fail {
        if last_mutation.is_none_or(|m| cf > m) {
            return true;
        }
    }
    match (last_mutation, last_exec_fail) {
        (Some(m), Some(f)) => f > m,
        _ => false,
    }
}

/// Harness marker line: column 0, `[` + UPPERCASE/digit/underscore/space + `]`.
fn critic_marker_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix('[') else {
        return false;
    };
    let Some(end) = rest.find(']') else {
        return false;
    };
    let tag = &rest[..end];
    tag.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && tag.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_' || c == ' ')
}

/// Condense evidence for the LLM critic so it cannot anchor on stale text:
///  * a `[READ_OK] <path>` block is cut to one line when the same path was read
///    again later or written later (the newest read is kept);
///  * every `[CRITIC_VETO]` block except the newest is cut to one line;
///  * every adversarial-rejection `[NODE PHASE]` notice except the newest is cut.
///
/// Evidence the critic needs about other files is untouched.
pub(crate) fn condense_critic_evidence(evidence: &str) -> String {
    struct Span {
        start: usize,
        end: usize,
        key: String,
    }

    let lines: Vec<&str> = evidence.lines().collect();
    let mut reads: Vec<Span> = Vec::new();
    let mut vetoes: Vec<Span> = Vec::new();
    let mut notices: Vec<usize> = Vec::new();
    let mut last_write: std::collections::HashMap<String, usize> = std::collections::HashMap::new();

    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i];
        if let Some(mp) = crate::evidence_paths::mutation_marker_path(line) {
            last_write.insert(mp.to_string(), i);
        }
        if line.starts_with("[NODE PHASE] The artifact `")
            && (line.contains("rejected by the Adversarial Critic")
                || line.contains("not accepted by deterministic completion verification"))
        {
            notices.push(i);
        }
        let is_read = line.starts_with("[READ_OK] ");
        let is_veto = line.starts_with("[CRITIC_VETO]") || line.starts_with("[HALT_REJECTED");
        if is_read || is_veto {
            let mut j = i + 1;
            while j < lines.len() && !critic_marker_line(lines[j]) {
                j += 1;
            }
            let key = line.trim_start_matches("[READ_OK] ").trim().to_string();
            let span = Span { start: i, end: j, key };
            if is_read {
                reads.push(span);
            } else {
                vetoes.push(span);
            }
            i = j;
        } else {
            i += 1;
        }
    }

    let mut elide: std::collections::HashMap<usize, (usize, String)> =
        std::collections::HashMap::new();

    for (idx, span) in reads.iter().enumerate() {
        let re_read = reads[idx + 1..].iter().any(|later| {
            crate::evidence_paths::paths_equivalent(&later.key, &span.key)
                && later.end > later.start + 1
        });
        let rewritten = last_write
            .iter()
            .any(|(k, w)| *w > span.start && crate::evidence_paths::paths_equivalent(k, &span.key));
        if re_read || rewritten {
            elide.insert(
                span.start,
                (
                    span.end,
                    format!(
                        "[READ_OK] {} (older read elided: that file was re-read or rewritten later; judge the newest evidence)",
                        span.key
                    ),
                ),
            );
            if span.end < lines.len()
                && lines[span.end].starts_with(&format!("[PROPOSITION] {} ->", span.key))
            {
                elide.insert(
                    span.end,
                    (span.end + 1, "[PROPOSITION] (older read elided)".to_string()),
                );
            }
        }
    }
    for (idx, span) in vetoes.iter().enumerate() {
        if idx + 1 < vetoes.len() {
            let first: String = lines[span.start].chars().take(160).collect();
            elide.insert(span.start, (span.end, format!("{} ...(older veto elided)", first)));
        }
    }
    for (idx, line_no) in notices.iter().enumerate() {
        if idx + 1 < notices.len() {
            elide.insert(
                *line_no,
                (*line_no + 1, "[NODE PHASE] (older rejection notice elided)".to_string()),
            );
        }
    }

    let mut out = String::with_capacity(evidence.len());
    let mut k = 0usize;
    while k < lines.len() {
        if let Some((end, stub)) = elide.get(&k) {
            out.push_str(stub);
            out.push('\n');
            k = *end;
        } else {
            out.push_str(lines[k]);
            out.push('\n');
            k += 1;
        }
    }
    out
}

/// True when `action` is exactly the command the contract requires, the
/// requirement is still unmet, and every other (non-belief) condition is already
/// met. Pure over (conditions, evidence, action) so it is unit-testable.
fn is_required_verification_command(
    conditions: &[crate::completion_engine::CompletionCondition],
    evidence: &str,
    action: &AgentAction,
) -> bool {
    use crate::completion_engine::CompletionCondition as CC;
    let AgentAction::ExecuteCommand { _thought_process: None, command, .. } = action else {
        return false;
    };
    let wanted = normalize_cmd(command);
    let mut command_unmet = false;
    for c in conditions {
        match c {
            CC::CommandExecutionVerified { command: required } => {
                if normalize_cmd(required) != wanted {
                    return false;
                }
                if !crate::cortical::contract_advance::condition_is_met(c, evidence) {
                    command_unmet = true;
                }
            }
            CC::MinBeliefScore(_) => {}
            other => {
                if !crate::cortical::contract_advance::condition_is_met(other, evidence) {
                    return false;
                }
            }
        }
    }
    command_unmet
}

/// Deterministic contract status handed to the LLM critic as authoritative fact,
/// so it cannot invent a required marker or claim a met condition is missing.
fn contract_facts(
    conditions: &[crate::completion_engine::CompletionCondition],
    evidence: &str,
) -> String {
    let mut met: Vec<String> = Vec::new();
    let mut unmet: Vec<String> = Vec::new();
    for c in conditions {
        if matches!(c, crate::completion_engine::CompletionCondition::MinBeliefScore(_)) {
            continue;
        }
        let label = format!("{:?}", c);
        if crate::cortical::contract_advance::condition_is_met(c, evidence) {
            met.push(label);
        } else {
            unmet.push(label);
        }
    }
    format!(
        "\n[CONTRACT FACT - AUTHORITATIVE] Deterministic contract status. MET: {:?}. UNMET: {:?}. Do not claim a MET condition is missing from the evidence, and do not require a marker that is not listed here (for example ANALYSIS_OK) unless it appears in UNMET.",
        met, unmet
    )
}

/// The pre-recon veto override must fire only when a critique makes BOTH
/// a state claim (the evidence already contains what the write needs) AND
/// a sufficiency claim (no further recon is required). Either alone is
/// insufficient: a critique that prescribes `read_file X before writing Y`
/// is a directive for MORE work, not a false claim that work is done.
///
/// Pre-fix, any mention of `read_file`, `search_code`, `prior evidence`,
/// `before writing`, `information gathering`, or `without prior evidence`
/// was sufficient to fire the override. Every observed firing across two
/// runs was a false positive.
fn has_physical_read_in_own_evidence(local_evidence: &str, path: &str) -> bool {
    let stripped = crate::cortical::util::strip_read_bodies_for_markers(local_evidence);
    let own = crate::evidence_markers::own_evidence(&stripped);
    let expected = path.trim();
    own.lines().any(|l| {
        if let Some(rest) = l.trim_start().strip_prefix("[READ_OK]") {
            crate::evidence_paths::paths_equivalent(rest.trim(), expected)
        } else if let Some(rest) = l.trim_start().strip_prefix("[READ_CHUNK_OK] File: ") {
            rest.split(" | ")
                .next()
                .map(|p| crate::evidence_paths::paths_equivalent(p, expected))
                .unwrap_or(false)
        } else {
            false
        }
    })
}

fn readonly_cat_target(command: &str) -> Option<String> {
    if command.contains('>') || command.contains('|') || command.contains(';') {
        return None;
    }
    let trimmed = command.trim();
    let (prefix_dir, cat_part) = if let Some((left, right)) = trimmed.split_once("&&") {
        let dir = left.trim().strip_prefix("cd ")?.trim().trim_matches(|c| c == '\'' || c == '"');
        (Some(dir), right.trim())
    } else {
        (None, trimmed)
    };
    let rest = cat_part.strip_prefix("cat ")?.trim();
    if rest.is_empty() || rest.contains(char::is_whitespace) || rest.starts_with('-') {
        return None;
    }
    let file = rest.trim_matches(|c| c == '\'' || c == '"');
    Some(match prefix_dir {
        Some(dir) if !file.starts_with('/') => format!("{}/{}", dir.trim_end_matches('/'), file),
        _ => file.to_string(),
    })
}

#[cfg(test)]
mod anti_redundant_read_override_tests {
    use super::{has_physical_read_in_own_evidence, readonly_cat_target};

    #[test]
    fn lineage_read_ok_does_not_count_as_own_physical_read() {
        let ev = concat!(
            "[DAG LINEAGE INHERITED EVIDENCE sha256:abc]\n",
            "[READ_OK] glm-5.3-flash-from-scratch/glm53_flash/vision.py\n",
            "[DAG LINEAGE COMPLETE sha256:abc]\n",
            "[ACTION FAILED] OS rejected action: pytest failed\n",
        );
        assert!(!has_physical_read_in_own_evidence(
            ev,
            "glm-5.3-flash-from-scratch/glm53_flash/vision.py"
        ));
        let with_own =
            format!("{}[READ_OK] glm-5.3-flash-from-scratch/glm53_flash/vision.py\n", ev);
        assert!(has_physical_read_in_own_evidence(
            &with_own,
            "glm-5.3-flash-from-scratch/glm53_flash/vision.py"
        ));
    }

    #[test]
    fn extracts_readonly_cat_target_with_cd() {
        assert_eq!(
            readonly_cat_target(
                "cd /root/AthenaFusionX/glm-5.3-flash-from-scratch && cat glm53_flash/vision.py"
            )
            .as_deref(),
            Some("/root/AthenaFusionX/glm-5.3-flash-from-scratch/glm53_flash/vision.py")
        );
        assert!(readonly_cat_target("cat a.py && rm b.py").is_none());
    }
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
mod contract_fact_tests {
    use super::{contract_facts, is_required_verification_command};
    use crate::agent_protocol::AgentAction;
    use crate::completion_engine::CompletionCondition as CC;

    const CMD: &str = "python3 -c \"import math_ops; print(math_ops.divide(10, 0))\"";
    const PATCHED: &str =
        "[PATCH_FUNCTION_OK] math_ops.py:divide\nUpdated function 'divide' in math_ops.py\n";

    fn run(c: &str) -> AgentAction {
        serde_json::from_value(serde_json::json!({"type": "execute_command", "command": c}))
            .expect("execute_command JSON must deserialize as AgentAction")
    }

    fn compound() -> Vec<CC> {
        vec![CC::PatchMarkerAcquired, CC::CommandExecutionVerified { command: CMD.to_string() }]
    }

    #[test]
    fn required_command_is_bypassed_only_after_the_patch_landed() {
        assert!(!is_required_verification_command(&compound(), "", &run(CMD)));
        assert!(is_required_verification_command(&compound(), PATCHED, &run(CMD)));
    }

    #[test]
    fn whitespace_differences_do_not_matter() {
        let spaced = "python3  -c \"import math_ops; print(math_ops.divide(10, 0))\"";
        assert!(is_required_verification_command(&compound(), PATCHED, &run(spaced)));
    }

    #[test]
    fn a_different_command_is_never_bypassed() {
        assert!(!is_required_verification_command(&compound(), PATCHED, &run("rm -rf /tmp/x")));
    }

    #[test]
    fn command_only_contract_bypasses_its_exact_command() {
        let conds = vec![CC::CommandExecutionVerified { command: CMD.to_string() }];
        assert!(is_required_verification_command(&conds, "", &run(CMD)));
    }

    #[test]
    fn non_command_actions_are_never_bypassed() {
        let read: AgentAction =
            serde_json::from_value(serde_json::json!({"type": "read_file", "path": "math_ops.py"}))
                .expect("read_file JSON must deserialize as AgentAction");
        assert!(!is_required_verification_command(&compound(), PATCHED, &read));
    }

    #[test]
    fn contract_facts_list_met_and_unmet_and_skip_the_belief_threshold() {
        let conds = vec![CC::PatchMarkerAcquired, CC::MinBeliefScore(0.65)];
        let out = contract_facts(&conds, PATCHED);
        assert!(out.contains("MET: [\"PatchMarkerAcquired\"]"), "{out}");
        assert!(out.contains("UNMET: []"), "{out}");
        assert!(!out.contains("MinBeliefScore"), "{out}");
    }
}

#[cfg(test)]
mod critic_normalize_tests {
    use super::is_required_verification_command;
    use crate::agent_protocol::AgentAction;
    use crate::completion_engine::CompletionCondition as CC;

    #[test]
    fn normalize_strips_report_suffix_like_cmd_match() {
        assert_eq!(
            super::normalize_cmd("find X | wc -l and report stdout."),
            crate::cmd_match::normalize_cmd("find X | wc -l"),
        );
    }

    #[test]
    fn suffixed_contract_command_bypasses_critic_for_bare_action() {
        // Regression for the class of failure where the contract carries
        // "and report stdout." (from directive phrasing) but the action's
        // command is bare. The bypass must fire so the critic is skipped
        // and the contract-required command runs.
        let conditions = vec![CC::CommandExecutionVerified {
            command: "find X | wc -l and report stdout.".to_string(),
        }];
        let evidence = "";
        let action = AgentAction::ExecuteCommand {
            _thought_process: None,
            command: "find X | wc -l".to_string(),
            reasoning: "test".to_string(),
            confidence: 1.0,
        };
        assert!(
            is_required_verification_command(&conditions, evidence, &action),
            "critic bypass must accept the bare command when the contract \
             carries a directive suffix"
        );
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

pub(crate) fn is_write_phase_citation_lookup(
    session: &EpistemicSession,
    actions: &[AgentAction],
) -> bool {
    if session.contract.required_artifact_paths.is_empty() || actions.len() != 1 {
        return false;
    }
    let cleaned = super::strategize::strip_read_bodies_for_markers(&session.local_evidence);
    let since = cleaned.rfind("[WRITE_OK]").unwrap_or(0);
    let tail = &cleaned[since..];
    let has_fb = tail.contains("[WRITE_TRUNCATION]") || tail.contains("[CRITIC_VETO]");
    has_fb
        && match &actions[0] {
            AgentAction::ReadFileChunk { _thought_process: None, path, start_line, .. } => {
                std::path::Path::new(path).exists()
                    && !session.local_evidence.contains(&format!(
                        "[READ_CHUNK_OK] File: {} | Lines {}-",
                        path, start_line
                    ))
            }
            AgentAction::ReadFunction { _thought_process: None, path, .. }
            | AgentAction::SearchCode { _thought_process: None, path, .. } => {
                std::path::Path::new(path).exists()
            }
            AgentAction::ExecuteCommand { _thought_process: None, command, .. } => {
                let cmd = command.trim();
                let lc = cmd.to_ascii_lowercase();
                crate::cortical::read_only_gate::is_read_only_safe_command(cmd)
                    && (lc.contains("grep ")
                        || lc.starts_with("rg ")
                        || lc.contains(" rg ")
                        || lc.starts_with("nl ")
                        || lc.starts_with("sed -n"))
                    && !session.local_evidence.contains(&format!("[CMD_OK] Command: {}", cmd))
            }
            _ => false,
        }
}

#[cfg(test)]
mod citation_lookup_bypass_tests {
    use super::is_write_phase_citation_lookup;
    use crate::agent_protocol::AgentAction;
    use crate::cognition::epistemic_session::EpistemicSession;

    #[test]
    fn bypasses_fresh_lookup_and_blocks_dups_or_writes() {
        let tmp = std::env::temp_dir().join(format!("af_crit_lk_{}.rs", std::process::id()));
        let _ = std::fs::write(&tmp, "fn ok() {}\n");
        let p = tmp.to_string_lossy().to_string();
        let mut s = EpistemicSession::new("Read src/lib.rs and write audit.md");
        let mk_chunk = || AgentAction::ReadFileChunk {
            _thought_process: None,
            path: p.clone(),
            start_line: 1,
            max_lines: 20,
            reasoning: "check".into(),
        };
        let mk_grep = || AgentAction::ExecuteCommand {
            _thought_process: None,
            command: format!("grep -n ok {}", p),
            reasoning: "line".into(),
            confidence: 0.9,
        };
        let search = AgentAction::SearchCode {
            _thought_process: None,
            path: p.clone(),
            query: "ok".into(),
            reasoning: "find".into(),
        };
        let bad = AgentAction::ExecuteCommand {
            _thought_process: None,
            command: "cat << 'EOF' > audit.md".into(),
            reasoning: "bad".into(),
            confidence: 0.9,
        };
        let write = AgentAction::WriteFile {
            _thought_process: None,
            path: "audit.md".into(),
            content: "x".into(),
            reasoning: "w".into(),
            confidence: 0.9,
        };
        assert!(!is_write_phase_citation_lookup(&s, &[mk_grep()]));
        s.local_evidence.push_str("\n[CRITIC_VETO] fix lines\n");
        assert!(is_write_phase_citation_lookup(&s, &[mk_chunk()]));
        assert!(is_write_phase_citation_lookup(&s, &[search]));
        assert!(is_write_phase_citation_lookup(&s, &[mk_grep()]));
        assert!(!is_write_phase_citation_lookup(&s, &[bad]));
        assert!(!is_write_phase_citation_lookup(&s, &[write]));
        assert!(!is_write_phase_citation_lookup(&s, &[mk_chunk(), mk_grep()]));
        s.local_evidence.push_str(&format!("\n[READ_CHUNK_OK] File: {} | Lines 1-20\n", p));
        assert!(!is_write_phase_citation_lookup(&s, &[mk_chunk()]));
        s.local_evidence.push_str(&format!("\n[CMD_OK] Command: grep -n ok {}\n", p));
        assert!(!is_write_phase_citation_lookup(&s, &[mk_grep()]));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn requires_artifact_and_resets_after_clean_write() {
        let tmp = std::env::temp_dir().join(format!("af_crit_rst_{}.rs", std::process::id()));
        let _ = std::fs::write(&tmp, "fn ok() {}\n");
        let p = tmp.to_string_lossy().to_string();
        let mk_grep = || AgentAction::ExecuteCommand {
            _thought_process: None,
            command: format!("grep -n ok {}", p),
            reasoning: "line".into(),
            confidence: 0.9,
        };
        let mut ro = EpistemicSession::new("Read-only audit of src/lib.rs");
        ro.local_evidence.push_str("\n[WRITE_TRUNCATION] bad\n");
        assert!(!is_write_phase_citation_lookup(&ro, &[mk_grep()]));
        let mut s = EpistemicSession::new("Read src/lib.rs and write audit.md");
        s.local_evidence.push_str("\n[WRITE_TRUNCATION] bad\n");
        assert!(is_write_phase_citation_lookup(&s, &[mk_grep()]));
        s.local_evidence.push_str("\n[WRITE_OK] audit.md\n");
        assert!(!is_write_phase_citation_lookup(&s, &[mk_grep()]));
        let _ = std::fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod critic_condense_tests {
    use super::{condense_critic_evidence, verification_read_pending};

    #[test]
    fn stub_header_does_not_elide_raw_read_body() {
        let ev = "[READ_OK] r.md\nFULL FILE CONTENT:\nbody line\n[READ_OK] r.md\n[PROPOSITION] r.md -> Defined symbols: File read (1 lines)\n";
        let out = condense_critic_evidence(ev);
        assert!(out.contains("body line"), "{out}");
    }

    #[test]
    fn verification_read_is_pending_after_each_rewrite() {
        let p = "r.md";
        assert!(!verification_read_pending("", p));
        assert!(verification_read_pending("[WRITE_OK] r.md\n", p));
        assert!(!verification_read_pending("[WRITE_OK] r.md\n[READ_OK] r.md\n", p));
        // The last-run bug: rewrite after a read-back must need a new read.
        assert!(verification_read_pending("[WRITE_OK] r.md\n[READ_OK] r.md\n[WRITE_OK] r.md\n", p));
        assert!(!verification_read_pending("[READ_OK] r.md\n", p));
    }

    #[test]
    fn newest_read_of_a_path_survives_and_older_is_elided() {
        let ev = "[READ_OK] a.md\nFULL FILE CONTENT:\nold body\n[PROPOSITION] a.md -> File read (36 lines)\n[CMD_OK] Command: ls\n[READ_OK] a.md\nFULL FILE CONTENT:\nnew body\n";
        let out = condense_critic_evidence(ev);
        assert!(!out.contains("old body"), "{out}");
        assert!(!out.contains("36 lines"), "{out}");
        assert!(out.contains("new body"), "{out}");
        assert!(out.contains("[CMD_OK] Command: ls"), "{out}");
    }

    #[test]
    fn read_before_a_later_write_is_elided() {
        let ev = "[READ_OK] a.md\nFULL FILE CONTENT:\nstale draft\n[WRITE_OK] a.md\n";
        let out = condense_critic_evidence(ev);
        assert!(!out.contains("stale draft"), "{out}");
        assert!(out.contains("[WRITE_OK] a.md"), "{out}");
    }

    #[test]
    fn only_the_newest_veto_keeps_its_body() {
        let ev = "[CRITIC_VETO] first veto\nold detail\n[CMD_OK] Command: ls\n[CRITIC_VETO] second veto\nnew detail\n";
        let out = condense_critic_evidence(ev);
        assert!(!out.contains("old detail"), "{out}");
        assert!(out.contains("older veto elided"), "{out}");
        assert!(out.contains("new detail"), "{out}");
    }

    #[test]
    fn other_paths_and_lowercase_brackets_are_untouched() {
        let ev = "[READ_OK] a.md\nbody a\n[READ_OK] b.md\n[workspace]\nmembers = []\n";
        let out = condense_critic_evidence(ev);
        assert!(out.contains("body a"), "{out}");
        assert!(out.contains("[workspace]"), "{out}");
        assert!(out.contains("members = []"), "{out}");
    }
}

/// Mission-mandated terminator lines are not prose; strip them so the
/// punctuation check sees the last real sentence.
fn strip_report_terminators(mut s: &str) -> &str {
    loop {
        let t = s.trim_end();
        let unwrapped = t.trim_end_matches(['*', '_', '`']);
        let next = ["END OF REPORT", "ANALYSIS_OK"].iter().find_map(|m| {
            let rest = unwrapped.strip_suffix(m)?;
            let mut cleaned = rest.trim_end_matches(['*', '_', '`']).trim_end();
            while let Some((head, tail_line)) = cleaned.rsplit_once('\n') {
                if matches!(
                    tail_line.trim(),
                    "" | "---" | "***" | "___" | "===" | "**" | "*" | "__" | "_"
                ) {
                    cleaned = head.trim_end();
                } else {
                    break;
                }
            }
            (!cleaned.is_empty()).then_some(cleaned)
        });
        match next {
            Some(n) => s = n,
            None => return t,
        }
    }
}

#[cfg(test)]
mod terminator_tests {
    use super::strip_report_terminators as strip;

    #[test]
    fn strips_end_of_report() {
        assert_eq!(strip("Findings.\nEND OF REPORT\n"), "Findings.");
    }
    #[test]
    fn strips_both_in_either_order() {
        assert_eq!(strip("Findings.\nANALYSIS_OK\nEND OF REPORT"), "Findings.");
        assert_eq!(strip("Findings.\nEND OF REPORT\nANALYSIS_OK"), "Findings.");
    }
    #[test]
    fn strips_markdown_wrapped_terminator_and_rule() {
        assert_eq!(strip("Findings.\n\n---\n\n**END OF REPORT"), "Findings.");
        assert_eq!(strip("Findings.\n\n**END OF REPORT**"), "Findings.");
        assert_eq!(strip("cut off **"), "cut off **");
        assert_eq!(strip("cut off\n---\n**END OF REPORT"), "cut off");
    }
    #[test]
    fn truncated_report_is_left_alone_so_punctuation_check_fails_it() {
        assert_eq!(strip("cut off mid"), "cut off mid");
        assert_eq!(strip("cut off mid\nEND OF REPORT"), "cut off mid");
    }

    #[test]
    fn post_failure_repair_pending_tracks_test_and_conformance_failures() {
        let ev_after_pytest_fail = "[WRITE_OK] glm/tests/test_vision_unit.py\n[ACTION FAILED] OS rejected action: Command failed with status: exit status: 1\n[READ_OK] glm/tests/test_vision_unit.py\n";
        assert!(super::post_failure_code_repair_pending(
            ev_after_pytest_fail,
            "glm/tests/test_vision_unit.py"
        ));
        assert!(!super::post_failure_code_repair_pending(
            ev_after_pytest_fail,
            "analysis_report.txt"
        ));

        let ev_after_replace = format!(
            "{}[REPLACE_LINES_OK] Replaced lines 1-10 in glm/tests/test_vision_unit.py\n",
            ev_after_pytest_fail
        );
        assert!(!super::post_failure_code_repair_pending(
            &ev_after_replace,
            "glm/tests/test_vision_unit.py"
        ));

        let ev_conf = "[WRITE_OK] glm/tests/test_vision_unit.py\n[WRITE_CONFORMANCE_FAILED] The file `glm/tests/test_vision_unit.py`: syntax error\n";
        assert!(super::post_failure_code_repair_pending(ev_conf, "glm/tests/test_vision_unit.py"));
    }
}

fn extract_py_fn_for_critic(src: &str, fn_name: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let p_sync = format!("def {}(", fn_name);
    let p_async = format!("async def {}(", fn_name);
    let Some(start) = lines.iter().position(|l| {
        let tr = l.trim_start();
        tr.starts_with(&p_sync) || tr.starts_with(&p_async)
    }) else {
        return String::new();
    };
    let indent = lines[start].len() - lines[start].trim_start().len();
    let mut end = start + 1;
    while end < lines.len() {
        let tr = lines[end].trim_start();
        if !tr.is_empty() && !tr.starts_with('#') && (lines[end].len() - tr.len()) <= indent {
            break;
        }
        end += 1;
    }
    lines[start..end].join("\n")
}

fn preceded_by_negation(prefix: &str) -> bool {
    let p = prefix.trim_end();
    [
        "no",
        "zero",
        "0",
        "without",
        "without any",
        "free of",
        "neither",
        "nor",
        "never",
        "not",
        "not any",
    ]
    .iter()
    .any(|neg| {
        p.strip_suffix(neg).is_some_and(|before| {
            before
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric())
        })
    })
}

pub(crate) fn critic_prose_signals_unverified(critic_text: &str) -> bool {
    let t = critic_text.to_ascii_lowercase();
    [
        "must verify",
        "need to verify",
        "needs verification",
        "not verified",
        "is unverified",
        "are unverified",
        "was unverified",
        "were unverified",
        "remains unverified",
        "remain unverified",
        "still unverified",
        "unverified claim",
        "unverified symbol",
        "unverified line",
        "unverified citation",
        "unverified file",
        "unverified path",
        "unverified statement",
        "unverified assertion",
        "cannot confirm",
        "unable to verify",
        "have not verified",
        "haven't verified",
    ]
    .iter()
    .any(|p| {
        t.match_indices(p)
            .any(|(idx, _)| !preceded_by_negation(&t[..idx]))
    })
}

#[cfg(test)]
mod halt_barrier_prose_tests {
    use super::critic_prose_signals_unverified;

    #[test]
    fn allows_positive_summary_naming_unverified_areas() {
        let ok = concat!(
            "The proposal is valid. Test coverage assessment, ",
            "and unverified areas/gaps identified. Ready for halt."
        );
        assert!(!critic_prose_signals_unverified(ok));
        assert!(critic_prose_signals_unverified("Symbol foo_bar is unverified against evidence."));
        assert!(critic_prose_signals_unverified("Critic must verify line 42 before halt."));
        assert!(!critic_prose_signals_unverified(
            "No unverified claims, citation violations, or incomplete execution steps are present."
        ));
        assert!(critic_prose_signals_unverified(
            "No, symbol foo is unverified."
        ));
    }
}

fn critic_unavailable_must_re_strategize(actions: &[AgentAction]) -> bool {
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


fn critic_override_signals(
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
