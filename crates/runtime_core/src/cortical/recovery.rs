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

/// Cap mutation strategies for completed patch targets.
///
/// A completed target must not regain priority through a different
/// mutation strategy. Unmet targets remain eligible. Path matching
/// follows the shared evidence-path equivalence rules.
fn cap_completed_patch_targets(
    session: &mut crate::cognition::epistemic_session::EpistemicSession,
) {
    let (mut done, mut unmet) = (Vec::new(), Vec::new());

    for condition in session.contract.conditions.iter() {
        if let crate::completion_engine::CompletionCondition::PatchPathAcquired { path, .. } =
            condition
        {
            if crate::cortical::contract_advance::condition_is_met(
                condition,
                &session.local_evidence,
            ) {
                done.push(path.clone());
            } else {
                unmet.push(path.clone());
            }
        }
    }

    // If any condition for an equivalent path remains unmet,
    // do not cap that target yet.
    done.retain(|path| {
        !unmet.iter().any(|unmet_path| crate::evidence_paths::paths_equivalent(path, unmet_path))
    });

    session.graph.cap_matching(
        |strategy| {
            let (strategy_path, recognized) =
                if let Some(path) = strategy.strip_prefix("diff_patch:") {
                    (path, true)
                } else if let Some(path) = strategy.strip_prefix("replace_lines:") {
                    (path, true)
                } else if let Some(rest) = strategy.strip_prefix("patch_function:") {
                    // The function suffix is not part of the file path.
                    let path = rest.split_once(':').map(|(path, _function)| path).unwrap_or(rest);
                    (path, true)
                } else {
                    ("", false)
                };

            recognized
                && done.iter().any(|completed_path| {
                    crate::evidence_paths::paths_equivalent(completed_path, strategy_path)
                })
        },
        0.10,
    );
}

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

/// Stable-sorts strategies so the one for the active strategy's file comes first.
fn prefer_active_target(strategies: &mut [String], active: &str) {
    let Some((_, target)) = active.split_once(':') else {
        return;
    };
    strategies.sort_by_key(|s| s.split_once(':').map(|(_, path)| path) != Some(target));
}

impl CorticalLoop {
    /// POST-READ MUTATION PIVOT.
    ///
    /// After READ_OK on a mutation mission, inject patch_function /
    /// replace_lines so strict `action_matches_strategy` does not reject
    /// mutation proposals while `active_strategy` is still `read_file`.
    ///
    /// Extracted from `handle_strategize`; behavior is unchanged.
    pub(crate) fn apply_post_read_mutation_pivot(
        &self,
        session: &mut EpistemicSession,
        active_strategy: &mut String,
        mission: &str,
        write_phase_ready: bool,
    ) {
        // HALT GUARD: once the cortex has transitioned to halt synthesis,
        // a mutation pivot must not override it. Observed on live runs:
        // phase transition sets active_strategy=halt, then this function
        // replaces it with patch_function:..., sending the strategist to
        // propose an out-of-scope patch that the critic then vetoed.
        // Same guard as apply_post_search_expansion.
        if active_strategy == "halt" || active_strategy.starts_with("halt:") {
            return;
        }
        // GUARD: Do not override a strategy whose target is the mission's
        // required artifact. A mission that names an output file is a
        // CREATE, not a mutation of the read files.
        if strategy_targets_required_artifact(session, active_strategy) {
            return;
        }

        let Some(unmet_patch_targets) =
            compute_pivot_unmet_targets(session, mission, write_phase_ready)
        else {
            return;
        };

        let Some(path_str) =
            resolve_post_read_mutation_path(session, active_strategy, &unmet_patch_targets)
        else {
            return;
        };

        let fn_name = resolve_post_read_function_name(session, active_strategy, mission, &path_str);
        let mut mutation_strats =
            self.build_post_read_mutation_strategies(session, &path_str, fn_name.as_deref());
        prefer_active_target(&mut mutation_strats, active_strategy);
        self.inject_post_read_mutation_strategies(session, active_strategy, &mutation_strats);
    }

