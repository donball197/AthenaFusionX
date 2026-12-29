//! Strategist recovery paths for the Cortex state machine.
//!
//! Extracted from `handle_strategize`. Each recovery observes a specific
//! failure mode recorded in session evidence and either pivots the active
//! strategy or injects a competing hypothesis. Behavior is unchanged.

use crate::cognition::epistemic_session::EpistemicSession;
use crate::cortical_loop::CorticalLoop;

mod patch_phase;
pub(crate) use patch_phase::grounded_patch_target;
mod substitute;
pub(crate) use substitute::{substitute_bound_command, substitute_forced_read};
mod contract_first;
mod post_read;

impl CorticalLoop {
    /// AST-UNADDRESSABLE RECOVERY (Tree-sitter body missing).
    ///
    /// When PatchFunction fails because the symbol has no Tree-sitter body,
    /// demote the dead patch_function hypothesis and pivot to read_file of
    /// the exact path named in the strategy. Do not guess a fallback path.
    /// Do not synthesize replace_lines until READ_OK evidence exists.
    pub(crate) fn apply_ast_unaddressable_recovery(
        &self,
        session: &mut EpistemicSession,
        active_strategy: &mut String,
    ) {
        let patch_function_strategy = active_strategy.starts_with("patch_function:");
        // When PatchFunction fails because the symbol has no Tree-sitter body,
        // demote the dead patch_function hypothesis and pivot to read_file of
        // the exact path named in the strategy. Do not guess a fallback path.
        // Do not synthesize replace_lines until READ_OK evidence exists.
        let tree_sitter_unaddressable = session.local_evidence.contains("has no Tree-sitter body")
            || session.local_evidence.contains("has no Tree-sitter body in Rust");

        if patch_function_strategy && tree_sitter_unaddressable {
            if let Some(h_id) = session.best_hypothesis_id {
                if session.graph.content_of(h_id).starts_with("patch_function:") {
                    session.graph.demote_hypothesis(h_id, 0.05);
                }
            }

            let path = active_strategy
                .strip_prefix("patch_function:")
                .and_then(|rest| rest.split(':').next())
                .map(str::trim)
                .filter(|p| !p.is_empty());

            if let Some(path) = path {
                let pivot_marker = format!("[AST_UNADDRESSABLE_PIVOTED]:{}", path);
                let already_pivoted = session.local_evidence.contains(&pivot_marker);

                let recon = format!("read_file:{}", path);
                let hid = session
                    .graph
                    .nodes
                    .iter()
                    .find(|(_, n)| n.content == recon)
                    .map(|(id, _)| *id)
                    .unwrap_or_else(|| {
                        session.graph.add_node(
                            crate::cognition_graph::NodeKind::Hypothesis,
                            &recon,
                            0.58,
                            100,
                        )
                    });

                // Always keep strategy/hypothesis coherent; log/mark only once.
                session.best_hypothesis_id = Some(hid);
                *active_strategy = recon;

                if !already_pivoted {
                    session.local_evidence.push('\n');
                    session.local_evidence.push_str(&pivot_marker);
                    session.local_evidence.push('\n');
                    self.log(
                        "\x1b[1;36m>> [CORTEX AST-UNADDRESSABLE RECOVERY]\x1b[0m \
                         Symbol has no Tree-sitter body; pivoting to read_file."
                            .to_string(),
                    );
                }
            } else {
                self.log(
                    "\x1b[1;31m>> [CORTEX AST-UNADDRESSABLE RECOVERY]\x1b[0m \
                     Could not parse path from patch_function strategy; recovery aborted."
                        .to_string(),
                );
            }
        }
    }
}

/// Reconnaissance strategy injected after a critic veto on a HaltDelivered-only
/// contract. Must be `search_code:<path>:<query>` so `action_matches_strategy`
/// can be satisfied by a real SearchCode action (the old space-separated
/// "... OR ..." form parsed as a bare query and could never match).
pub(crate) const HALT_VETO_RECON: &str =
    "search_code:crates/runtime_core/src:mission_completion_authorized";

