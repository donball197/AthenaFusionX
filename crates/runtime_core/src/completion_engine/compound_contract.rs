use super::{
    any_word_unnegated, extract_all_named_targets, extract_required_artifact_paths,
    extract_required_command, is_host_observation_objective, structural_analysis_target,
    CompletionCondition, MissionScopes, SubgoalContract,
};

/// Compound-intent contract: detects every material intent (read, search,
/// write, patch, analysis) independently and assembles an AND contract.
/// Runs only after every early-return branch has declined.
pub(super) fn build_compound_contract(
    node_id: &str,
    objective: &str,
    scopes: &MissionScopes<'_>,
    classify_text: &str,
    read_only: bool,
) -> SubgoalContract {
    let mut conditions = Vec::new();
    let mut is_mutation_task = false;

    // Detect every material intent independently.
    //
    // A compound objective such as:
    //   read X, search Y, analyze findings, write Z
    //
    // must produce an AND contract:
    //   READ + SEARCH + WRITE + evidence threshold
    //
    // Previously the write/mutation branch was mutually exclusive with
    // reconnaissance, causing WRITE_OK to masquerade as full completion.

    let has_targeted = classify_text.contains("targeted edit")
        || classify_text.contains("surgical edit")
        || classify_text.contains("minimal edit")
        || classify_text.contains("not full rewrite")
        || classify_text.contains("not a full rewrite");
    let has_patch = has_targeted
        || any_word_unnegated(
            classify_text, &["patch", "apply", "fix", "remediate", "mutate"]
        );

    let has_write = any_word_unnegated(
        classify_text,
        &["write", "export", "save", "implement", "integrate", "create", "synthesize"],
    );

    let has_read_intent =
        any_word_unnegated(classify_text, &["read", "inspect", "examine", "review", "open"]);

    let has_search_memory_intent =
        any_word_unnegated(classify_text, &["searchmemory", "search_memory"])
            || (any_word_unnegated(classify_text, &["search"])
                && any_word_unnegated(classify_text, &["memory"])
                && !is_host_observation_objective(classify_text));

    let has_search_intent =
        any_word_unnegated(classify_text, &["search", "find", "scan", "grep", "locate"])
            && !has_search_memory_intent;

    let has_analysis_intent = any_word_unnegated(
        classify_text,
        &[
            "analyze",
            "analyse",
            "analysis",
            "investigate",
            "audit",
            "compare",
            "comparison",
            "synthesize",
            "synthesis",
        ],
    );

    // EXPLICIT NATIVE TOOL CONTRACT:
    // SearchMemory is authoritative when explicitly requested. Do not
    // reinterpret the directive as filesystem search, source analysis,
    // command execution, or a generic belief-threshold task.
    // SearchMemory is authoritative when explicitly requested -- BUT
    // when the mission ALSO names path-bound criteria (READ_OK:,
    // WRITE_OK:), do not discard them. Fall through so the intent
    // block below preserves every declared criterion.
    let has_explicit_path_bound = scopes.criteria.contains("READ_OK:")
        || scopes.criteria.contains("WRITE_OK:")
        || scopes.criteria.contains("SEARCH_CODE_OK:")
        || scopes.criteria.contains("SEARCH_CHECKED_OK:")
        || scopes.criteria.contains("SEARCH_MEMORY_OK:")
        || scopes.criteria.contains("PATCH_FUNCTION_OK:")
        || scopes.criteria.contains("READ_FUNCTION_OK:");
    if has_search_memory_intent && !has_explicit_path_bound {
        return SubgoalContract {
            node_id: node_id.to_string(),
            objective: objective.to_string(),
            conditions: vec![CompletionCondition::SearchMemoryMarkerAcquired],
            is_mutation_task: false,
            read_only,
            required_artifact_paths: Vec::new(),
        };
    }

    // Detect explicit path-bound criteria. When present, they are
    // authoritative for their respective category: emit one typed
    // condition per named target instead of the path-blind default.
    // Every OTHER declared criterion is preserved.
    let read_targets = extract_all_named_targets(scopes.criteria, "READ_OK:");
    let write_targets = extract_all_named_targets(scopes.criteria, "WRITE_OK:");
    let search_code_terms = extract_all_named_targets(scopes.criteria, "SEARCH_CODE_OK:");
    let search_checked_targets = extract_all_named_targets(scopes.criteria, "SEARCH_CHECKED_OK:");
    let search_memory_terms = extract_all_named_targets(scopes.criteria, "SEARCH_MEMORY_OK:");
    let has_path_bound_reads = !read_targets.is_empty();
    let has_path_bound_writes = !write_targets.is_empty();
    let has_search_code_marker = !search_code_terms.is_empty();
    let has_search_checked_marker = !search_checked_targets.is_empty();
    let has_search_memory_marker = !search_memory_terms.is_empty();

    if has_patch && !read_only {
        is_mutation_task = true;
        conditions.push(CompletionCondition::PatchMarkerAcquired);
    }

    // FOREVER FIX: report writes (non-.rs) must not set is_mutation_task.
    // That flag arms the POST-READ MUTATION PIVOT; only real source
    // mutation may set it.
    if (has_write || has_path_bound_writes) && !read_only {
        let any_source_write = write_targets.iter().any(|p| p.trim().ends_with(".rs"));
        if any_source_write {
            is_mutation_task = true;
        }
        if has_path_bound_writes {
            for path in &write_targets {
                conditions.push(CompletionCondition::WritePathAcquired { path: path.clone() });
            }
        } else {
            conditions.push(CompletionCondition::WriteMarkerAcquired);
        }
    }

    let structural_target = structural_analysis_target(objective);
    let structural_search_contract = structural_target.is_some()
        && !has_path_bound_reads
        && !has_search_code_marker
        && !has_search_checked_marker
        && !has_patch
        && !has_write
        && !objective.contains("READ_FUNCTION_OK:");

    if has_path_bound_reads {
        for path in &read_targets {
            conditions.push(CompletionCondition::ReadPathAcquired { path: path.clone() });
        }
    } else if has_read_intent && !has_search_code_marker && !structural_search_contract {
        conditions.push(CompletionCondition::ReadMarkerAcquired);
    }

    if structural_search_contract {
        let path = structural_target.as_ref().expect("structural target checked above");

        conditions.push(CompletionCondition::SearchTermAcquired { term: format!("{}:fn", path) });
    } else if has_search_code_marker {
        for term in &search_code_terms {
            conditions.push(CompletionCondition::SearchTermAcquired { term: term.clone() });
        }
    } else if has_search_intent {
        conditions.push(CompletionCondition::SearchMarkerAcquired);
    }

    for target in &search_checked_targets {
        conditions.push(CompletionCondition::SearchCheckedAcquired { target: target.clone() });
    }

    if has_search_memory_intent || has_search_memory_marker {
        conditions.push(CompletionCondition::SearchMemoryMarkerAcquired);
    }

    // Analysis/investigation over source code requires actual source
    // evidence. This is deliberately independent of WRITE_OK.
    // SourceCodeEvidenceRequired is skipped ONLY when path-bound reads
    // exist. Named reads are strictly stronger than "any source file".
    // Skip when a stronger SEARCH_CODE_OK: criterion already exists.
    //
    // NOTE: SEARCH_CHECKED_OK does NOT skip this. A checked-search
    // criterion proves a search ran; it does not prove source was read.
    // Removing the historical suppression closes the run a4530759
    // search-only-completion loophole. See also outcome_verifier's
    // SourceCodeEvidenceRequired arm, which now requires an actual
    // [READ_OK]/[READ_CHUNK_OK] path.
    if (has_analysis_intent || (has_read_intent && has_search_intent))
        && !has_path_bound_reads
        && !has_search_code_marker
        && !structural_search_contract
    {
        conditions.push(CompletionCondition::SourceCodeEvidenceRequired);
    }

    // Recon-only objectives still need a belief threshold. A mission
    // that names specific READ_OK: targets counts as recon: the named
    // reads are the reconnaissance contract.
    let has_recon = has_read_intent
        || has_search_intent
        || has_analysis_intent
        || has_path_bound_reads
        || has_search_checked_marker
        || has_search_memory_marker;

    // A contract whose substantive conditions are exclusively search
    // markers does not need a belief threshold. The search marker is
    // itself the physical evidence; the threshold requires an
    // additional level of cognitive confidence that a search
    // producing its matches does not, by itself, generate. That has
    // blocked completion of search-only nodes whose physical criteria
    // were already satisfied -- the post-search expansion in the
    // cortical loop would inject read_file hypotheses to raise
    // belief, and the injected strategy would pin the node in a loop
    // instead of completing on the search result it already had.
    //
    // A belief threshold is still added when the contract requires
    // reads, writes, patches, or analysis: in those cases belief is
    // a proxy for "the cortex explored enough" before mutating the
    // substrate or committing to an analysis conclusion.
    let only_search_markers = !conditions.is_empty()
        && conditions.iter().all(|c| {
            matches!(
                c,
                CompletionCondition::SearchTermAcquired { .. }
                    | CompletionCondition::SearchCheckedAcquired { .. }
                    | CompletionCondition::SearchMarkerAcquired
                    | CompletionCondition::SearchMemoryMarkerAcquired
            )
        });

    if has_recon {
        if !only_search_markers {
            let threshold =
                if has_write || has_patch || has_path_bound_writes { 0.75 } else { 0.65 };
            conditions.push(CompletionCondition::MinBeliefScore(threshold));
        }
    } else if !has_write && !has_patch {
        // Pure command objectives require physical evidence for the
        // exact requested command. A generic [CMD_OK] only proves that
        // some command succeeded and is therefore insufficient.
        if let Some(command) = extract_required_command(objective) {
            conditions.push(CompletionCondition::CommandExecutionVerified { command });
        } else if crate::contract_status::objective_is_effectful(objective) {
            conditions.push(CompletionCondition::CommandExecutionVerified {
                command: crate::contract_status::UNBINDABLE_EFFECTFUL_COMMAND.to_string(),
            });
        } else {
            // Preserve the legacy contract only when the objective does
            // not expose a command string that can be bound deterministically.
            conditions.push(CompletionCondition::CommandMarkerAcquired);
            conditions.push(CompletionCondition::HaltDelivered);
        }
    }

    // When the mission declares read-only intent, no artifact can be
    // produced -- handle_execute refuses every write/patch/synthesize
    // action -- so required_artifact_paths must be empty. Otherwise
    // ContractEvaluator would demand a [WRITE_OK] marker for a path
    // that can never be written, and the node would never satisfy its
    // contract.
    // REPORT-UNDER-READONLY: read-only protects source, not report deliverables.
    // Non-.rs WRITE_OK / required artifacts remain; .rs writes stay blocked.
    let mut arts = extract_required_artifact_paths(objective);
    if read_only {
        arts.retain(|a| !a.path.trim().ends_with(".rs"));
    }
    if read_only {
        // Emit path-bound report writes from criteria (non-.rs only).
        for path in extract_all_named_targets(scopes.criteria, "WRITE_OK:") {
            if path.trim().ends_with(".rs") {
                continue;
            }
            if !conditions.iter().any(|c| {
                matches!(
                    c,
                    CompletionCondition::WritePathAcquired { path: p } if p == &path
                )
            }) {
                conditions.push(CompletionCondition::WritePathAcquired { path: path.clone() });
            }
            if !arts.iter().any(|a| a.path == path) {
                arts.push(crate::completion_engine::ArtifactSpec {
                    path: path.clone(),
                    reason: "report deliverable under read-only audit".into(),
                });
            }
        }
    }
    if !read_only
        && !arts.is_empty()
        && !conditions.iter().any(|c| {
            matches!(
                c,
                CompletionCondition::PatchMarkerAcquired
                    | CompletionCondition::PatchPathAcquired { .. }
                    | CompletionCondition::WriteMarkerAcquired
                    | CompletionCondition::WritePathAcquired { .. }
            )
        })
    {
        conditions.push(CompletionCondition::WriteMarkerAcquired);
    }

    if super::has_declared_bare_marker(scopes.criteria, "ANALYSIS_OK", scopes.has_criteria_header())
        && !conditions.iter().any(|c| matches!(c, CompletionCondition::HaltDelivered))
    {
        conditions.push(CompletionCondition::HaltDelivered);
    }

    crate::completion_engine::SubgoalContract {
        node_id: node_id.to_string(),
        objective: objective.to_string(),
        conditions,
        is_mutation_task,
        read_only,
        required_artifact_paths: arts,
    }
}