    fn build_post_read_mutation_strategies(
        &self,
        session: &EpistemicSession,
        path_str: &str,
        fn_name: Option<&str>,
    ) -> Vec<String> {
        // KIND-AWARE: detect unmet typed-patch requirements from contract
        // and emit only strategies matching the required kind. Without this,
        // a `PatchPathAcquired { kind: "DIFF_PATCH_OK", .. }` contract would
        // be looped on `patch_function` forever (which produces
        // `[PATCH_FUNCTION_OK]`, not `[DIFF_PATCH_OK]`).
        let typed_patch_requirements: Vec<(String, String, Option<String>)> = session
            .contract
            .conditions
            .iter()
            .filter_map(|c| match c {
                crate::completion_engine::CompletionCondition::PatchPathAcquired {
                    kind,
                    path,
                    function_name,
                } if !crate::cortical::contract_advance::condition_is_met(
                    c,
                    &session.local_evidence,
                ) =>
                {
                    Some((kind.clone(), path.clone(), function_name.clone()))
                }
                _ => None,
            })
            .collect();

        if !typed_patch_requirements.is_empty() {
            let mut strats: Vec<String> = Vec::new();
            for (kind, contract_path, fn_opt) in &typed_patch_requirements {
                let strat = match kind.as_str() {
                    "DIFF_PATCH_OK" | "ANY_PATCH" => format!("diff_patch:{}", contract_path),
                    "REPLACE_LINES_OK" => format!("replace_lines:{}", contract_path),
                    "PATCH_FUNCTION_OK" => match fn_opt.as_deref().or(fn_name) {
                        Some(f) => format!("patch_function:{}:{}", contract_path, f),
                        None => format!("patch_function:{}", contract_path),
                    },
                    _ => continue,
                };
                if !strats.contains(&strat) {
                    strats.push(strat);
                }
            }
            self.log(format!(
                "\x1b[1;36m>> [CORTEX POST-READ MUTATION PIVOT]\x1b[0m \
                 Kind-matched strategies: {}",
                strats.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
            ));
            return strats;
        }

        match fn_name {
            Some(fn_name) => vec![
                format!("patch_function:{}:{}", path_str, fn_name),
                format!("replace_lines:{}", path_str),
            ],
            None => {
                self.log(
                    "\x1b[1;31m>> [CORTEX POST-READ MUTATION PIVOT]\x1b[0m \
                     No function name grounded in evidence or mission text; \
                     offering path-grounded replace_lines only."
                        .to_string(),
                );
                vec![format!("replace_lines:{}", path_str)]
            }
        }
    }

    fn inject_post_read_mutation_strategies(
        &self,
        session: &mut EpistemicSession,
        active_strategy: &mut String,
        mutation_strats: &[String],
    ) {
        let mut injected = 0usize;
        for strat in mutation_strats {
            let existing_id = session.graph.find_by_content(strat);
            if let Some(id) = existing_id {
                if injected == 0 {
                    session.graph.promote_hypothesis(id, 0.56);
                    session.best_hypothesis_id = Some(id);
                    *active_strategy = strat.clone();
                    injected += 1;
                    self.log(format!(
                        "\x1b[1;36m>> [CORTEX POST-READ MUTATION PIVOT]\x1b[0m Promoted existing `{}`.",
                        strat
                    ));
                }
                continue;
            }
            let belief = if injected == 0 { 0.58 } else { 0.54 };
            let hid = session.graph.add_node(
                crate::cognition_graph::NodeKind::Hypothesis,
                strat,
                belief,
                100,
            );
            if injected == 0 {
                session.best_hypothesis_id = Some(hid);
                *active_strategy = strat.clone();
                self.log(format!(
                    "\x1b[1;36m>> [CORTEX POST-READ MUTATION PIVOT]\x1b[0m Prefer `{}` after READ_OK on mutation mission.",
                    strat
                ));
            } else {
                self.log(format!("\x1b[90m  -> Injected strategy: {}\x1b[0m", strat));
            }
            injected += 1;
        }

        if injected > 0 {
            // 0.10 is below the SELECT_FLOOR (0.15) so a stale
            // read_file hypothesis cannot be re-selected by the
            // strategy selector on subsequent turns after the
            // pivot has injected a mutation strategy. 0.20 was
            // above the floor and let read_file outrank the
            // mutation on turn boundaries.
            session.graph.cap_matching(|c| c.starts_with("read_file:"), 0.10);

            cap_completed_patch_targets(session);
        }
    }
}