impl CorticalLoop {
    /// HALT-VETO RECOVERY (HaltDelivered strategy-prefix lock fix).
    ///
    /// When the contract is solely HaltDelivered and the critic has just
    /// vetoed a halt for lack of inspection evidence, the original
    /// "halt: ..." hypothesis becomes sticky. Demote it and inject a
    /// competing reconnaissance hypothesis so the node can escape.
    ///
    /// Extracted from `handle_strategize`; behavior is unchanged.
    pub(crate) fn apply_halt_veto_recovery(&self, session: &mut EpistemicSession) {
        //
        // When the contract is solely HaltDelivered and the critic has just
        // vetoed a halt for lack of inspection evidence, the original
        // "halt: ..." hypothesis becomes sticky. Demote it and inject a
        // competing reconnaissance hypothesis so the node can escape.
        {
            let is_halt_delivered =
                session.contract.conditions.iter().any(|c| {
                    matches!(c, crate::completion_engine::CompletionCondition::HaltDelivered)
                });
            let critic_demands_inspection =
                session.local_evidence.lines().rev().take(60).any(|l| {
                    let lower = l.to_lowercase();
                    (lower.contains("critic")
                        || lower.contains("veto")
                        || lower.contains("dialectic"))
                        && (lower.contains("no source")
                            || lower.contains("not inspected")
                            || lower.contains("no [read_ok]")
                            || lower.contains("no [search")
                            || lower.contains("must search")
                            || lower.contains("mandatory first step")
                            || lower.contains("zero inspection")
                            || lower.contains("locate and read")
                            || lower.contains("first locate")
                            || lower.contains("hallucination")
                            || lower.contains("evidentiary support"))
                });
            if is_halt_delivered && critic_demands_inspection {
                if let Some(h_id) = session.best_hypothesis_id {
                    if session.graph.content_of(h_id).trim().starts_with("halt:") {
                        session.graph.demote_hypothesis(h_id, 0.05);
                    }
                }
                let recon = HALT_VETO_RECON;
                let already = session.graph.find_by_content(recon).is_some();
                if !already {
                    let hid = session.graph.add_node(
                        crate::cognition_graph::NodeKind::Hypothesis,
                        recon,
                        0.56,
                        100,
                    );
                    session.best_hypothesis_id = Some(hid);
                    self.log(
                        "\x1b[1;36m>> [CORTEX HALT-VETO RECOVERY]\x1b[0m Injected reconnaissance hypothesis after critic veto on HaltDelivered contract."
                            .to_string(),
                    );
                }
            }
        }
    }
}

impl CorticalLoop {
    /// POST-SEARCH EXPANSION (recon stall fix).
    ///
    /// After a successful SEARCH_CODE with MATCHES, inject read_file
    /// hypotheses for un-read hit paths so reconnaissance does not stall.
    ///
    /// Extracted from `handle_strategize`; behavior is unchanged.
    pub(crate) fn apply_post_search_expansion(
        &self,
        session: &mut EpistemicSession,
        active_strategy: &mut String,
        current_belief: f32,
        write_phase_ready: bool,
    ) {
        // HALT GUARD: the cortex has already decided this node is done
        // (mutation complete, reconnaissance complete, or an explicit halt
        // strategy was forced). Post-search expansion must not override a
        // terminal halt strategy by suggesting unrelated recon actions --
        // doing so pushes evidence noise into a turn the strategist should
        // only be synthesizing a halt for.
        if active_strategy == "halt" || active_strategy.starts_with("halt:") {
            return;
        }

        // GUARD: Do not override a strategy whose target is the mission's
        // required artifact. A mission that names an output file is a
        // CREATE, not a mutation of the read files.
        {
            let names_required_artifact = active_strategy
                .strip_prefix("write_file:")
                .or_else(|| active_strategy.strip_prefix("read_file:"))
                .map(str::trim)
                .is_some_and(|target| {
                    session
                        .contract
                        .required_artifact_paths
                        .iter()
                        .any(|a| crate::evidence_paths::paths_equivalent(&a.path, target))
                });
            if names_required_artifact {
                return;
            }
        }

        //
        // The deterministic parsing of SEARCH_CODE MATCHES evidence is
        // delegated to the independent reconnaissance algorithm.
        // Cortex remains the executive coordinator: it evaluates the
        // contract, creates hypotheses, assigns belief, and selects the
        // active strategy.
        // Do not let post-search expansion pivot to read_file while a
        // path-bound SearchTermAcquired/SearchMarkerAcquired condition is
        // still unmet. Otherwise a `crates` search injects a read_file
        // strategy that then blocks the required `bins` search with a
        // STRATEGY VIOLATION.
        let has_unmet_search = session.contract.conditions.iter().any(|c| {
            matches!(
                c,
                crate::completion_engine::CompletionCondition::SearchTermAcquired { .. }
                    | crate::completion_engine::CompletionCondition::SearchCheckedAcquired { .. }
                    | crate::completion_engine::CompletionCondition::SearchMarkerAcquired
            ) && !crate::cortical::contract_advance::condition_is_met(c, &session.local_evidence)
        });
        if has_unmet_search {
            return;
        }

        if !write_phase_ready
            && session.local_evidence.contains(crate::evidence_markers::tag::SEARCH_CODE_OK)
            && session.local_evidence.contains("MATCHES:")
        {
            let contract_met = crate::completion_engine::SubgoalCompletionEngine::evaluate(
                &session.contract,
                &session.local_evidence,
                current_belief,
            );

            if !contract_met {
                let unread: Vec<String> =
                    nexus_reconnaissance_algorithms::ReconnaissancePlanner::plan(
                        &session.local_evidence,
                        4,
                    )
                    .into_iter()
                    .filter_map(|strategy| strategy.strip_prefix("read_file:").map(str::to_owned))
                    .collect();

                if !unread.is_empty() {
                    for (i, path) in unread.iter().enumerate() {
                        let strat = format!("read_file:{}", path);
                        let already = session.graph.find_by_content(&strat).is_some();

                        if already {
                            continue;
                        }

                        let belief = if i == 0 { 0.56 } else { 0.53 };
                        let hid = session.graph.add_node(
                            crate::cognition_graph::NodeKind::Hypothesis,
                            &strat,
                            belief,
                            100,
                        );

                        if i == 0 {
                            session.best_hypothesis_id = Some(hid);
                            *active_strategy = strat.clone();
                            self.log(format!(
                                "\x1b[1;36m>> [CORTEX POST-SEARCH EXPANSION]\x1b[0m Prefer `{}` (search hits not yet read).",
                                strat
                            ));
                        } else {
                            self.log(format!("\x1b[90m  -> Injected strategy: {}\x1b[0m", strat));
                        }
                    }
                }
            }
        }
    }
}

