//! Deterministic pre-LLM critic gates for `CorticalLoop::handle_critic`.

use super::*;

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
    /// Deterministic protected-path gate. Returns Some(Strategize) on violation.
    pub(super) fn protected_path_gate(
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

    /// Deterministic SOURCE_REF_READ_GATE.
    /// Returns Some(Strategize) when a mutation is proposed before required sources are read.
    pub(super) fn source_ref_read_gate(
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
    pub(super) fn report_grounding_gate(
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

    pub(super) fn report_content_consistency_gate(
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
    pub(super) fn forbidden_removal_gate(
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
    pub(super) fn path_grounding_gate(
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
    pub(super) async fn semantic_support_gate(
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

    pub(super) fn repeat_veto_gate(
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
                    || t.starts_with(crate::evidence_markers::tag::ACTION_FAILED)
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
                    if t.starts_with(crate::evidence_markers::tag::CRITIC_REPEAT_VETO) {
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

    pub(super) fn patch_payload_gate(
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

    pub(super) async fn patch_mutation_fact_check(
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
                    .rfind(crate::evidence_markers::tag::CONFORMANCE_EDIT_NOTE)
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

    pub(super) fn post_failure_conformance_diagnostic_inspection(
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
                    || scope.contains(crate::evidence_markers::tag::CONFORMANCE_EDIT_NOTE);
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

    pub(super) fn should_bypass_source_ref_read(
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

    pub(super) fn should_bypass_veto_pivot_recon(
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
}

// Text a patch_function `new_body` must contain for the file's language: the
// COMPLETE function item including its signature (per-language keyword; bare
// function name for unknown languages).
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