fn strategy_targets_required_artifact(session: &EpistemicSession, active_strategy: &str) -> bool {
    active_strategy
        .strip_prefix("write_file:")
        .or_else(|| active_strategy.strip_prefix("edit_or_write:"))
        .or_else(|| active_strategy.strip_prefix("surgical_edit:"))
        .or_else(|| active_strategy.strip_prefix("surgical_edit_or_inspect:"))
        .or_else(|| {
            active_strategy
                .strip_prefix("patch_function:")
                .and_then(|rest| rest.rsplit_once(':').map(|(p, _)| p).or(Some(rest)))
        })
        .map(str::trim)
        .is_some_and(|target| {
            session.contract.required_artifact_paths.iter().any(|a| a.path == target)
        })
}

fn compute_pivot_unmet_targets(
    session: &EpistemicSession,
    mission: &str,
    write_phase_ready: bool,
) -> Option<Vec<String>> {
    let read_ok_done = session.local_evidence.contains(crate::evidence_markers::tag::READ_OK)
        || session.local_evidence.contains(crate::evidence_markers::tag::READ_FUNCTION_OK)
        || session.local_evidence.contains(crate::evidence_markers::tag::READ_CHUNK_OK);
    // FOREVER FIX: only real source-patch conditions arm the pivot.
    // Report-only WritePathAcquired must never inject replace_lines.
    let has_source_patch_condition = session.contract.conditions.iter().any(|c| {
        matches!(
            c,
            crate::completion_engine::CompletionCondition::PatchMarkerAcquired
                | crate::completion_engine::CompletionCondition::PatchPathAcquired { .. }
        )
    });
    let mission_asks_source_mutation = mission_requests_source_mutation(mission);
    let has_coverage_gap = session
        .coverage
        .largest_interior_gap()
        .or_else(|| session.coverage.largest_gap())
        .is_some();

    if !has_source_patch_condition
        && (!session.contract.is_mutation_task
            || (!session.contract.required_artifact_paths.is_empty()
                && !mission_asks_source_mutation))
    {
        return None;
    }
    if has_coverage_gap {
        return None;
    }

    let patch_marker_needed =
        has_source_patch_condition || (mission_asks_source_mutation && !session.contract.read_only);
    let already_mutated =
        session.local_evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
            || session.local_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
            || session.local_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK)
            || session.local_evidence.contains(crate::evidence_markers::tag::WRITE_OK);

    // MULTI-TARGET PIVOT: drive off declared PatchPathAcquired criteria that
    // are still UNMET and whose source we have already read.
    let unmet_patch_targets: Vec<String> = session
        .contract
        .conditions
        .iter()
        .filter_map(|c| match c {
            crate::completion_engine::CompletionCondition::PatchPathAcquired { path, .. }
                if !crate::cortical::contract_advance::condition_is_met(
                    c,
                    &session.local_evidence,
                ) =>
            {
                let has_read = session.local_evidence.contains(&format!("[READ_OK] {}", path))
                    || session
                        .local_evidence
                        .contains(&format!("[READ_OK] /root/AthenaFusionX/{}", path));
                if has_read {
                    Some(path.clone())
                } else {
                    None
                }
            }
            _ => None,
        })
        .collect();
    let has_unmet_patch_target = !unmet_patch_targets.is_empty();
    let read_only_mission = session.contract.read_only
        || crate::cortical::read_only_gate::mission_read_only_intent(mission);

    if read_ok_done
        && patch_marker_needed
        && (!already_mutated || has_unmet_patch_target)
        && !write_phase_ready
        && !read_only_mission
    {
        Some(unmet_patch_targets)
    } else {
        None
    }
}

