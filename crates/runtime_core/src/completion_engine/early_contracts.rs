use super::{
    detect_read_only, extract_all_named_targets, extract_required_command,
    is_host_observation_objective, is_lineage_inherit_only_objective, is_negative_evidence_probe,
    CompletionCondition, MissionScopes, SubgoalContract,
};

fn contract(
    node_id: &str,
    objective: &str,
    mut conditions: Vec<CompletionCondition>,
    is_mutation_task: bool,
    read_only: bool,
) -> SubgoalContract {
    crate::completion_engine::filter_unsatisfiable_read_only_commands(read_only, &mut conditions);
    SubgoalContract {
        node_id: node_id.to_string(),
        objective: objective.to_string(),
        conditions,
        is_mutation_task,
        read_only,
        required_artifact_paths: Vec::new(),
    }
}

/// READ-ONLY INTENT DETECTION.
///
/// When the mission declares read-only intent, the contract carries this
/// flag and the cortical loop's handle_execute refuses every write, patch,
/// and synthesize action before the ActionGate is consulted. Marker-string
/// authority lives in the criteria block, not in the whole mission text.
/// FOREVER FIX: only *source* mutation criteria force read_only=false. A
/// report WRITE_OK of a non-.rs path must not disarm read-only intent.
pub(super) fn compute_read_only(scopes: &MissionScopes<'_>, objective: &str) -> bool {
    let prose = without_cli_flags(objective);
    let root_prose = without_cli_flags(scopes.root_directive);
    let declared_source_mutation = scopes.criteria.contains("PATCH_FUNCTION_OK:")
        || scopes.criteria.contains("DIFF_PATCH_OK:")
        || scopes.criteria.contains("REPLACE_LINES_OK:")
        || extract_all_named_targets(scopes.criteria, "WRITE_OK:")
            .iter()
            .any(|p| super::declared_criteria::is_code_or_test_source_path(p));
    !declared_source_mutation
        && (detect_read_only(&prose)
            || detect_read_only(&root_prose)
            || crate::cortical::read_only_gate::mission_read_only_intent(&prose)
            || crate::cortical::read_only_gate::mission_read_only_intent(&root_prose))
}

/// Drop `-x` / `--x` tokens so command flags are not read as mission intent.
fn without_cli_flags(text: &str) -> String {
    text.split_inclusive(char::is_whitespace)
        .filter(|t| {
            let t = t.trim().trim_start_matches(['`', '"', '\'', '(']);
            !(t.len() > 1 && t.starts_with('-'))
        })
        .collect()
}

/// Early-return contract branches of `infer_contract_raw`, in the original
/// order. The order is the semantics: do not reorder.
pub(super) fn try_early_contract(
    node_id: &str,
    objective: &str,
    scopes: &MissionScopes<'_>,
    classify_text: &str,
    read_only: bool,
) -> Option<SubgoalContract> {
    if let Some(c) = try_patch_function(node_id, objective, scopes, classify_text, read_only) {
        return Some(c);
    }
    if let Some(c) = try_read_function(node_id, objective, scopes, read_only) {
        return Some(c);
    }
    if let Some(c) = try_lineage(node_id, objective, classify_text, read_only) {
        return Some(c);
    }
    if let Some(c) = try_negative_probe(node_id, objective, classify_text) {
        return Some(c);
    }
    if let Some(c) = try_inline_analysis(node_id, objective, scopes) {
        return Some(c);
    }
    if let Some(c) = try_host_observation(node_id, objective, classify_text, read_only) {
        return Some(c);
    }
    if let Some(c) = try_math(node_id, objective, read_only) {
        return Some(c);
    }
    try_leading_command(node_id, objective, classify_text, read_only)
}

/// Explicit PATCH_FUNCTION_OK contract. Guarded by !read_only so a READ-ONLY
/// mission mentioning patch_function cannot produce a mutation condition.
fn try_patch_function(
    node_id: &str,
    objective: &str,
    scopes: &MissionScopes<'_>,
    classify_text: &str,
    read_only: bool,
) -> Option<SubgoalContract> {
    if (scopes.criteria.contains("PATCH_FUNCTION_OK:")
        || (classify_text.contains("patch_function") && !classify_text.contains("read_function")))
        && !read_only
    {
        return Some(contract(
            node_id,
            objective,
            vec![CompletionCondition::PatchMarkerAcquired],
            true,
            read_only,
        ));
    }
    None
}

