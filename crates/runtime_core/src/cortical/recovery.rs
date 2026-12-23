//! Strategist recovery paths for the Cortex state machine.
//!
//! Extracted from `handle_strategize`. Each recovery observes a specific
//! failure mode recorded in session evidence and either pivots the active
//! strategy or injects a competing hypothesis. Behavior is unchanged.

use crate::cognition::epistemic_session::EpistemicSession;
use crate::cortical_loop::CorticalLoop;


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
        if let crate::completion_engine::CompletionCondition::PatchPathAcquired {
            path,
            ..
        } = condition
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
        !unmet.iter().any(|unmet_path| {
            crate::evidence_paths::paths_equivalent(path, unmet_path)
        })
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
                    let path = rest.split_once(':')
                        .map(|(path, _function)| path)
                        .unwrap_or(rest);
                    (path, true)
                } else {
                    ("", false)
                };

            recognized
                && done.iter().any(|completed_path| {
                    crate::evidence_paths::paths_equivalent(
                        completed_path,
                        strategy_path,
                    )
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
        {
            let names_required_artifact = active_strategy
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
                });
            if names_required_artifact {
                return;
            }
        }

        // After READ_OK on a mutation mission, inject patch_function / replace_lines
        // so strict action_matches_strategy does not reject mutation proposals
        // while active_strategy is still read_file.
        {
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
            let local_mission = mission
                .find("\nROOT DIRECTIVE CONTEXT:")
                .or_else(|| mission.find("\nLINEAGE CONTEXT:"))
                .map(|i| &mission[..i])
                .unwrap_or(mission);
            let mission_asks_source_mutation = {
                let m = local_mission.to_lowercase();
                m.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|w| {
                    matches!(
                        w,
                        "patch" | "patches" | "patched" | "patching" | "modify" | "modified"
                    )
                }) || m.contains("remove the unconditional")
            };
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
                return;
            }
            if has_coverage_gap {
                return;
            }
            let patch_marker_needed = has_source_patch_condition
                || (mission_asks_source_mutation && !session.contract.read_only);
            let already_mutated = session.local_evidence.contains(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                || session.local_evidence.contains(crate::evidence_markers::tag::DIFF_PATCH_OK)
                || session.local_evidence.contains(crate::evidence_markers::tag::REPLACE_LINES_OK)
                || session.local_evidence.contains(crate::evidence_markers::tag::WRITE_OK);

            // MULTI-TARGET PIVOT: `(has_unmet_patch_target || !already_mutated)` goes false forever once
            // ANY mutation lands, so the pivot fires once per node and never
            // re-fires for the remaining targets in the same contract. Drive
            // the pivot off "how many declared PatchPathAcquired criteria are
            // still UNMET and whose source we have already read" instead.
            let unmet_patch_targets: Vec<String> = session
                .contract
                .conditions
                .iter()
                .filter_map(|c| match c {
                    crate::completion_engine::CompletionCondition::PatchPathAcquired {
                        path,
                        ..
                    } if !crate::cortical::contract_advance::condition_is_met(
                        c,
                        &session.local_evidence,
                    ) =>
                    {
                        let has_read =
                            session.local_evidence.contains(&format!("[READ_OK] {}", path))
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
                let mut target_path: Option<String> = unmet_patch_targets.first().cloned();
                for line in session.local_evidence.lines().rev() {
                    if target_path.is_some() {
                        break;
                    }
                    let t = line.trim();
                    if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::READ_OK) {
                        let p = rest.split_whitespace().next().unwrap_or("").trim();
                        if !p.is_empty() && p.ends_with(".rs") {
                            target_path = Some(p.to_string());
                            break;
                        }
                    } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::READ_FUNCTION_OK) {
                        let p = rest.trim().split(':').next().unwrap_or("").trim();
                        if !p.is_empty() && p.ends_with(".rs") {
                            target_path = Some(p.to_string());
                            break;
                        }
                    } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::READ_CHUNK_OK) {
                        let p = rest.split_whitespace().next().unwrap_or("").trim();
                        if !p.is_empty() && p.ends_with(".rs") {
                            target_path = Some(p.to_string());
                            break;
                        }
                    }
                }
                if target_path.is_none() {
                    if let Some(rest) = active_strategy.strip_prefix("read_file:") {
                        let p = rest.trim();
                        if !p.is_empty() {
                            target_path = Some(p.to_string());
                        }
                    } else if let Some(rest) = active_strategy.strip_prefix("read_function:") {
                        let p = rest.trim().split(':').next().unwrap_or("").trim();
                        if !p.is_empty() {
                            target_path = Some(p.to_string());
                        }
                    } else if let Some(rest) = active_strategy.strip_prefix("read_file_chunk:") {
                        let p = rest.trim().split(':').next().unwrap_or("").trim();
                        if !p.is_empty() {
                            target_path = Some(p.to_string());
                        }
                    }
                }

                if let Some(ref path_str) = target_path {
                    let fn_name: Option<String> = {
                        let mut func_from_strategy = None;
                        if let Some(rest) = active_strategy.strip_prefix("read_function:") {
                            let f = rest.trim().split(':').nth(1).unwrap_or("").trim();
                            if !f.is_empty() {
                                func_from_strategy = Some(f.to_string());
                            }
                        }
                        if func_from_strategy.is_none() {
                            for line in session.local_evidence.lines().rev() {
                                if let Some(rest) = line.trim().strip_prefix(crate::evidence_markers::tag::READ_FUNCTION_OK) {
                                    let f = rest.trim().split(':').nth(1).unwrap_or("").trim();
                                    if !f.is_empty() {
                                        func_from_strategy = Some(f.to_string());
                                        break;
                                    }
                                }
                            }
                        }

                        func_from_strategy.or_else(|| {
                            let lower = mission.to_lowercase();
                            let dead = |n: &str| {
                                session
                                    .local_evidence
                                    .contains(&format!("Symbol `{}` has no Tree-sitter body", n))
                            };
                            // Prefer a symbol actually defined in the file read.
                            let mut found: Option<String> = None;
                            for line in session.local_evidence.lines() {
                                if line.contains("Defined symbols:")
                                    && line.contains(path_str.as_str())
                                {
                                    for part in line.split("pub fn ").skip(1) {
                                        let name: String = part
                                            .chars()
                                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                                            .collect();
                                        if !name.is_empty() && !dead(&name) {
                                            found = Some(name);
                                            break;
                                        }
                                    }
                                }
                                if found.is_some() {
                                    break;
                                }
                            }
                            found.or_else(|| {
                                ["evaluate", "check_contract"]
                                    .iter()
                                    .find(|c| lower.contains(**c) && !dead(c))
                                    .map(|s| (*s).to_string())
                            })
                        })
                    };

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

                    let mutation_strats: Vec<String> = if !typed_patch_requirements.is_empty() {
                        let mut strats: Vec<String> = Vec::new();
                        for (kind, contract_path, fn_opt) in &typed_patch_requirements {
                            let strat = match kind.as_str() {
                                "DIFF_PATCH_OK" | "ANY_PATCH" => format!("diff_patch:{}", contract_path),
                                "REPLACE_LINES_OK" => format!("replace_lines:{}", contract_path),
                                "PATCH_FUNCTION_OK" => match fn_opt.as_ref().or(fn_name.as_ref()) {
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
                        strats
                    } else {
                        match &fn_name {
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
                    };

                    let mut injected = 0usize;
                    for strat in &mutation_strats {
                        let already = session.graph.find_by_content(strat).is_some();
                        if already {
                            if injected == 0 {
                                let existing_id = session.graph.find_by_content(strat);
                                if let Some(id) = existing_id {
                                    session.graph.promote_hypothesis(id, 0.56);
                                    session.best_hypothesis_id = Some(id);
                                    *active_strategy = strat.clone();
                                    injected += 1;
                                    self.log(format!(
                                        "\x1b[1;36m>> [CORTEX POST-READ MUTATION PIVOT]\x1b[0m Promoted existing `{}`.",
                                        strat
                                    ));
                                }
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
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
pub(crate) enum PatchCommandPhase {
    /// Nothing grounded to patch yet: let the pinned command strategy reproduce.
    Reproduce,
    /// Patch the file named by the latest traceback.
    Patch { path: String, function: Option<String> },
    /// A patch is in place: (re-)run the required command.
    Verify,
}

fn marker_token(line: &str) -> Option<&str> {
    line.trim_start().strip_prefix('[').and_then(|r| r.split(']').next())
}

fn relativize_to_cwd(p: &str) -> String {
    std::env::current_dir()
        .ok()
        .and_then(|cwd| {
            std::path::Path::new(p).strip_prefix(&cwd).ok().map(|r| r.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| p.to_string())
}

/// Innermost non-stdlib frame of the latest Python-style traceback:
/// `File "<path>", line N, in <function>`. The function is optional
/// (module-level frames and SyntaxErrors have none).
pub(crate) fn grounded_patch_target(evidence: &str) -> Option<(String, Option<String>)> {
    for line in evidence.lines().rev() {
        let Some(rest) = line.trim_start().strip_prefix("File \"") else {
            continue;
        };
        let Some((path, tail)) = rest.split_once('"') else {
            continue;
        };
        if path.starts_with('<')
            || path.contains("site-packages")
            || path.contains("dist-packages")
            || path.starts_with("/usr/lib")
            || path.starts_with("/usr/local/lib")
        {
            continue;
        }
        let function = tail
            .rsplit_once(", in ")
            .map(|(_, n)| n.trim())
            .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_'))
            .map(|n| n.to_string());
        return Some((relativize_to_cwd(path), function));
    }
    None
}

pub(crate) fn patch_command_phase(evidence: &str, patch_done: bool) -> PatchCommandPhase {
    let lines: Vec<&str> = evidence.lines().collect();
    let last_patch = lines.iter().rposition(|l| {
        matches!(marker_token(l), Some("PATCH_FUNCTION_OK" | "DIFF_PATCH_OK" | "REPLACE_LINES_OK"))
    });
    let last_fail = lines.iter().rposition(|l| l.trim_start().starts_with("[ACTION FAILED]"));
    let failed_after_patch = match (last_patch, last_fail) {
        (Some(p), Some(f)) => f > p,
        _ => false,
    };
    let target = grounded_patch_target(evidence);
    if !patch_done {
        return match target {
            Some((path, function)) => PatchCommandPhase::Patch { path, function },
            None => PatchCommandPhase::Reproduce,
        };
    }
    if failed_after_patch {
        if let Some((path, function)) = target {
            return PatchCommandPhase::Patch { path, function };
        }
    }
    PatchCommandPhase::Verify
}

impl crate::cortical_loop::CorticalLoop {
    pub(crate) fn apply_patch_command_phase(
        &self,
        session: &mut crate::cognition::epistemic_session::EpistemicSession,
        active_strategy: &mut String,
        mission: &str,
        write_phase_ready: bool,
    ) {
        use crate::completion_engine::CompletionCondition as CC;

        if write_phase_ready
            || session.contract.read_only
            || session.compile_remediation.is_active()
        {
            return;
        }
        let m = mission.to_lowercase();
        if m.contains("read-only") || m.contains("do not modify") || m.contains("don't modify") {
            return;
        }
        if !session
            .contract
            .conditions
            .iter()
            .any(|c| matches!(c, CC::PatchMarkerAcquired | CC::PatchPathAcquired { .. }))
        {
            return;
        }
        let Some(command) = session.contract.conditions.iter().find_map(|c| match c {
            CC::CommandExecutionVerified { command } => Some(command.clone()),
            _ => None,
        }) else {
            return;
        };
        let command_cond = CC::CommandExecutionVerified { command: command.clone() };
        if crate::cortical::contract_advance::condition_is_met(
            &command_cond,
            &session.local_evidence,
        ) {
            return;
        }
        let patch_done = crate::cortical::contract_advance::condition_is_met(
            &CC::PatchMarkerAcquired,
            &session.local_evidence,
        );

        let strategies: Vec<String> = match patch_command_phase(&session.local_evidence, patch_done)
        {
            PatchCommandPhase::Reproduce => return,
            PatchCommandPhase::Patch { path, function } => {
                let forced = session
                    .local_evidence
                    .lines()
                    .filter(|l| l.starts_with("[PATCH_PHASE_FORCED]"))
                    .count();
                if forced >= 4 {
                    return;
                }
                let mut v: Vec<String> = Vec::new();
                // patch_function is AST-based and works for every language the AST
                // tool handles (Python included); fall back to a line-range patch
                // only when the traceback names no function.
                if let Some(f) = &function {
                    v.push(format!("patch_function:{}:{}", path, f));
                }
                v.push(format!("replace_lines:{}", path));
                session.local_evidence.push_str(&format!(
                    "[PATCH_PHASE_FORCED] {} (target grounded in the latest traceback)\n",
                    v[0]
                ));
                v
            }
            PatchCommandPhase::Verify => vec![format!("execute_command:{}", command)],
        };

        let mut injected = 0usize;
        for strat in &strategies {
            if let Some(id) = session.graph.find_by_content(strat) {
                if injected == 0 {
                    session.graph.promote_hypothesis(id, 0.58);
                    session.best_hypothesis_id = Some(id);
                    *active_strategy = strat.clone();
                    injected += 1;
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
            }
            injected += 1;
        }
        if injected > 0 {
            self.log(format!(
                "\x1b[1;36m>> [CORTEX PATCH/VERIFY PHASE]\x1b[0m Forcing `{}`.",
                active_strategy
            ));
        }
    }
}

#[cfg(test)]
mod patch_command_phase_tests {
    use super::{grounded_patch_target, patch_command_phase, PatchCommandPhase};

    const TRACE: &str = "[ACTION FAILED] OS rejected action: Command failed with status: exit status: 1\nSTDERR:\nTraceback (most recent call last):\n  File \"<string>\", line 1, in <module>\n    import math_ops; print(math_ops.divide(10, 0))\n  File \"/elsewhere/math_ops.py\", line 2, in divide\n    return a / b\nZeroDivisionError: division by zero\n";

    fn divide_target() -> Option<(String, Option<String>)> {
        Some(("/elsewhere/math_ops.py".to_string(), Some("divide".to_string())))
    }

    #[test]
    fn innermost_workspace_frame_is_the_target() {
        assert_eq!(grounded_patch_target(TRACE), divide_target());
    }

    #[test]
    fn stdlib_frames_are_skipped() {
        let ev = format!(
            "{}  File \"/usr/lib/python3.13/json/__init__.py\", line 9, in dumps\n    x\n",
            TRACE
        );
        assert_eq!(grounded_patch_target(&ev), divide_target());
    }

    #[test]
    fn module_level_frame_has_no_function() {
        let ev = "Traceback:\n  File \"/elsewhere/x.py\", line 3, in <module>\n    boom()\n";
        assert_eq!(grounded_patch_target(ev), Some(("/elsewhere/x.py".to_string(), None)));
    }

    #[test]
    fn path_under_cwd_is_relativized() {
        let abs = std::env::current_dir().unwrap().join("math_ops.py");
        let ev = format!("  File \"{}\", line 2, in divide\n", abs.display());
        assert_eq!(
            grounded_patch_target(&ev),
            Some(("math_ops.py".to_string(), Some("divide".to_string())))
        );
    }

    #[test]
    fn no_traceback_means_no_target() {
        assert_eq!(grounded_patch_target("[CMD_OK] ls\nStatus: exit status: 0\n"), None);
    }

    #[test]
    fn phases_follow_patch_and_failure_order() {
        // nothing grounded yet: reproduce first
        assert_eq!(patch_command_phase("", false), PatchCommandPhase::Reproduce);
        // failing run, no patch yet
        assert!(matches!(patch_command_phase(TRACE, false), PatchCommandPhase::Patch { .. }));
        // patch landed, nothing failed since
        let patched = format!("{}[REPLACE_LINES_OK] math_ops.py\n", TRACE);
        assert_eq!(patch_command_phase(&patched, true), PatchCommandPhase::Verify);
        // patch landed, the re-run failed again with a fresh traceback
        let refailed = format!("{}{}", patched, TRACE);
        assert!(matches!(patch_command_phase(&refailed, true), PatchCommandPhase::Patch { .. }));
    }
}

// ---------------------------------------------------------------------------
// CONTRACT-FIRST RECON: outstanding path-bound reads outrank belief.
//
// Strategy selection ranks hypotheses by belief, so a post-search expansion
// (`read_file:<search hit>`) or an already-satisfied search strategy can keep the
// node pinned while the contract's mandatory reads stay unread; the strategist
// then cannot act (reading anything else is a STRATEGY VIOLATION) and can only
// halt. While a `ReadPathAcquired` condition is unmet, pin the read for it.
// ---------------------------------------------------------------------------

/// First `ReadPathAcquired` path, in contract order, that the evidence has not
/// yet satisfied.
pub(crate) fn next_unmet_read(
    conditions: &[crate::completion_engine::CompletionCondition],
    evidence: &str,
) -> Option<String> {
    use crate::completion_engine::CompletionCondition as CC;
    conditions.iter().find_map(|c| match c {
        CC::ReadPathAcquired { path }
            if !crate::cortical::contract_advance::condition_is_met(c, evidence) =>
        {
            let pending_new_deliverable = conditions.iter().any(|other| match other {
                CC::WritePathAcquired { path: w } => {
                    crate::evidence_paths::paths_equivalent(path, w)
                        && !crate::evidence_markers::write_path_satisfied(evidence, w)
                        && !std::path::Path::new(path).exists()
                }
                _ => false,
            });
            if pending_new_deliverable {
                None
            } else {
                Some(path.clone())
            }
        }
        _ => None,
    })
}

/// If the newest `[CONTRACT_FIRST_FORCED] read_file:<P>` is still unmet and the
/// proposal is a lone `read_file` of a different path, replace it with a read of
/// `P`. Released once `P` is read, or after the same force line appears 3 times.
pub(crate) fn substitute_forced_read(
    evidence: &str,
    actions: Vec<crate::agent_protocol::AgentAction>,
) -> (Vec<crate::agent_protocol::AgentAction>, Option<String>) {
    use crate::agent_protocol::AgentAction;
    use crate::completion_engine::CompletionCondition as CC;

    if actions.len() != 1 {
        return (actions, None);
    }
    let proposed = match &actions[0] {
        AgentAction::ReadFile { path, .. } => path.clone(),
        _ => return (actions, None),
    };
    let Some(last) =
        evidence.lines().rev().find(|l| l.trim_start().starts_with("[CONTRACT_FIRST_FORCED]"))
    else {
        return (actions, None);
    };
    let last = last.trim();
    let Some(expected) = last.strip_prefix("[CONTRACT_FIRST_FORCED] read_file:") else {
        return (actions, None);
    };
    let expected = expected.trim();
    if expected.is_empty() || crate::evidence_paths::paths_equivalent(expected, &proposed) {
        return (actions, None);
    }
    if crate::cortical::contract_advance::condition_is_met(
        &CC::ReadPathAcquired { path: expected.to_string() },
        evidence,
    ) || evidence.lines().filter(|l| l.trim() == last).count() >= 3
    {
        return (actions, None);
    }
    let replacement = AgentAction::ReadFile {
        _thought_process: None,
        path: expected.to_string(),
        reasoning: "deterministic contract-first read of the mandated path".to_string(),
    };
    let note = format!(
        ">> [CORTEX CONTRACT-FIRST RECON] Proposal read `{}` but `{}` is the mandated unmet read; substituting.",
        proposed, expected
    );
    (vec![replacement], Some(note))
}

impl crate::cortical_loop::CorticalLoop {
    pub(crate) fn apply_contract_first_recon(
        &self,
        session: &mut crate::cognition::epistemic_session::EpistemicSession,
        active_strategy: &mut String,
        write_phase_ready: bool,
    ) {
        use crate::completion_engine::CompletionCondition as CC;

        // Patch/verify contracts have their own phase logic; the write phase and
        // compile remediation own the strategy when they are active.
        if write_phase_ready
            || session.compile_remediation.is_active()
            || session
                .contract
                .conditions
                .iter()
                .any(|c| matches!(c, CC::PatchMarkerAcquired | CC::PatchPathAcquired { .. }))
        {
            return;
        }
        // An unread range in the file being read outranks this: the coverage
        // mandate finishes that file first, then this resumes.
        if session
            .coverage
            .largest_interior_gap()
            .or_else(|| session.coverage.largest_gap())
            .is_some()
        {
            return;
        }
        // FIX BUG-02: do not yank an in-flight read. If the active strategy
        // targets a mandated read that is still unmet, let it complete before
        // resuming contract-order forcing. Without this guard, next_unmet_read
        // always returns the first unmet path in contract order and overrides
        // the strategist's pivot to a sibling mandated read (observed as
        // telemetry<->thermal thrash across turns 3-13 of the fc32b279 run).
        if let Some(in_flight) = active_strategy.strip_prefix("search_code:") {
            let in_flight_norm = in_flight.trim();
            let same_target = |t: &str| {
                let t = t.trim();
                t == in_flight_norm || (!t.contains(':') && format!(".:{}", t) == in_flight_norm)
            };
            let mandated_unmet = session.contract.conditions.iter().any(|c| match c {
                CC::SearchCheckedAcquired { target } => {
                    same_target(target)
                        && !crate::evidence_markers::search_checked_satisfied(
                            &session.local_evidence,
                            target,
                        )
                }
                CC::SearchTermAcquired { term } => {
                    same_target(term)
                        && !crate::evidence_markers::search_term_satisfied(
                            &session.local_evidence,
                            term,
                        )
                }
                _ => false,
            });
            if mandated_unmet {
                return;
            }
        }
        if let Some(in_flight) = active_strategy.strip_prefix("read_file:") {
            let mandated_unmet = session.contract.conditions.iter().any(|c| {
                matches!(
                    c,
                    CC::ReadPathAcquired { path }
                        if crate::evidence_paths::paths_equivalent(path, in_flight)
                ) && !crate::cortical::contract_advance::condition_is_met(
                    c,
                    &session.local_evidence,
                )
            });

            if mandated_unmet {
                return;
            }
        }
        let Some(path) = next_unmet_read(&session.contract.conditions, &session.local_evidence)
        else {
            let stripped_markers =
                crate::cortical::util::strip_read_bodies_for_markers(&session.local_evidence);
            if let Some(strat) = session.contract.conditions.iter().find_map(|c| {
                let CC::SearchCheckedAcquired { target } = c else {
                    return None;
                };
                if crate::evidence_markers::search_checked_satisfied(
                    &session.local_evidence,
                    target,
                ) {
                    return None;
                }
                let strat = if target.contains(':') {
                    format!("search_code:{}", target)
                } else {
                    format!("search_code:.:{}", target)
                };
                let forced = stripped_markers
                    .lines()
                    .filter(|l| {
                        l.starts_with("[CONTRACT_FIRST_FORCED]") && l.contains(strat.as_str())
                    })
                    .count();
                (forced < 3).then_some(strat)
            }) {
                if *active_strategy != strat {
                    self.log(format!(
                        ">> [CORTEX CONTRACT-FIRST RECON] Mandatory search outstanding; forcing `{}`.",
                        strat
                    ));
                    session
                        .local_evidence
                        .push_str(&format!("\n[CONTRACT_FIRST_FORCED] {}\n", strat));

                    if let Some(id) = session.graph.find_by_content(&strat) {
                        session.graph.promote_hypothesis(id, 0.58);
                        session.best_hypothesis_id = Some(id);
                    } else {
                        let hid = session.graph.add_node(
                            crate::cognition_graph::NodeKind::Hypothesis,
                            &strat,
                            0.58,
                            100,
                        );
                        session.best_hypothesis_id = Some(hid);
                    }

                    *active_strategy = strat;
                }
                return;
            }
            if let Some(strat) = session.contract.conditions.iter().find_map(|c| {
                let CC::SearchTermAcquired { term } = c else {
                    return None;
                };
                if crate::evidence_markers::search_term_satisfied(&session.local_evidence, term) {
                    return None;
                }
                let strat = if term.contains(':') {
                    format!("search_code:{}", term)
                } else {
                    format!("search_code:.:{}", term)
                };
                let forced = stripped_markers
                    .lines()
                    .filter(|l| {
                        l.starts_with("[CONTRACT_FIRST_FORCED]") && l.contains(strat.as_str())
                    })
                    .count();
                (forced < 3).then_some(strat)
            }) {
                if *active_strategy != strat {
                    self.log(format!(
                        ">> [CORTEX CONTRACT-FIRST RECON] Mandatory search outstanding; forcing `{}`.",
                        strat
                    ));
                    session
                        .local_evidence
                        .push_str(&format!("\n[CONTRACT_FIRST_FORCED] {}\n", strat));

                    if let Some(id) = session.graph.find_by_content(&strat) {
                        session.graph.promote_hypothesis(id, 0.58);
                        session.best_hypothesis_id = Some(id);
                    } else {
                        let hid = session.graph.add_node(
                            crate::cognition_graph::NodeKind::Hypothesis,
                            &strat,
                            0.58,
                            100,
                        );
                        session.best_hypothesis_id = Some(hid);
                    }

                    *active_strategy = strat;
                }
                return;
            }
            if should_skip_contract_first_cmd(&session.contract, active_strategy, &stripped_markers)
            {
                return;
            }
            if let Some(strat) = session.contract.conditions.iter().find_map(|c| {
                let cmd = match c {
                    CC::CommandExecutionVerified { command }
                    | CC::MathematicalExecutionVerified { command } => command,
                    _ => return None,
                };
                if crate::cortical::contract_advance::condition_is_met(c, &session.local_evidence) {
                    return None;
                }
                // Do not force verification commands targeting an unwritten deliverable before creation.
                let targets_unwritten = session.contract.required_artifact_paths.iter().any(|a| {
                    !crate::evidence_markers::has_artifact_write(&session.local_evidence, &a.path)
                        && (cmd.contains(&a.path)
                            || std::path::Path::new(&a.path)
                                .file_name()
                                .and_then(|f| f.to_str())
                                .is_some_and(|fname| cmd.contains(fname)))
                });
                if targets_unwritten {
                    return None;
                }
                let strat = format!("execute_command:{}", cmd);
                let forced = stripped_markers
                    .lines()
                    .filter(|l| {
                        l.starts_with("[CONTRACT_FIRST_FORCED]") && l.contains(strat.as_str())
                    })
                    .count();
                (forced < 3).then_some(strat)
            }) {
                if *active_strategy != strat {
                    self.log(format!(
                        ">> [CORTEX CONTRACT-FIRST RECON] Mandatory command outstanding; forcing `{}`.",
                        strat
                    ));
                    session
                        .local_evidence
                        .push_str(&format!("\n[CONTRACT_FIRST_FORCED] {}\n", strat));

                    if let Some(id) = session.graph.find_by_content(&strat) {
                        session.graph.promote_hypothesis(id, 0.58);
                        session.best_hypothesis_id = Some(id);
                    } else {
                        let hid = session.graph.add_node(
                            crate::cognition_graph::NodeKind::Hypothesis,
                            &strat,
                            0.58,
                            100,
                        );
                        session.best_hypothesis_id = Some(hid);
                    }

                    *active_strategy = strat;
                }
            }
            return;
        };
        let strat = format!("read_file:{}", path);
        // A read that keeps failing must not pin the node forever.
        // Count the marker this branch actually writes. Anchoring on the
        // " (strategy" suffix keeps read_file:a.rs from matching a.rs.bak.
        let forced = session
            .local_evidence
            .matches(&format!("[RECON_REQUESTED] {} (strategy", strat))
            .count();
        if forced >= 3 {
            self.log(format!(
                "\x1b[1;31m>> [CORTEX RECON STUCK]\x1b[0m Mandatory read `{}` issued 3x without completion; escalating.",
                strat
            ));
            return;
        }
        session.local_evidence.push_str(&format!(
            "[RECON_REQUESTED] {} (strategy forced; NOT read evidence)\n[CONTRACT_FIRST_FORCED] {}\n",
            strat,
            strat
        ));

        if let Some(id) = session.graph.find_by_content(&strat) {
            session.graph.promote_hypothesis(id, 0.58);
            session.best_hypothesis_id = Some(id);
        } else {
            let hid = session.graph.add_node(
                crate::cognition_graph::NodeKind::Hypothesis,
                &strat,
                0.58,
                100,
            );
            session.best_hypothesis_id = Some(hid);
        }
        *active_strategy = strat;
        self.log(format!(
            "\x1b[1;36m>> [CORTEX CONTRACT-FIRST RECON]\x1b[0m Mandatory read outstanding; forcing `{}`.",
            active_strategy
        ));
    }
}

#[cfg(test)]
mod forced_read_substitution_tests {
    use super::substitute_forced_read;
    use crate::agent_protocol::AgentAction;

    fn read(p: &str) -> AgentAction {
        AgentAction::ReadFile { _thought_process: None, path: p.into(), reasoning: String::new() }
    }
    const FORCE: &str =
        "[RECON_REQUESTED] read_file:b.rs (strategy forced; NOT read evidence)\n[CONTRACT_FIRST_FORCED] read_file:b.rs\n";

    #[test]
    fn wrong_path_read_is_replaced() {
        let (out, note) = substitute_forced_read(FORCE, vec![read("a.rs")]);
        assert!(note.is_some());
        match &out[0] {
            AgentAction::ReadFile { path, .. } => assert_eq!(path, "b.rs"),
            _ => panic!("expected ReadFile"),
        }
    }

    #[test]
    fn matching_path_is_untouched() {
        let (out, note) = substitute_forced_read(FORCE, vec![read("b.rs")]);
        assert!(note.is_none());
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn satisfied_force_releases() {
        let ev = format!("{FORCE}[READ_OK] b.rs\nFULL FILE CONTENT:\nfn x() {{}}\n");
        let (out, note) = substitute_forced_read(&ev, vec![read("a.rs")]);
        assert!(note.is_none());
        match &out[0] {
            AgentAction::ReadFile { path, .. } => assert_eq!(path, "a.rs"),
            _ => panic!("expected ReadFile"),
        }
    }

    #[test]
    fn released_after_three_forcings() {
        let ev = FORCE.to_string()
            + "[CONTRACT_FIRST_FORCED] read_file:b.rs\n[CONTRACT_FIRST_FORCED] read_file:b.rs\n";
        let (_, note) = substitute_forced_read(&ev, vec![read("a.rs")]);
        assert!(note.is_none());
    }

    #[test]
    fn no_force_marker_means_no_change() {
        let (_, note) = substitute_forced_read("", vec![read("a.rs")]);
        assert!(note.is_none());
    }
}

#[cfg(test)]
mod contract_first_recon_tests {
    use super::next_unmet_read;
    use crate::completion_engine::CompletionCondition as CC;

    fn reads() -> Vec<CC> {
        vec![
            CC::ReadPathAcquired { path: "Cargo.toml".to_string() },
            CC::ReadPathAcquired { path: "crates/runtime_core/Cargo.toml".to_string() },
            CC::MinBeliefScore(0.65),
        ]
    }

    const FIRST: &str = "[READ_OK] Cargo.toml\nFULL FILE CONTENT:\n[workspace]\n";
    const SECOND: &str =
        "[READ_OK] crates/runtime_core/Cargo.toml\nFULL FILE CONTENT:\n[package]\n";

    #[test]
    fn first_unmet_read_is_returned_in_contract_order() {
        assert_eq!(next_unmet_read(&reads(), ""), Some("Cargo.toml".to_string()));
    }

    #[test]
    fn satisfied_reads_are_skipped() {
        assert_eq!(
            next_unmet_read(&reads(), FIRST),
            Some("crates/runtime_core/Cargo.toml".to_string())
        );
    }

    #[test]
    fn nothing_is_returned_once_every_read_is_evidenced() {
        let both = format!("{}{}", FIRST, SECOND);
        assert_eq!(next_unmet_read(&reads(), &both), None);
    }
}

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

fn is_mutation_or_halt_strategy(strategy: &str) -> bool {
    let s = strategy.trim();
    s == "halt"
        || s.starts_with("halt:")
        || s.starts_with("write_file:")
        || s.starts_with("edit_or_write:")
        || s.starts_with("surgical_edit")
        || s.starts_with("patch_function:")
        || s.starts_with("replace_lines:")
        || s.starts_with("diff_patch:")
        || s.starts_with("repair ")
}

fn cmd_failed_since_last_mutation(stripped_markers: &str) -> bool {
    let last_mut = [
        "[WRITE_OK]",
        "[WRITE_NOOP]",
        "[DIFF_PATCH_OK]",
        "[REPLACE_LINES_OK]",
        "[PATCH_FUNCTION_OK]",
    ]
    .iter()
    .filter_map(|m| stripped_markers.rfind(m))
    .max();
    last_mut.is_some_and(|pos| {
        let tail = &stripped_markers[pos..];
        tail.contains("[CMD_ERR]") || tail.contains("[ACTION FAILED]")
    })
}

fn should_skip_contract_first_cmd(
    contract: &crate::completion_engine::SubgoalContract,
    active_strategy: &str,
    stripped_markers: &str,
) -> bool {
    if is_mutation_or_halt_strategy(active_strategy) {
        return true;
    }
    (!contract.required_artifact_paths.is_empty() || contract.is_mutation_task)
        && cmd_failed_since_last_mutation(stripped_markers)
}

#[cfg(test)]
mod contract_first_cmd_guard_tests {
    use super::should_skip_contract_first_cmd;
    use crate::completion_engine::{ArtifactSpec, CompletionCondition as CC, SubgoalContract};

    fn py_contract() -> SubgoalContract {
        SubgoalContract {
            node_id: "n1".into(),
            objective: "Create a.py and test_a.py".into(),
            conditions: vec![
                CC::WritePathAcquired { path: "a.py".into() },
                CC::CommandExecutionVerified { command: "python3 test_a.py".into() },
            ],
            is_mutation_task: true,
            read_only: false,
            required_artifact_paths: vec![ArtifactSpec { path: "a.py".into(), reason: "d".into() }],
        }
    }

    #[test]
    fn surgical_edit_not_overridden_by_contract_first_cmd() {
        let c = py_contract();
        let ev = "[WRITE_OK] a.py\n[ACTION FAILED] exit status: 1\n";
        assert!(should_skip_contract_first_cmd(&c, "surgical_edit:a.py", ev));
        assert!(should_skip_contract_first_cmd(&c, "execute_command:x", ev));
    }

    #[test]
    fn fresh_write_without_failure_allows_contract_cmd_forcing() {
        let c = py_contract();
        let ev = "[WRITE_OK] a.py\n";
        assert!(!should_skip_contract_first_cmd(&c, "read_file:a.py", ev));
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
        session.graph.add_node(
            NodeKind::Hypothesis,
            strategy,
            belief,
            100,
        )
    }

    #[test]
    fn completed_target_caps_all_mutation_strategies_but_preserves_unmet_target() {
        let mut session =
            crate::cognition::epistemic_session::EpistemicSession::new(
                "edit two files",
            );

        session.contract.conditions = vec![
            patch("a.toml"),
            patch("b.json"),
        ];

        // The verifier must recognize the ./ path variant.
        session.local_evidence =
            "[DIFF_PATCH_OK] Applied changes to ./a.toml\n".to_string();

        let done_diff =
            add_strategy(&mut session, "diff_patch:a.toml", 0.97);
        let done_replace =
            add_strategy(&mut session, "replace_lines:./a.toml", 0.91);
        let done_function =
            add_strategy(&mut session, "patch_function:a.toml:init", 0.88);

        let todo_diff =
            add_strategy(&mut session, "diff_patch:b.json", 0.56);
        let todo_replace =
            add_strategy(&mut session, "replace_lines:b.json", 0.57);
        let todo_function =
            add_strategy(&mut session, "patch_function:b.json:init", 0.58);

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
            crate::cognition::epistemic_session::EpistemicSession::new(
                "edit one file",
            );

        let absolute_path = std::env::current_dir()
            .expect("current directory")
            .join("a.toml")
            .to_string_lossy()
            .to_string();

        session.contract.conditions = vec![patch("./a.toml")];

        session.local_evidence = format!(
            "[DIFF_PATCH_OK] Applied changes to {}\n",
            absolute_path,
        );

        let diff = add_strategy(
            &mut session,
            &format!("diff_patch:{}", absolute_path),
            0.97,
        );

        let replace = add_strategy(
            &mut session,
            "replace_lines:a.toml",
            0.91,
        );

        let function = add_strategy(
            &mut session,
            "patch_function:./a.toml:init",
            0.88,
        );

        cap_completed_patch_targets(&mut session);

        assert_eq!(session.graph.belief_of(diff), Some(0.10));
        assert_eq!(session.graph.belief_of(replace), Some(0.10));
        assert_eq!(session.graph.belief_of(function), Some(0.10));
    }

    #[test]
    fn unmet_condition_for_equivalent_path_prevents_premature_capping() {
        let mut session =
            crate::cognition::epistemic_session::EpistemicSession::new(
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
        session.local_evidence =
            "[DIFF_PATCH_OK] Applied changes to a.toml\\n".to_string();

        let diff =
            add_strategy(&mut session, "diff_patch:a.toml", 0.97);
        let replace =
            add_strategy(&mut session, "replace_lines:./a.toml", 0.91);
        let function =
            add_strategy(&mut session, "patch_function:a.toml:init", 0.88);

        cap_completed_patch_targets(&mut session);

        assert_eq!(session.graph.belief_of(diff), Some(0.97));
        assert_eq!(session.graph.belief_of(replace), Some(0.91));
        assert_eq!(session.graph.belief_of(function), Some(0.88));
    }
}
