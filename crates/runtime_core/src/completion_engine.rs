use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactSpec {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum CompletionCondition {
    ReadMarkerAcquired,
    /// Path-bound read requirement: evidence must contain a [READ_OK] or
    /// [READ_CHUNK_OK] File: <path> marker whose recorded path matches
    /// `path` exactly.
    ReadPathAcquired {
        path: String,
    },
    ReadFullPathAcquired {
        path: String,
    },
    SearchMarkerAcquired,
    /// Term-bound search requirement: evidence must contain a
    /// [SEARCH_CODE_OK] marker whose recorded query matches `term`
    /// (substring, case-insensitive -- mirrors the tolerance already
    /// given to action_matches_strategy's search_code: query check in
    /// cortical_loop.rs). Confirmed root cause of a mission-scoped
    /// SEARCH_CODE_OK:<path>:<term> criterion being satisfied by an
    /// unrelated inherited [SEARCH_CODE_OK] marker from a completely
    /// different search (e.g. via SearchMemory recall or DAG lineage),
    /// because the bare SearchMarkerAcquired this criterion previously
    /// collapsed into carries no term or path at all.
    SearchTermAcquired {
        term: String,
    },
    /// Path/query-bound successful search. Unlike SearchTermAcquired,
    /// this accepts the executor's exact no-match outcome as proof that
    /// the requested location was successfully checked.
    SearchCheckedAcquired {
        target: String,
    },
    SearchMemoryMarkerAcquired,
    WriteMarkerAcquired,
    /// Path-bound write requirement: evidence must contain a [WRITE_OK]
    /// marker whose recorded path matches `path` exactly.
    WritePathAcquired {
        path: String,
    },
    PatchMarkerAcquired,
    /// Kind- and path-bound patch requirement. Mirrors the verifier's
    /// `PATCH_FUNCTION_OK:<path>:<fn>`, `DIFF_PATCH_OK:<path>`, and
    /// `REPLACE_LINES_OK:<path>` criteria exactly. Prevents the cortex
    /// from terminating on `[PATCH_FUNCTION_OK]` when the contract requires
    /// `[DIFF_PATCH_OK]` (or vice versa). `PatchMarkerAcquired` remains
    /// for inference paths that cannot determine a specific kind/path.
    PatchPathAcquired {
        kind: String,
        path: String,
        function_name: Option<String>,
    },
    CommandMarkerAcquired,
    CommandExecutionVerified {
        command: String,
    },
    /// Mathematical derivation execution has a deliberately broader
    /// evidence compatibility rule than ordinary command execution.
    /// This must remain explicit so mathematical evidence can never
    /// satisfy an unrelated CommandExecutionVerified contract.
    MathematicalExecutionVerified {
        command: String,
    },
    LineageEvidenceAcquired,
    /// A command must run AND fail (nonzero exit other than 126/127, stderr present).
    /// Built from the CMD_FAIL_OK criterion; the contract is not read-only.
    ExpectedFailureEvidenced,
    ReadFunctionMarkerAcquired {
        path: String,
        function_name: String,
    },
    SourceCodeEvidenceRequired,
    /// Inline-analysis nodes: the deliverable is the HALT answer itself.
    HaltDelivered,
    MinBeliefScore(f32),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubgoalContract {
    pub node_id: String,
    pub objective: String,
    pub conditions: Vec<CompletionCondition>,
    pub is_mutation_task: bool,
    /// True when the mission declares read-only intent ("READ-ONLY",
    /// "read only", "audit only", or "do not modify any source files").
    /// When set, the cortical loop refuses every write/patch/synthesize
    /// action before the ActionGate is consulted, regardless of what
    /// later task text says. Absolute block: a read-only mission cannot
    /// mutate the substrate.
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub required_artifact_paths: Vec<ArtifactSpec>,
}

/// Under read_only, drop CommandExecutionVerified conditions the gate will refuse.
/// Prevents unsatisfiable contracts (e.g. python3 -c while read_only=true).
pub(crate) fn filter_unsatisfiable_read_only_commands(
    read_only: bool,
    conditions: &mut Vec<CompletionCondition>,
) {
    if !read_only {
        return;
    }
    conditions.retain(|c| match c {
        CompletionCondition::CommandExecutionVerified { command } => {
            crate::cortical::read_only_gate::is_read_only_safe_command(command)
        }
        _ => true,
    });
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CognitiveBudget {
    pub max_turns: u32,
    pub max_model_calls: u32,
    pub model_calls_made: u32,
}

impl CognitiveBudget {
    pub fn default_for_node() -> Self {
        Self { max_turns: 100, max_model_calls: 250, model_calls_made: 0 }
    }

    pub fn record_call(&mut self) {
        self.model_calls_made += 1;
    }

    pub fn is_exhausted(&self, current_turn: u32) -> bool {
        current_turn >= self.max_turns || self.model_calls_made >= self.max_model_calls
    }
}

pub struct SubgoalCompletionEngine;

mod artifact_extractor;
mod command_parser;
mod compound_contract;
mod declared_criteria;
mod early_contracts;
mod mission_scopes;
mod objective_classifier;
pub(crate) use artifact_extractor::extract_required_artifact_paths;
pub(crate) use command_parser::extract_required_command;
pub(crate) use declared_criteria::{extract_all_named_targets, rustc_test_command};
use declared_criteria::{declared_criteria_contract, detect_read_only, has_declared_bare_marker};
pub(crate) use mission_scopes::MissionScopes;
pub(crate) use objective_classifier::{
    any_word_unnegated, is_host_observation_objective, is_lineage_inherit_only_objective,
    math_command_satisfied, mission_allows_conditional_noop, requires_semantic_verification,
    structural_analysis_target,
};

/// True when the mission text itself asks for a code search.
fn requests_search(text: &str) -> bool {
    text.lines().any(|line| {
        let l = line
            .trim_start_matches(|c: char| !c.is_ascii_alphabetic())
            .to_ascii_lowercase();
        l.starts_with("search ") || l.starts_with("search-only")
    })
}

/// Extract explicit `search_code [inside <dir>] to locate/for <sym1, sym2...>` targets.
pub(crate) fn extract_requested_code_searches(text: &str) -> Vec<String> {
    let low = text.to_ascii_lowercase();
    let mut out = Vec::new();
    for (idx, _) in low.match_indices("search_code") {
        let prev_ok = idx == 0 || !low.as_bytes()[idx - 1].is_ascii_alphanumeric() && low.as_bytes()[idx - 1] != b'_';
        let after_idx = idx + "search_code".len();
        let next_ok = after_idx >= low.len()
            || (!low.as_bytes()[after_idx].is_ascii_alphanumeric() && low.as_bytes()[after_idx] != b'_');
        if !prev_ok || !next_ok {
            continue;
        }
        let clause_pre = low[..idx].rsplit(['.', ';', '\n']).next().unwrap_or("").trim_end_matches([' ', '`', '"', '\'']);
        if ["not", "don't", "do not", "never", "without", "avoid", "instead of", "not use", "don't use", "do not use", "without using"]
            .iter()
            .any(|n| clause_pre.ends_with(n) || clause_pre.contains("not use search_code"))
        {
            continue;
        }
        let pre_words: Vec<&str> = clause_pre.split_whitespace().collect();
        if !pre_words.is_empty()
            && !matches!(pre_words.last().copied(), Some("use" | "run" | "call" | "via" | "using" | "with" | "invoke"))
        {
            continue;
        }
        let rest = &text[after_idx..];
        let end = rest
            .char_indices()
            .find(|&(i, c)| c == ';' || c == '\n' || (c == '.' && rest[i + 1..].chars().next().is_none_or(char::is_whitespace)))
            .map(|(i, _)| i)
            .unwrap_or(rest.len());
        let sent = &rest[..end];
        let sent_low = sent.to_ascii_lowercase();
        let words: Vec<&str> = sent.split_whitespace().collect();
        let dir = words.windows(2).find_map(|w| {
            let prep = w[0].trim_matches(|c: char| !c.is_ascii_alphabetic()).to_ascii_lowercase();
            let cand = w[1].trim_matches(|c: char| "`'\",.;:)".contains(c));
            (matches!(prep.as_str(), "inside" | "in" | "under" | "within" | "on")
                && (crate::evidence_markers::looks_like_workspace_path(cand) || matches!(cand, "src" | "crates")))
            .then(|| cand.trim_end_matches('/').to_string())
        });
        let Some((intro_pos, intro_len)) = ["to locate ", "to find ", "to search for ", "to search ", "for "]
            .iter()
            .filter_map(|kw| sent_low.find(kw).map(|p| (p, kw.len())))
            .min_by_key(|x| x.0)
        else {
            continue;
        };
        let mut tail = &sent[intro_pos + intro_len..];
        let tail_low = tail.to_ascii_lowercase();
        let cut = [
            ", and read ", ", and inspect ", ", and open ", ", and write ", ", and verify ", ", and check ",
            ", and return ", ", and cite ", ", and edit ", ", and patch ", " and read ", " and inspect ",
            " and open ", " and write ", " and verify ", " and return ", " before ", " then ", " after ", " until ",
        ]
        .iter()
        .filter_map(|stop| tail_low.find(stop))
        .min();
        if let Some(c) = cut {
            tail = &tail[..c];
        }
        let mut chunks: Vec<&str> = Vec::new();
        for seg in tail.split(',') {
            for part in seg.split(" and ") {
                chunks.push(part);
            }
        }
        for raw in chunks {
            let trimmed = raw.trim();
            let trimmed = trimmed.strip_prefix("and ").or_else(|| trimmed.strip_prefix("or ")).unwrap_or(trimmed).trim();
            let was_bt = trimmed.starts_with('`') && trimmed.ends_with('`');
            let tok = trimmed.trim_matches(|c: char| "`'\",.;:()[]".contains(c));
            let tl = tok.to_ascii_lowercase();
            if tok.len() < 2
                || tok.contains(char::is_whitespace)
                || matches!(tl.as_str(), "inside" | "in" | "under" | "within" | "the" | "all" | "any" | "each" | "matching" | "files" | "file" | "code" | "symbols" | "them")
                || dir.as_deref().is_some_and(|d| d == tok)
            {
                continue;
            }
            if !(was_bt || tok.contains('_') || tok.contains("::") || tok.contains('.') || tok.chars().any(|c| c.is_ascii_uppercase())) {
                continue;
            }
            let target = match &dir {
                Some(d) => format!("{d}:{tok}"),
                None => tok.to_string(),
            };
            if !out.contains(&target) {
                out.push(target);
            }
        }
    }
    out
}

impl SubgoalCompletionEngine {
    fn infer_contract_raw(node_id: &str, objective: &str) -> SubgoalContract {
        let scopes = MissionScopes::parse(objective);
        let inference_text = scopes.inference_text();
        let objective: &str = &inference_text;

        let obj_lower = objective.trim().to_lowercase();
        let classify_text = obj_lower
            .strip_prefix("objective:")
            .or_else(|| obj_lower.strip_prefix("objective"))
            .unwrap_or(&obj_lower)
            .trim();

        let read_only = early_contracts::compute_read_only(&scopes, objective);

        if let Some(contract) = declared_criteria_contract(
            node_id,
            scopes.criteria,
            objective,
            read_only,
            scopes.has_criteria_header(),
        ) {
            return contract;
        }

        if let Some(contract) = early_contracts::try_early_contract(
            node_id,
            objective,
            &scopes,
            classify_text,
            read_only,
        ) {
            return contract;
        }

        compound_contract::build_compound_contract(
            node_id,
            objective,
            &scopes,
            classify_text,
            read_only,
        )
    }

    /// Public entry point. Runs `infer_contract_raw` then merges prose
    /// deliverables from the objective into the contract regardless of
    /// which internal code path produced it.  Fixes run 5dddb6d8: a
    /// HaltDelivered-only contract dropped "write the result to X.md"
    /// because prose artifact extraction was never reached.
    pub fn infer_contract(node_id: &str, objective: &str) -> SubgoalContract {
        let mut contract = Self::infer_contract_raw(node_id, objective);
        let scopes = MissionScopes::parse(objective);
        for c in contract.conditions.iter_mut() {
            if let CompletionCondition::CommandExecutionVerified { command } = c {
                *command = crate::cmd_match::wrap_for_exit_report(scopes.objective, command);
            }
        }
        // Merge prose deliverables strictly from this node's own objective
        // (for standalone prompts, `scopes.objective` IS the prompt; for
        // DAG-decomposed nodes, `scopes.root_directive` describes the whole
        // mission rather than this node's role and must not force leaf
        // read/search nodes to overwrite the final report deliverable).
        Self::merge_prose_deliverables(&mut contract, scopes.objective);
        let ol = scopes.objective.to_ascii_lowercase();
        let targeted = ol.contains("targeted edit")
            || ol.contains("surgical edit")
            || ol.contains("minimal edit")
            || ol.contains("not full rewrite")
            || ol.contains("not a full rewrite")
            || ["diff_patch", "diff patch"].iter().any(|k| {
                ol.match_indices(k).any(|(i, _)| {
                    let before = ol[..i].trim_end_matches([' ', '`']);
                    !["not use", "don't use", "without", "without using", "instead of"]
                        .iter()
                        .any(|n| before.ends_with(n))
                })
            });
        crate::completion_engine::filter_unsatisfiable_read_only_commands(
            contract.read_only,
            &mut contract.conditions,
        );
        if !contract.read_only && targeted {
            let paths: Vec<String> = contract
                .conditions
                .iter()
                .filter_map(|c| {
                    if let CompletionCondition::WritePathAcquired { path } = c {
                        if !crate::cortical::halt_claims::is_report_artifact(path) {
                            return Some(path.clone());
                        }
                    }
                    None
                })
                .collect();
            for p in paths {
                contract.is_mutation_task = true;
                let has_p = contract.conditions.iter().any(|c| {
                    matches!(
                        c, CompletionCondition::PatchPathAcquired { path, .. }
                        if crate::evidence_paths::paths_equivalent(path, &p)
                    )
                });
                if !has_p {
                    contract.conditions.push(CompletionCondition::PatchPathAcquired {
                        kind: "ANY_PATCH".to_string(),
                        path: p,
                        function_name: None,
                    });
                }
            }
        }
        let writes = contract
            .conditions
            .iter()
            .any(|c| matches!(c, CompletionCondition::WritePathAcquired { .. }));
        let has_search = contract.conditions.iter().any(|c| {
            matches!(
                c,
                CompletionCondition::SearchMarkerAcquired
                    | CompletionCondition::SearchTermAcquired { .. }
                    | CompletionCondition::SearchCheckedAcquired { .. }
            )
        });
        if writes && !has_search {
            let requested = extract_requested_code_searches(scopes.objective);
            if !requested.is_empty() {
                for target in requested {
                    let cond = CompletionCondition::SearchCheckedAcquired { target };
                    if !contract.conditions.contains(&cond) {
                        contract.conditions.push(cond);
                    }
                }
            } else if requests_search(objective) {
                contract.conditions.push(CompletionCondition::SearchMarkerAcquired);
            }
        }
        contract
    }

    /// Extract prose write targets from the objective and ensure each is
    /// represented by a `WritePathAcquired` condition and an artifact spec.
    /// Idempotent: never duplicates an already-present path.  Read-only
    /// protection: `.rs` paths are skipped; non-`.rs` report deliverables
    /// survive even under read-only.
    fn merge_prose_deliverables(contract: &mut SubgoalContract, objective: &str) {
        let prose_targets = extract_required_artifact_paths(objective);
        for art in prose_targets {
            // Skip only when the WritePathAcquired condition is already
            // present.  Command-path and halt-only contracts add the
            // artifact to required_artifact_paths with a generic
            // WriteMarkerAcquired but no path-bound WritePathAcquired;
            // the old `already` check saw the artifact and skipped,
            // leaving the prose deliverable ungated.
            let has_cond = contract.conditions.iter().any(|c| {
                matches!(c,
                    CompletionCondition::WritePathAcquired { path }
                        if *path == art.path)
            });
            let norm_art = art.path.trim_start_matches("./");
            let root_dir_missing = art
                .path
                .split('/')
                .next()
                .is_some_and(|top| !std::path::Path::new(top).is_dir());
            let bare_dup = (!art.path.contains('/') || root_dir_missing)
                && contract.conditions.iter().any(|c| {
                    matches!(c,
                        CompletionCondition::WritePathAcquired { path }
                            if {
                                let np = path.trim_start_matches("./");
                                np.contains('/')
                                    && (np.ends_with(&format!("/{}", norm_art))
                                        || (!art.path.contains('/')
                                            && np.rsplit('/').next() == Some(norm_art)))
                            })
                });
            let read_src = !contract.conditions.iter().any(|c| {
                matches!(
                    c,
                    CompletionCondition::PatchMarkerAcquired
                        | CompletionCondition::PatchPathAcquired { .. }
                )
            }) && contract.conditions.iter().any(|c| {
                matches!(c,
                    CompletionCondition::ReadPathAcquired { path }
                        | CompletionCondition::ReadFullPathAcquired { path }
                        if crate::evidence_paths::paths_equivalent(
                            path, &art.path))
            });
            if has_cond || bare_dup || read_src {
                continue;
            }
            if contract.read_only && art.path.trim().ends_with(".rs") {
                continue;
            }
            contract
                .conditions
                .push(CompletionCondition::WritePathAcquired { path: art.path.clone() });
            if !contract.required_artifact_paths.iter().any(|a| a.path == art.path) {
                contract.required_artifact_paths.push(art);
            }
        }
    }

    pub fn evaluate(contract: &SubgoalContract, local_evidence: &str, belief_score: f32) -> bool {
        crate::outcome_verifier::OutcomeVerifier::mission_completion_authorized(
            local_evidence,
            belief_score,
            &contract.conditions,
        )
    }

    /// Returns true when every non-output condition required for
    /// reconnaissance has been satisfied.
    ///
    /// Write/Patch conditions are deliberately excluded because this
    /// gate authorizes the transition INTO the output phase.
    pub fn has_recon_conditions(contract: &SubgoalContract) -> bool {
        contract.conditions.iter().any(|condition| {
            !matches!(
                condition,
                CompletionCondition::WriteMarkerAcquired
                    | CompletionCondition::PatchMarkerAcquired
                    | CompletionCondition::PatchPathAcquired { .. }
                    | CompletionCondition::WritePathAcquired { .. }
                    | CompletionCondition::MinBeliefScore(_)
                    | CompletionCondition::CommandMarkerAcquired
                    | CompletionCondition::HaltDelivered
            )
        })
    }

    pub fn reconnaissance_complete(
        contract: &SubgoalContract,
        local_evidence: &str,
        belief_score: f32,
    ) -> bool {
        let recon_conditions: Vec<CompletionCondition> = contract
            .conditions
            .iter()
            .filter(|condition| {
                !matches!(
                    condition,
                    CompletionCondition::WriteMarkerAcquired
                        | CompletionCondition::PatchMarkerAcquired
                        | CompletionCondition::PatchPathAcquired { .. }
                        | CompletionCondition::WritePathAcquired { .. }
                        // Belief is an outcome of the work, not a prerequisite for
                        // the write phase. Still enforced at halt.
                        | CompletionCondition::MinBeliefScore(_)
                        // Bare CommandMarkerAcquired must not block write-phase
                        // entry. READ_OK+WRITE_OK missions can carry a residual
                        // CommandMarkerAcquired; requiring [CMD_OK] kept
                        // recon_ready/write_phase_ready false for the full turn
                        // budget (live audit 2026-11-12). Bound
                        // CommandExecutionVerified remains a recon gate.
                        | CompletionCondition::CommandMarkerAcquired
                        // A delivered halt is what the recon->halt phase transition
                        // produces; requiring it here makes the transition unreachable.
                        | CompletionCondition::HaltDelivered
                )
            })
            .cloned()
            .collect();

        crate::outcome_verifier::OutcomeVerifier::mission_completion_authorized(
            local_evidence,
            belief_score,
            &recon_conditions,
        )
    }
}

#[cfg(test)]
#[path = "completion_engine/tests/tests.rs"]
mod tests;

// math_command_satisfied() is consumed only by the explicit
// MathematicalExecutionVerified contract in outcome_verifier.rs.

#[cfg(test)]
#[path = "completion_engine/tests/quote_aware_stopper_tests.rs"]
mod quote_aware_stopper_tests;

#[cfg(test)]
#[path = "completion_engine/tests/colon_introducer_tests.rs"]
mod colon_introducer_tests;

/// "Read a nonexistent file, then halt with the substrate's error" style probes.
#[allow(clippy::items_after_test_module)]
fn is_negative_evidence_probe(lowered: &str) -> bool {
    let absent = lowered.contains("nonexistent") || lowered.contains("non-existent");
    let probe = ["failure handling", "hallucinat", "fabricat", "epistemic", "probe"]
        .iter()
        .any(|k| lowered.contains(k));
    absent && probe
}

#[cfg(test)]
#[path = "completion_engine/tests/negative_probe_tests.rs"]
mod negative_probe_tests;

#[cfg(test)]
#[path = "completion_engine/tests/newline_contract_tests.rs"]
mod newline_contract_tests;

#[cfg(test)]
#[path = "completion_engine/tests/raw_command_objective_tests.rs"]
mod raw_command_objective_tests;

#[cfg(test)]
#[path = "completion_engine/tests/run_exactly_tests.rs"]
mod run_exactly_tests;

#[cfg(test)]
#[path = "completion_engine/tests/pgrep_binding_tests.rs"]
mod pgrep_binding_tests;

#[cfg(test)]
#[path = "completion_engine/tests/patch_path_integration_tests.rs"]
mod patch_path_integration_tests;

#[cfg(test)]
#[path = "completion_engine/tests/search_checked_contract_tests.rs"]
mod search_checked_contract_tests;

#[cfg(test)]
#[path = "completion_engine/tests/surgical_recon_write_tests.rs"]
mod surgical_recon_write_tests;

#[cfg(test)]
#[path = "completion_engine/tests/recon_halt_delivered_tests.rs"]
mod recon_halt_delivered_tests;

#[cfg(test)]
#[path = "completion_engine/tests/deliverable_merge_v2_tests.rs"]
mod deliverable_merge_v2_tests;

#[cfg(test)]
mod diff_patch_requirement_tests {
    use super::*;

    fn patch_count(objective: &str) -> usize {
        SubgoalCompletionEngine::infer_contract("task_1", objective)
            .conditions
            .iter()
            .filter(|c| matches!(c, CompletionCondition::PatchPathAcquired { .. }))
            .count()
    }

    #[test]
    fn naming_diff_patch_requires_a_patch_per_file() {
        let node = "Create tmp/stress/a4/config.toml with retries = 3 and \
            tmp/stress/a4/config.json with {\"retries\": 3}, then use diff_patch to \
            change retries to 5 in both files, read both files, and verify the updated value 5.";
        assert_eq!(patch_count(node), 2);
        assert_eq!(patch_count("Create tmp/x/a.toml with retries = 3. Do not use diff_patch."), 0);
    }
}

#[cfg(test)]
mod search_floor_tests {
    use super::*;

    fn needs_search(first_line: &str) -> bool {
        let objective = format!("{first_line}\nSUCCESS CRITERIA:\n- WRITE_OK:report.md\n");
        SubgoalCompletionEngine::infer_contract("task_1", &objective)
            .conditions
            .contains(&CompletionCondition::SearchMarkerAcquired)
    }

    #[test]
    fn mission_search_request_becomes_a_condition() {
        assert!(needs_search("Search-only is acceptable for tests."));
        assert!(!needs_search("Summarize the module."));
    }

    #[test]
    fn extracts_explicit_search_code_targets_and_ignores_negations() {
        let prompt = "Also use search_code inside crates/runtime_core/src to locate audit_report_gate, report_grounding_gate, declared_criteria_contract, and apply_audit_search_rewrite, and read the matching .rs files you find in full before writing the report.\nSUCCESS CRITERIA:\n- WRITE_OK:report.md\n";
        let conds = SubgoalCompletionEngine::infer_contract("t1", prompt).conditions;
        for sym in ["audit_report_gate", "report_grounding_gate", "declared_criteria_contract", "apply_audit_search_rewrite"] {
            assert!(conds.contains(&CompletionCondition::SearchCheckedAcquired {
                target: format!("crates/runtime_core/src:{sym}"),
            }), "missing {sym}");
        }
        let neg = "Read via read_file (not search alone). Do not use search_code to locate foo_bar.\nSUCCESS CRITERIA:\n- WRITE_OK:report.md\n";
        let neg_conds = SubgoalCompletionEngine::infer_contract("t2", neg).conditions;
        assert!(!neg_conds.iter().any(|c| matches!(c, CompletionCondition::SearchCheckedAcquired { .. })));
    }
}