impl CorticalLoop {
    /// Prevent a single failed action from driving the active hypothesis
    /// below the selection threshold. If the hypothesis was selectable
    /// before this evaluation (`pre_eval_belief >= floor`), clamp its
    /// post-evaluation score back up to the floor.
    ///
    /// This preserves anti-loop behavior -- repeated failures still decay
    /// the hypothesis through subsequent turns -- while ensuring a single
    /// `PATH_NOT_FOUND`, `[ACTION FAILED]`, or strongly negative LLM
    /// evaluation does not remove the hypothesis from the candidate set
    /// on the same turn the failure occurred. `select_best_hypothesis`
    /// filters hypotheses with `belief_score < 0.15`; without this floor
    /// one failed action can exhaust a node before it can try a different
    /// approach.
    ///
    /// The floor is not applied when the hypothesis was already below the
    /// threshold before this evaluation: a hypothesis that is already
    /// dead should not be resurrected by a single turn's accounting.
    pub(crate) fn floor_hypothesis_belief_after_failure(
        session: &mut EpistemicSession,
        h_id: uuid::Uuid,
        pre_eval_belief: f32,
        floor: f32,
    ) {
        session.graph.restore_floor(h_id, pre_eval_belief, floor);
    }

    /// Apply a direct decay to the active hypothesis's belief.
    ///
    /// This is the chokepoint for direct belief subtraction
    /// (`belief - delta`) used by strategy-violation and anti-loop
    /// pivots.
    ///
    /// F4: no floor clamp is applied. The belief may cross SELECT_FLOOR
    /// and become unselectable, which is exactly what forced-pivot
    /// callers intend. Decay never resurrects: it only floors at 0.0.
    /// The evaluation-failure rescue path remains
    /// `floor_hypothesis_belief_after_failure`.
    pub(crate) fn decay_hypothesis_belief(
        session: &mut EpistemicSession,
        h_id: uuid::Uuid,
        delta: f32,
    ) {
        let _ = session.graph.decay(h_id, delta);
    }
}

// ---------------------------------------------------------------------------
// PATCH -> VERIFY phase for compound [PatchMarkerAcquired + CommandExecutionVerified]
// contracts ("run X, patch the file so X passes, re-run X").
//
// A pinned `execute_command:` strategy narrows the strategist to exactly one
// tool (see tools::schema::tool_declarations_for_strategy), so it can never emit
// the patch the contract also requires. The phase is derived from physical
// evidence only: the latest traceback grounds the patch target, a patch marker
// moves the node to verification, and a fresh failure after the patch moves it
// back to patching.
#[cfg(test)]
mod halt_veto_recon_tests {
    use super::HALT_VETO_RECON;
    use crate::cortical::strategy_match::action_matches_strategy;
    use crate::json_parser::extract_actions;

    #[test]
    fn recon_strategy_is_satisfiable_by_a_matching_search() {
        let rest = HALT_VETO_RECON.strip_prefix("search_code:").expect("search_code prefix");
        let (path, query) = rest.split_once(':').expect("path:query form");
        let json = format!(
            r#"[{{"type":"search_code","path":"{}","query":"{}","reasoning":"t"}}]"#,
            path, query
        );
        let action = extract_actions(&json).unwrap().into_iter().next().unwrap();
        assert!(action_matches_strategy(HALT_VETO_RECON, &action));
    }
}

#[cfg(test)]
mod halt_guard_tests {
    #[test]
    fn post_search_expansion_has_halt_guard() {
        let source = include_str!("recovery.rs");
        assert!(
            source.contains(
                r#"if active_strategy == "halt" || active_strategy.starts_with("halt:") {"#
            ),
            "apply_post_search_expansion must short-circuit on a halt strategy"
        );
    }
}