/// Explicit READ_FUNCTION_OK contract.
fn try_read_function(
    node_id: &str,
    objective: &str,
    scopes: &MissionScopes<'_>,
    read_only: bool,
) -> Option<SubgoalContract> {
    let pos = scopes.criteria.find("READ_FUNCTION_OK:")?;
    let remainder = &scopes.criteria[pos + "READ_FUNCTION_OK:".len()..];
    let target = remainder.lines().next().unwrap_or("").trim().trim_matches('`').trim_matches('"');
    let mut parts = target.splitn(2, ':');
    let path = parts.next().unwrap_or("").trim().to_string();
    let func = parts.next().unwrap_or("").trim().to_string();
    if !path.is_empty() && !func.is_empty() {
        return Some(contract(
            node_id,
            objective,
            vec![CompletionCondition::ReadFunctionMarkerAcquired { path, function_name: func }],
            false,
            read_only,
        ));
    }
    None
}

fn try_lineage(
    node_id: &str,
    objective: &str,
    classify_text: &str,
    read_only: bool,
) -> Option<SubgoalContract> {
    if objective.contains("LINEAGE MODE: INHERIT_ONLY")
        || classify_text.contains("lineage mode: inherit_only")
        || is_lineage_inherit_only_objective(classify_text)
    {
        return Some(contract(
            node_id,
            objective,
            vec![CompletionCondition::LineageEvidenceAcquired],
            false,
            read_only,
        ));
    }
    None
}

/// Negative-evidence probes (e.g. "read a nonexistent file, then halt"): the
/// target path is declared absent, so ReadPathAcquired can never be met. The
/// halt that quotes the substrate failure is the deliverable.
fn try_negative_probe(
    node_id: &str,
    objective: &str,
    classify_text: &str,
) -> Option<SubgoalContract> {
    if is_negative_evidence_probe(classify_text) {
        return Some(contract(
            node_id,
            objective,
            vec![CompletionCondition::HaltDelivered],
            false,
            true,
        ));
    }
    None
}

/// Inline-analysis contract: no reads, searches, report writes, or belief
/// threshold.
fn try_inline_analysis(
    node_id: &str,
    objective: &str,
    scopes: &MissionScopes<'_>,
) -> Option<SubgoalContract> {
    let has_non_source_write_ok = extract_all_named_targets(scopes.criteria, "WRITE_OK:")
        .into_iter()
        .any(|p| !p.trim().ends_with(".rs"));
    if super::has_declared_bare_marker(scopes.criteria, "ANALYSIS_OK", scopes.has_criteria_header())
        && !scopes.criteria.contains("READ_OK:")
        && !scopes.criteria.contains("READ_FULL_OK:")
        && !scopes.criteria.contains("SEARCH_CODE_OK:")
        && !scopes.criteria.contains("SEARCH_CHECKED_OK:")
        && !has_non_source_write_ok
    {
        return Some(contract(
            node_id,
            objective,
            vec![CompletionCondition::HaltDelivered],
            false,
            true,
        ));
    }
    None
}

/// Native host observation is a physical execution contract. It takes
/// precedence over generic "inspect/investigate" source analysis because the
/// requested facts exist only in live host state.
fn try_host_observation(
    node_id: &str,
    objective: &str,
    classify_text: &str,
    read_only: bool,
) -> Option<SubgoalContract> {
    if is_host_observation_objective(classify_text) {
        return Some(contract(
            node_id,
            objective,
            vec![CompletionCondition::CommandExecutionVerified {
                command: "uptime; df -h /; free -m".to_string(),
            }],
            false,
            read_only,
        ));
    }
    None
}

/// The mathematical planner emits an explicit contract marker. It is a
/// protocol boundary, not inference from evidence strings such as "ALL TABLE".
fn try_math(node_id: &str, objective: &str, read_only: bool) -> Option<SubgoalContract> {
    if !objective.contains("MATHEMATICAL_EXECUTION_VERIFIED:") {
        return None;
    }
    let command = extract_required_command(objective)?;
    Some(contract(
        node_id,
        objective,
        vec![CompletionCondition::MathematicalExecutionVerified { command }],
        false,
        read_only,
    ))
}

/// A directive that LEADS with an explicit command verb ("Execute ...",
/// "Run ...") followed by a recognized binary is a command objective, not a
/// mutation objective, even if its verification clause mentions a "patch" as
/// a noun. Only applies when the directive *begins* with the verb, so a
/// compound directive like "Patch X and then run cargo check" keeps its
/// patch requirement.
fn try_leading_command(
    node_id: &str,
    objective: &str,
    classify_text: &str,
    read_only: bool,
) -> Option<SubgoalContract> {
    if !(classify_text.starts_with("execute ") || classify_text.starts_with("run ")) {
        return None;
    }
    let command = extract_required_command(objective)?;
    Some(contract(
        node_id,
        objective,
        vec![CompletionCondition::CommandExecutionVerified { command }],
        false,
        read_only,
    ))
}
