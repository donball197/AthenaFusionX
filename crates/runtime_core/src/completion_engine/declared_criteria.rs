use super::{
    extract_required_command, requires_semantic_verification, ArtifactSpec, CompletionCondition,
    SubgoalContract,
};

/// Collect every target named on a `<marker><target>` line of a mission.
///
/// Unlike `extract_named_target` (single first-match), this scans the
/// entire objective, deduplicates, and returns targets in order of
/// appearance.
pub(crate) fn extract_all_named_targets(objective: &str, marker: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = objective[search_from..].find(marker) {
        let pos = search_from + rel;
        let valid_prefix = pos == 0
            || objective[..pos]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '`');
        let remainder = &objective[pos + marker.len()..];
        if valid_prefix {
            if let Some(raw_line) = remainder.lines().next() {
                // Stop before another `_OK:` marker sharing the same line.
                let mut end = raw_line.len();
                let mut offset = 0usize;
                for tok in raw_line.split_whitespace() {
                    if let Some(found) = raw_line[offset..].find(tok) {
                        let tok_start = offset + found;
                        if tok_start > 0 && tok.contains("_OK:") {
                            end = tok_start;
                            break;
                        }
                        offset = tok_start + tok.len();
                    }
                }
                let target = raw_line[..end].trim().trim_matches('`').trim_matches('"');
                if !target.is_empty() && !out.iter().any(|t| t == target) {
                    out.push(target.to_string());
                }
            }
        }
        search_from = pos + marker.len();
    }
    out
}

pub(super) fn has_declared_bare_marker(
    criteria_text: &str,
    marker: &str,
    has_criteria_header: bool,
) -> bool {
    if has_criteria_header {
        return criteria_text.contains(marker);
    }

    // Without a criteria header, `criteria_text` is the full prompt prose.
    // Only treat a bare marker (CMD_OK, ANALYSIS_OK, etc.) as a declared
    // condition when it appears on its own marker line, not backticked or
    // discussed inside a prose sentence.
    criteria_text.lines().any(|line| {
        let trimmed = line.trim();
        let item = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .unwrap_or(trimmed)
            .trim();
        item == marker || item.strip_prefix(marker).is_some_and(|rest| rest.starts_with(':'))
    })
}

pub(super) fn detect_read_only(text: &str) -> bool {
    let lower = text.to_lowercase();
    const DIRECT: &[&str] = &["read-only", "read only", "audit only"];
    if DIRECT.iter().any(|p| lower.contains(p)) {
        return true;
    }
    const NEGATED: &[&str] = &[
        "do not modify any",
        "don't modify any",
        "without modifying any",
        "do not modify files",
        "don't modify files",
        "without modifying files",
        "do not modify, create",
        "do not modify/create",
        "do not write any",
        "don't write any",
        "without writing any",
        "do not create any",
        "don't create any",
        "do not change any",
        "don't change any",
        "no files may be modified",
        "must not be modified",
        "must not modify",
    ];
    NEGATED.iter().any(|p| crate::cortical::read_only_gate::has_unscoped_negated_phrase(&lower, p))
}

pub(super) fn is_code_or_test_source_path(path: &str) -> bool {
    let p = path.trim().trim_matches('`').trim_matches('"').to_ascii_lowercase();
    [
        ".rs", ".py", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".go", ".c", ".cc", ".cpp",
        ".cxx", ".h", ".hpp", ".java", ".kt", ".swift", ".rb", ".sh", ".svelte", ".vue", ".mts",
        ".cts",
    ]
    .iter()
    .any(|ext| p.ends_with(ext))
}

