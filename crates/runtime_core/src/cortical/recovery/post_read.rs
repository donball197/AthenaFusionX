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
                ) && session.contract.conditions.iter().all(|r| match r {
                    crate::completion_engine::CompletionCondition::ReadPathAcquired { path: rp }
                        if crate::evidence_paths::paths_equivalent(rp, path) =>
                    {
                        crate::evidence_paths::read_path_satisfied(&session.local_evidence, path)
                    }
                    crate::completion_engine::CompletionCondition::ReadFullPathAcquired {
                        path: rp,
                    } if crate::evidence_paths::paths_equivalent(rp, path) => {
                        crate::coverage::CoverageLedger::file_fully_covered(
                            &session.local_evidence,
                            path,
                        )
                    }
                    _ => true,
                }) =>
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
            session.graph.cap_matching(
                |c| {
                    c.strip_prefix("read_file:").is_some_and(|p| {
                        crate::evidence_paths::read_path_satisfied(&session.local_evidence, p.trim())
                    })
                },
                0.10,
            );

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
