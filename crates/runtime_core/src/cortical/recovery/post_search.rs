use crate::cognition::epistemic_session::EpistemicSession;
use crate::cortical_loop::CorticalLoop;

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
}

#[cfg(test)]
mod halt_guard_tests {
    #[test]
    fn post_search_expansion_has_halt_guard() {
        let source = include_str!("post_search.rs").split("#[cfg(test)]").next().unwrap_or("");
        assert!(
            source.contains(
                r#"if active_strategy == "halt" || active_strategy.starts_with("halt:") {"#
            ),
            "apply_post_search_expansion must short-circuit on a halt strategy"
        );
    }
}