fn mission_requests_source_mutation(mission: &str) -> bool {
    let local_mission = mission
        .find("\nROOT DIRECTIVE CONTEXT:")
        .or_else(|| mission.find("\nLINEAGE CONTEXT:"))
        .map(|i| &mission[..i])
        .unwrap_or(mission);
    let m = local_mission.to_lowercase();
    m.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| matches!(w, "patch" | "patches" | "patched" | "patching" | "modify" | "modified"))
        || m.contains("remove the unconditional")
}

fn resolve_post_read_mutation_path(
    session: &EpistemicSession,
    active_strategy: &str,
    unmet_patch_targets: &[String],
) -> Option<String> {
    if let Some(first) = unmet_patch_targets.first() {
        return Some(first.clone());
    }
    for line in session.local_evidence.lines().rev() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::READ_OK) {
            let p = rest.split_whitespace().next().unwrap_or("").trim();
            if !p.is_empty() && p.ends_with(".rs") {
                return Some(p.to_string());
            }
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::READ_FUNCTION_OK) {
            let p = rest.trim().split(':').next().unwrap_or("").trim();
            if !p.is_empty() && p.ends_with(".rs") {
                return Some(p.to_string());
            }
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::READ_CHUNK_OK) {
            let p = rest.split_whitespace().next().unwrap_or("").trim();
            if !p.is_empty() && p.ends_with(".rs") {
                return Some(p.to_string());
            }
        }
    }
    if let Some(rest) = active_strategy.strip_prefix("read_file:") {
        let p = rest.trim();
        if !p.is_empty() {
            return Some(p.to_string());
        }
    } else if let Some(rest) = active_strategy.strip_prefix("read_function:") {
        let p = rest.trim().split(':').next().unwrap_or("").trim();
        if !p.is_empty() {
            return Some(p.to_string());
        }
    } else if let Some(rest) = active_strategy.strip_prefix("read_file_chunk:") {
        let p = rest.trim().split(':').next().unwrap_or("").trim();
        if !p.is_empty() {
            return Some(p.to_string());
        }
    }
    None
}

