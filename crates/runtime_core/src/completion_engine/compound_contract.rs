use super::{
    any_word_unnegated, extract_all_named_targets, extract_required_artifact_paths,
    extract_required_command, is_host_observation_objective, structural_analysis_target,
    CompletionCondition, MissionScopes, SubgoalContract,
};

struct CompoundIntents {
    has_patch: bool,
    has_write: bool,
    has_read_intent: bool,
    has_search_memory_intent: bool,
    has_search_intent: bool,
    has_analysis_intent: bool,
}

struct CompoundCriteria {
    read_targets: Vec<String>,
    read_full_targets: Vec<String>,
    write_targets: Vec<String>,
    search_code_terms: Vec<String>,
    search_checked_targets: Vec<String>,
    search_memory_terms: Vec<String>,
}

fn classify_compound_intents(classify_text: &str) -> CompoundIntents {
    let has_targeted = classify_text.contains("targeted edit")
        || classify_text.contains("surgical edit")
        || classify_text.contains("minimal edit")
        || classify_text.contains("not full rewrite")
        || classify_text.contains("not a full rewrite");
    let has_patch = has_targeted
        || any_word_unnegated(classify_text, &["patch", "apply", "fix", "remediate", "mutate"]);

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

    CompoundIntents {
        has_patch,
        has_write,
        has_read_intent,
        has_search_memory_intent,
        has_search_intent,
        has_analysis_intent,
    }
}

fn has_explicit_path_bound_criteria(criteria: &str) -> bool {
    criteria.contains("READ_OK:")
        || criteria.contains("READ_FULL_OK:")
        || criteria.contains("WRITE_OK:")
        || criteria.contains("SEARCH_CODE_OK:")
        || criteria.contains("SEARCH_CHECKED_OK:")
        || criteria.contains("SEARCH_MEMORY_OK:")
        || criteria.contains("PATCH_FUNCTION_OK:")
        || criteria.contains("READ_FUNCTION_OK:")
}

fn extract_compound_criteria(criteria: &str) -> CompoundCriteria {
    CompoundCriteria {
        read_targets: extract_all_named_targets(criteria, "READ_OK:"),
        read_full_targets: extract_all_named_targets(criteria, "READ_FULL_OK:"),
        write_targets: extract_all_named_targets(criteria, "WRITE_OK:"),
        search_code_terms: extract_all_named_targets(criteria, "SEARCH_CODE_OK:"),
        search_checked_targets: extract_all_named_targets(criteria, "SEARCH_CHECKED_OK:"),
        search_memory_terms: extract_all_named_targets(criteria, "SEARCH_MEMORY_OK:"),
    }
}