pub(super) fn declared_criteria_contract(
    node_id: &str,
    criteria_text: &str,
    full_text: &str,
    read_only: bool,
    has_criteria_header: bool,
) -> Option<SubgoalContract> {
    let mut conditions: Vec<CompletionCondition> = Vec::new();
    let mut required_artifact_paths: Vec<ArtifactSpec> = Vec::new();

    for path in extract_all_named_targets(criteria_text, "READ_OK:") {
        conditions.push(CompletionCondition::ReadPathAcquired { path });
    }

    for path in extract_all_named_targets(criteria_text, "WRITE_OK:") {
        if read_only && is_code_or_test_source_path(&path) {
            continue;
        }
        conditions.push(CompletionCondition::WritePathAcquired { path: path.clone() });
        required_artifact_paths.push(ArtifactSpec {
            path,
            reason: if read_only {
                "report deliverable under read-only audit".into()
            } else {
                "output_deliverable".into()
            },
        });
    }

    if !read_only {
        let mut pushed_typed_patch = false;
        for target in extract_all_named_targets(criteria_text, "DIFF_PATCH_OK:") {
            let path = target.trim().to_string();
            if !path.is_empty() {
                conditions.push(CompletionCondition::PatchPathAcquired {
                    kind: "DIFF_PATCH_OK".to_string(),
                    path,
                    function_name: None,
                });
                pushed_typed_patch = true;
            }
        }
        for target in extract_all_named_targets(criteria_text, "REPLACE_LINES_OK:") {
            let path = target.trim().to_string();
            if !path.is_empty() {
                conditions.push(CompletionCondition::PatchPathAcquired {
                    kind: "REPLACE_LINES_OK".to_string(),
                    path,
                    function_name: None,
                });
                pushed_typed_patch = true;
            }
        }
        for target in extract_all_named_targets(criteria_text, "PATCH_FUNCTION_OK:") {
            let mut parts = target.splitn(2, ':');
            let p = parts.next().unwrap_or("").trim().to_string();
            let f = parts.next().unwrap_or("").trim().to_string();
            if !p.is_empty() {
                conditions.push(CompletionCondition::PatchPathAcquired {
                    kind: "PATCH_FUNCTION_OK".to_string(),
                    path: p,
                    function_name: if f.is_empty() { None } else { Some(f) },
                });
                pushed_typed_patch = true;
            }
        }
        if !pushed_typed_patch
            && (criteria_text.contains("PATCH_FUNCTION_OK:")
                || criteria_text.contains("DIFF_PATCH_OK:")
                || criteria_text.contains("REPLACE_LINES_OK:"))
        {
            conditions.push(CompletionCondition::PatchMarkerAcquired);
        }
    }

    for target in extract_all_named_targets(criteria_text, "SEARCH_CODE_OK:") {
        // Preserve the full "<path>:<term>" form. Stripping the path collapsed
        // `crates:unimplemented!` and `bins:unimplemented!` into one bare
        // term, so a single `crates` search satisfied both criteria and the
        // cortex declared terminal before the `bins` search ran. The DAG
        // verifier must see the same path binding. search_term_satisfied
        // already enforces the path:term contract.
        conditions.push(CompletionCondition::SearchTermAcquired { term: target });
    }

    for target in extract_all_named_targets(criteria_text, "SEARCH_CHECKED_OK:") {
        conditions.push(CompletionCondition::SearchCheckedAcquired { target });
    }

    if has_declared_bare_marker(criteria_text, "SEARCH_MEMORY_OK", has_criteria_header) {
        conditions.push(CompletionCondition::SearchMemoryMarkerAcquired);
    }

    if has_declared_bare_marker(criteria_text, "DAG_LINEAGE_OK", has_criteria_header)
        || criteria_text.contains("LINEAGE MODE: INHERIT_ONLY")
    {
        conditions.push(CompletionCondition::LineageEvidenceAcquired);
    }

    for target in extract_all_named_targets(criteria_text, "READ_FUNCTION_OK:") {
        let mut parts = target.splitn(2, ':');
        let path = parts.next().unwrap_or("").trim().to_string();
        let function_name = parts.next().unwrap_or("").trim().to_string();
        if !path.is_empty() && !function_name.is_empty() {
            conditions
                .push(CompletionCondition::ReadFunctionMarkerAcquired { path, function_name });
        }
    }

    let mut named_cmds = if has_criteria_header {
        extract_all_named_targets(criteria_text, "CMD_OK:")
    } else {
        Vec::new()
    };
    if has_criteria_header {
        for cmd in extract_all_named_targets(criteria_text, "COMMAND_OK:") {
            if !named_cmds.contains(&cmd) {
                named_cmds.push(cmd);
            }
        }
    }
    if !named_cmds.is_empty() {
        for command in named_cmds {
            conditions.push(CompletionCondition::CommandExecutionVerified { command });
        }
    } else if has_declared_bare_marker(criteria_text, "CMD_OK", has_criteria_header) {
        if let Some(command) = extract_required_command(full_text) {
            conditions.push(CompletionCondition::CommandExecutionVerified { command });
        } else if crate::contract_status::objective_is_effectful(full_text) {
            conditions.push(CompletionCondition::CommandExecutionVerified {
                command: crate::contract_status::UNBINDABLE_EFFECTFUL_COMMAND.to_string(),
            });
        } else {
            conditions.push(CompletionCondition::CommandMarkerAcquired);
        }
    }

    if has_declared_bare_marker(criteria_text, "CMD_FAIL_OK", has_criteria_header) {
        conditions.push(CompletionCondition::ExpectedFailureEvidenced);
    }

    // Infer command execution requirements from explicit "run:" directives
    // in the objective body. A compound objective like "Create file X.
    // After writing the file, run: <cmd>" must not complete on the write
    // alone -- the run is a separate success criterion. Only fires when no
    // explicit command condition was declared, so CMD_OK criteria always
    // take priority. Without this, a write+run node completes after the
    // write with zero execution proof (Mission 03: node 2 declared success
    // after WRITE_OK without ever running pytest).
    if !conditions.iter().any(|c| {
        matches!(
            c,
            CompletionCondition::CommandExecutionVerified { .. }
                | CompletionCondition::CommandMarkerAcquired
                | CompletionCondition::ExpectedFailureEvidenced
                | CompletionCondition::MathematicalExecutionVerified { .. }
        )
    }) {
        let body_lower = full_text.to_ascii_lowercase();
        let has_run_directive = body_lower.contains("run:") || body_lower.contains("then run ");
        if has_run_directive {
            if let Some(command) = extract_required_command(full_text) {
                conditions.push(CompletionCondition::CommandExecutionVerified { command });
            }
        }
    }

    if conditions.is_empty() {
        return None;
    }

    let only_search_markers = conditions.iter().all(|c| {
        matches!(
            c,
            CompletionCondition::SearchTermAcquired { .. }
                | CompletionCondition::SearchCheckedAcquired { .. }
                | CompletionCondition::SearchMarkerAcquired
                | CompletionCondition::SearchMemoryMarkerAcquired
        )
    });
    let has_output = conditions.iter().any(|c| {
        matches!(
            c,
            CompletionCondition::WritePathAcquired { .. }
                | CompletionCondition::WriteMarkerAcquired
                | CompletionCondition::PatchMarkerAcquired
                | CompletionCondition::PatchPathAcquired { .. }
        )
    });
    let has_recon = conditions.iter().any(|c| {
        matches!(
            c,
            CompletionCondition::ReadPathAcquired { .. }
                | CompletionCondition::ReadMarkerAcquired
                | CompletionCondition::ReadFunctionMarkerAcquired { .. }
                | CompletionCondition::SearchTermAcquired { .. }
                | CompletionCondition::SearchCheckedAcquired { .. }
                | CompletionCondition::SearchMarkerAcquired
                | CompletionCondition::SearchMemoryMarkerAcquired
                | CompletionCondition::SourceCodeEvidenceRequired
        )
    });

    if has_recon && !only_search_markers {
        let threshold = if has_output { 0.75 } else { 0.65 };
        conditions.push(CompletionCondition::MinBeliefScore(threshold));
    }

    // Analysis-intent contract must also require source-code evidence,
    // even when the criteria block declares only search markers.
    //
    // Confirmed defect (2026-11-13): a mission whose criteria were two
    // SEARCH_CHECKED_OK: targets plus ANALYSIS_OK produced a contract of
    // [SearchCheckedAcquired, SearchCheckedAcquired] that could be
    // satisfied without reading any file. Patch G added the same check
    // in infer_contract's intent-detection path, but that path is
    // bypassed because declared_criteria_contract returns early when
    // any recognized criterion is present. The fix must live HERE.
    //
    // SEARCH_CHECKED_OK accepts documented no-match as success, so it
    // cannot establish that source was inspected. SEARCH_CODE_OK
    // requires matches to be found, which is genuine evidence that
    // code exists at the target. Only the checked form needs the
    // additional constraint.
    let has_analysis_signal =
        has_declared_bare_marker(criteria_text, "ANALYSIS_OK", has_criteria_header)
            || requires_semantic_verification(full_text);
    let has_checked_search = criteria_text.contains("SEARCH_CHECKED_OK:");
    let has_explicit_read_or_positive_search = conditions.iter().any(|c| {
        matches!(
            c,
            CompletionCondition::ReadPathAcquired { .. }
                | CompletionCondition::ReadMarkerAcquired
                | CompletionCondition::ReadFunctionMarkerAcquired { .. }
                | CompletionCondition::SearchTermAcquired { .. }
        )
    });
    let is_inherit_only = criteria_text.contains("DAG_LINEAGE_OK")
        || criteria_text.contains("LINEAGE MODE: INHERIT_ONLY");
    if (only_search_markers || has_output)
        && !has_explicit_read_or_positive_search
        && !is_inherit_only
        && has_analysis_signal
        && has_checked_search
        && !conditions.iter().any(|c| matches!(c, CompletionCondition::SourceCodeEvidenceRequired))
    {
        conditions.push(CompletionCondition::SourceCodeEvidenceRequired);
    }

    // ANALYSIS_OK means the deliverable is the halt report itself. A
    // node that declares ANALYSIS_OK must produce one, no matter what
    // other criteria it carries. Without this, a SEARCH_CHECKED_OK +
    // ANALYSIS_OK node can satisfy its physical criteria and terminate
    // without emitting the report its objective asked for.
    if has_declared_bare_marker(criteria_text, "ANALYSIS_OK", has_criteria_header)
        && !conditions.iter().any(|c| matches!(c, CompletionCondition::HaltDelivered))
    {
        conditions.push(CompletionCondition::HaltDelivered);
    }

    let read_only = read_only
        && !conditions.iter().any(|c| matches!(c, CompletionCondition::ExpectedFailureEvidenced));
    let has_source_mutation = conditions.iter().any(|c| match c {
        CompletionCondition::PatchMarkerAcquired
        | CompletionCondition::PatchPathAcquired { .. } => true,
        CompletionCondition::WritePathAcquired { path } => path.trim().ends_with(".rs"),
        _ => false,
    });
    Some(SubgoalContract {
        node_id: node_id.to_string(),
        objective: full_text.to_string(),
        is_mutation_task: if read_only { has_source_mutation } else { has_output },
        read_only,
        conditions,
        required_artifact_paths,
    })
}