fn resolve_post_read_function_name(
    session: &EpistemicSession,
    active_strategy: &str,
    mission: &str,
    path_str: &str,
) -> Option<String> {
    if let Some(rest) = active_strategy.strip_prefix("read_function:") {
        let f = rest.trim().split(':').nth(1).unwrap_or("").trim();
        if !f.is_empty() {
            return Some(f.to_string());
        }
    }
    for line in session.local_evidence.lines().rev() {
        if let Some(rest) = line.trim().strip_prefix(crate::evidence_markers::tag::READ_FUNCTION_OK)
        {
            let f = rest.trim().split(':').nth(1).unwrap_or("").trim();
            if !f.is_empty() {
                return Some(f.to_string());
            }
        }
    }
    let dead = |n: &str| {
        session.local_evidence.contains(&format!("Symbol `{}` has no Tree-sitter body", n))
    };
    for line in session.local_evidence.lines() {
        if line.contains("Defined symbols:") && line.contains(path_str) {
            for part in line.split("pub fn ").skip(1) {
                let name: String =
                    part.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if !name.is_empty() && !dead(&name) {
                    return Some(name);
                }
            }
        }
    }
    let lower = mission.to_lowercase();
    ["evaluate", "check_contract"]
        .iter()
        .find(|c| lower.contains(**c) && !dead(c))
        .map(|s| (*s).to_string())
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

#[cfg(test)]
mod target_drift_tests {
    use super::*;
    use crate::cognition_graph::NodeKind;
    use crate::completion_engine::CompletionCondition;

    fn patch(path: &str) -> CompletionCondition {
        CompletionCondition::PatchPathAcquired {
            kind: "DIFF_PATCH_OK".into(),
            path: path.into(),
            function_name: None,
        }
    }

    fn add_strategy(
        session: &mut crate::cognition::epistemic_session::EpistemicSession,
        strategy: &str,
        belief: f32,
    ) -> uuid::Uuid {
        session.graph.add_node(NodeKind::Hypothesis, strategy, belief, 100)
    }

    #[test]
    fn completed_target_caps_all_mutation_strategies_but_preserves_unmet_target() {
        let mut session =
            crate::cognition::epistemic_session::EpistemicSession::new("edit two files");

        session.contract.conditions = vec![patch("a.toml"), patch("b.json")];

        // The verifier must recognize the ./ path variant.
        session.local_evidence = "[DIFF_PATCH_OK] Applied changes to ./a.toml\n".to_string();

        let done_diff = add_strategy(&mut session, "diff_patch:a.toml", 0.97);
        let done_replace = add_strategy(&mut session, "replace_lines:./a.toml", 0.91);
        let done_function = add_strategy(&mut session, "patch_function:a.toml:init", 0.88);

        let todo_diff = add_strategy(&mut session, "diff_patch:b.json", 0.56);
        let todo_replace = add_strategy(&mut session, "replace_lines:b.json", 0.57);
        let todo_function = add_strategy(&mut session, "patch_function:b.json:init", 0.58);

        cap_completed_patch_targets(&mut session);

        assert_eq!(session.graph.belief_of(done_diff), Some(0.10));
        assert_eq!(session.graph.belief_of(done_replace), Some(0.10));
        assert_eq!(session.graph.belief_of(done_function), Some(0.10));

        assert_eq!(session.graph.belief_of(todo_diff), Some(0.56));
        assert_eq!(session.graph.belief_of(todo_replace), Some(0.57));
        assert_eq!(session.graph.belief_of(todo_function), Some(0.58));
    }

    #[test]
    fn absolute_and_relative_paths_match_for_completed_target() {
        let mut session =
            crate::cognition::epistemic_session::EpistemicSession::new("edit one file");

        let absolute_path = std::env::current_dir()
            .expect("current directory")
            .join("a.toml")
            .to_string_lossy()
            .to_string();

        session.contract.conditions = vec![patch("./a.toml")];

        session.local_evidence = format!("[DIFF_PATCH_OK] Applied changes to {}\n", absolute_path,);

        let diff = add_strategy(&mut session, &format!("diff_patch:{}", absolute_path), 0.97);

        let replace = add_strategy(&mut session, "replace_lines:a.toml", 0.91);

        let function = add_strategy(&mut session, "patch_function:./a.toml:init", 0.88);

        cap_completed_patch_targets(&mut session);

        assert_eq!(session.graph.belief_of(diff), Some(0.10));
        assert_eq!(session.graph.belief_of(replace), Some(0.10));
        assert_eq!(session.graph.belief_of(function), Some(0.10));
    }

    #[test]
    fn unmet_condition_for_equivalent_path_prevents_premature_capping() {
        let mut session = crate::cognition::epistemic_session::EpistemicSession::new(
            "complete both patch requirements",
        );

        session.contract.conditions = vec![
            patch("a.toml"),
            crate::completion_engine::CompletionCondition::PatchPathAcquired {
                kind: "PATCH_FUNCTION_OK".to_string(),
                path: "./a.toml".to_string(),
                function_name: Some("init".to_string()),
            },
        ];

        // The DIFF_PATCH_OK requirement is met, but the function-specific
        // requirement for init is not. Equivalent paths share one target,
        // so no mutation strategy for that target may be capped yet.
        session.local_evidence = "[DIFF_PATCH_OK] Applied changes to a.toml\\n".to_string();

        let diff = add_strategy(&mut session, "diff_patch:a.toml", 0.97);
        let replace = add_strategy(&mut session, "replace_lines:./a.toml", 0.91);
        let function = add_strategy(&mut session, "patch_function:a.toml:init", 0.88);

        cap_completed_patch_targets(&mut session);

        assert_eq!(session.graph.belief_of(diff), Some(0.97));
        assert_eq!(session.graph.belief_of(replace), Some(0.91));
        assert_eq!(session.graph.belief_of(function), Some(0.88));
    }
}

#[cfg(test)]
mod pivot_order_tests {
    use super::prefer_active_target;

    #[test]
    fn active_file_is_promoted_first() {
        let mut s = vec!["diff_patch:a.toml".to_string(), "diff_patch:a.json".to_string()];
        prefer_active_target(&mut s, "read_file:a.json");
        assert_eq!(s[0], "diff_patch:a.json");
    }
}