fn assemble_compound_conditions(
    objective: &str,
    read_only: bool,
    intents: &CompoundIntents,
    criteria: &CompoundCriteria,
) -> (Vec<CompletionCondition>, bool) {
    let mut conditions = Vec::new();
    let mut is_mutation_task = false;

    let has_path_bound_reads =
        !criteria.read_targets.is_empty() || !criteria.read_full_targets.is_empty();
    let has_path_bound_writes = !criteria.write_targets.is_empty();
    let has_search_code_marker = !criteria.search_code_terms.is_empty();
    let has_search_checked_marker = !criteria.search_checked_targets.is_empty();
    let has_search_memory_marker = !criteria.search_memory_terms.is_empty();

    if intents.has_patch && !read_only {
        is_mutation_task = true;
        conditions.push(CompletionCondition::PatchMarkerAcquired);
    }

    // FOREVER FIX: report writes (non-.rs) must not set is_mutation_task.
    // That flag arms the POST-READ MUTATION PIVOT; only real source
    // mutation may set it.
    if (intents.has_write || has_path_bound_writes) && !read_only {
        if criteria.write_targets.iter().any(|p| p.trim().ends_with(".rs")) {
            is_mutation_task = true;
        }
        if has_path_bound_writes {
            for path in &criteria.write_targets {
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
        && !intents.has_patch
        && !intents.has_write
        && !objective.contains("READ_FUNCTION_OK:");

    if has_path_bound_reads {
        for path in &criteria.read_targets {
            conditions.push(CompletionCondition::ReadPathAcquired { path: path.clone() });
        }
        for path in &criteria.read_full_targets {
            conditions.push(CompletionCondition::ReadFullPathAcquired { path: path.clone() });
        }
    } else if intents.has_read_intent && !has_search_code_marker && !structural_search_contract {
        conditions.push(CompletionCondition::ReadMarkerAcquired);
    }

    if structural_search_contract {
        let path = structural_target.as_ref().expect("structural target checked above");
        conditions.push(CompletionCondition::SearchTermAcquired { term: format!("{}:fn", path) });
    } else if has_search_code_marker {
        for term in &criteria.search_code_terms {
            conditions.push(CompletionCondition::SearchTermAcquired { term: term.clone() });
        }
    } else if intents.has_search_intent {
        conditions.push(CompletionCondition::SearchMarkerAcquired);
    }

    for target in &criteria.search_checked_targets {
        conditions.push(CompletionCondition::SearchCheckedAcquired { target: target.clone() });
    }

    if intents.has_search_memory_intent || has_search_memory_marker {
        conditions.push(CompletionCondition::SearchMemoryMarkerAcquired);
    }

    // Analysis/investigation over source code requires actual source evidence.
    // Skipped only when named reads, SEARCH_CODE_OK, or structural search exist.
    if (intents.has_analysis_intent || (intents.has_read_intent && intents.has_search_intent))
        && !has_path_bound_reads
        && !has_search_code_marker
        && !structural_search_contract
    {
        conditions.push(CompletionCondition::SourceCodeEvidenceRequired);
    }

    (conditions, is_mutation_task)
}

fn append_recon_or_command_conditions(
    objective: &str,
    intents: &CompoundIntents,
    criteria: &CompoundCriteria,
    conditions: &mut Vec<CompletionCondition>,
) {
    let has_path_bound_reads =
        !criteria.read_targets.is_empty() || !criteria.read_full_targets.is_empty();
    let has_path_bound_writes = !criteria.write_targets.is_empty();
    let has_search_checked_marker = !criteria.search_checked_targets.is_empty();
    let has_search_memory_marker = !criteria.search_memory_terms.is_empty();

    let has_recon = intents.has_read_intent
        || intents.has_search_intent
        || intents.has_analysis_intent
        || has_path_bound_reads
        || has_search_checked_marker
        || has_search_memory_marker;

    // A contract whose substantive conditions are exclusively search markers
    // does not need a belief threshold; search results are physical evidence.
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
            let threshold = if intents.has_write || intents.has_patch || has_path_bound_writes {
                0.75
            } else {
                0.65
            };
            conditions.push(CompletionCondition::MinBeliefScore(threshold));
        }
    } else if !intents.has_write && !intents.has_patch {
        if let Some(command) = extract_required_command(objective) {
            conditions.push(CompletionCondition::CommandExecutionVerified { command });
        } else if crate::contract_status::objective_is_effectful(objective) {
            conditions.push(CompletionCondition::CommandExecutionVerified {
                command: crate::contract_status::UNBINDABLE_EFFECTFUL_COMMAND.to_string(),
            });
        } else {
            conditions.push(CompletionCondition::CommandMarkerAcquired);
            conditions.push(CompletionCondition::HaltDelivered);
        }
    }
}

fn collect_compound_artifacts(
    objective: &str,
    scopes: &MissionScopes<'_>,
    read_only: bool,
    conditions: &mut Vec<CompletionCondition>,
) -> Vec<crate::completion_engine::ArtifactSpec> {
    // REPORT-UNDER-READONLY: read-only protects source, not report deliverables.
    // Non-.rs WRITE_OK / required artifacts remain; .rs writes stay blocked.
    let mut arts = extract_required_artifact_paths(objective);
    if read_only {
        arts.retain(|a| !a.path.trim().ends_with(".rs"));
        for path in extract_all_named_targets(scopes.criteria, "WRITE_OK:") {
            if path.trim().ends_with(".rs") {
                continue;
            }
            if !conditions.iter().any(
                |c| matches!(c, CompletionCondition::WritePathAcquired { path: p } if p == &path),
            ) {
                conditions.push(CompletionCondition::WritePathAcquired { path: path.clone() });
            }
            if !arts.iter().any(|a| a.path == path) {
                arts.push(crate::completion_engine::ArtifactSpec {
                    path: path.clone(),
                    reason: "report deliverable under read-only audit".into(),
                });
            }
        }
    } else if !arts.is_empty()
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

    arts
}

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
    let intents = classify_compound_intents(classify_text);

    // EXPLICIT NATIVE TOOL CONTRACT: SearchMemory is authoritative unless the
    // mission also declares path-bound criteria that must be preserved.
    if intents.has_search_memory_intent && !has_explicit_path_bound_criteria(scopes.criteria) {
        return SubgoalContract {
            node_id: node_id.to_string(),
            objective: objective.to_string(),
            conditions: vec![CompletionCondition::SearchMemoryMarkerAcquired],
            is_mutation_task: false,
            read_only,
            required_artifact_paths: Vec::new(),
        };
    }

    let criteria = extract_compound_criteria(scopes.criteria);
    let (mut conditions, is_mutation_task) =
        assemble_compound_conditions(objective, read_only, &intents, &criteria);

    append_recon_or_command_conditions(objective, &intents, &criteria, &mut conditions);
    let arts = collect_compound_artifacts(objective, scopes, read_only, &mut conditions);
    crate::completion_engine::filter_unsatisfiable_read_only_commands(read_only, &mut conditions);

    if super::has_declared_bare_marker(scopes.criteria, "ANALYSIS_OK", scopes.has_criteria_header())
        && !conditions.iter().any(|c| matches!(c, CompletionCondition::HaltDelivered))
    {
        conditions.push(CompletionCondition::HaltDelivered);
    }

    SubgoalContract {
        node_id: node_id.to_string(),
        objective: objective.to_string(),
        conditions,
        is_mutation_task,
        read_only,
        required_artifact_paths: arts,
    }
}
