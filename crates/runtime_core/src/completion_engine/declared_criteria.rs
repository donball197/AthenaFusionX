use super::{
    extract_required_command, requires_semantic_verification, ArtifactSpec, CompletionCondition,
    SubgoalContract,
};

/// Collect every target named on a `<marker><target>` line of a mission.
///
/// Unlike `extract_named_target` (single first-match), this scans the
/// entire objective, deduplicates, and returns targets in order of
/// appearance.
fn strip_matching_enclosing_wrappers(mut s: &str) -> &str {
    loop {
        let t = s.trim();
        if let Some(inner) = t.strip_prefix('`').and_then(|r| r.strip_suffix('`')) {
            if !inner.contains('`') {
                s = inner;
                continue;
            }
        }
        if let Some(inner) = t.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
            if !inner.contains('"') {
                s = inner;
                continue;
            }
        }
        return t;
    }
}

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
                let target = strip_matching_enclosing_wrappers(&raw_line[..end]);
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

fn append_declared_io_and_patch_conditions(
    criteria_text: &str,
    read_only: bool,
    conditions: &mut Vec<CompletionCondition>,
    required_artifact_paths: &mut Vec<ArtifactSpec>,
) {
    for path in extract_all_named_targets(criteria_text, "READ_OK:") {
        conditions.push(CompletionCondition::ReadPathAcquired { path });
    }
    for path in extract_all_named_targets(criteria_text, "READ_FULL_OK:") {
        conditions.push(CompletionCondition::ReadFullPathAcquired { path });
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

    if read_only {
        return;
    }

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

fn append_declared_search_and_read_fn_conditions(
    criteria_text: &str,
    has_criteria_header: bool,
    conditions: &mut Vec<CompletionCondition>,
) {
    for target in extract_all_named_targets(criteria_text, "SEARCH_CODE_OK:") {
        // Preserve full "<path>:<term>" form so separate path searches stay distinct.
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
            let lower = path.to_ascii_lowercase();
            let is_non_code = [".toml", ".json", ".yaml", ".yml", ".md", ".txt", ".ini", ".cfg"]
                .iter()
                .any(|ext| lower.ends_with(ext));
            if is_non_code {
                conditions.push(CompletionCondition::ReadPathAcquired { path });
            } else {
                conditions
                    .push(CompletionCondition::ReadFunctionMarkerAcquired { path, function_name });
            }
        }
    }
}

fn append_declared_command_conditions(
    criteria_text: &str,
    full_text: &str,
    has_criteria_header: bool,
    conditions: &mut Vec<CompletionCondition>,
) {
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
    // Planner-authored `rustc --test` lines are not user commands: rebind from the prose.
    if let Some(i) = full_text.find(criteria_text) {
        let prose = &full_text[..i];
        if let Some(canonical) = rustc_test_command(prose) {
            for cmd in named_cmds.iter_mut() {
                if cmd.contains("rustc --test") && !prose.contains(cmd.as_str()) {
                    *cmd = canonical.clone();
                }
            }
        }
    }
    if !named_cmds.is_empty() {
        for command in named_cmds {
            conditions.push(CompletionCondition::CommandExecutionVerified { command });
        }
    } else if has_declared_bare_marker(criteria_text, "CMD_OK", has_criteria_header) {
        if let Some(command) =
            extract_required_command(full_text).or_else(|| rustc_test_command(full_text))
        {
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

    // Infer command execution requirements from explicit "run:" / "then run "
    // directives when no explicit command condition was declared.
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
        if body_lower.contains("run:") || body_lower.contains("then run ") {
            if let Some(command) =
                extract_required_command(full_text).or_else(|| rustc_test_command(full_text))
            {
                conditions.push(CompletionCondition::CommandExecutionVerified { command });
            }
        }
    }
}

#[cfg(test)]
mod quote_wrapper_tests {
    use super::extract_all_named_targets;

    #[test]
    fn preserves_command_argument_closing_quotes() {
        let criteria = "- CMD_OK:echo \"hello world\"\n- CMD_OK:`grep -rn \"foo\" crates/`\n- READ_OK:\"src/lib.rs\"\n- WRITE_OK:`src/out.rs`";
        assert_eq!(
            extract_all_named_targets(criteria, "CMD_OK:"),
            vec!["echo \"hello world\"", "grep -rn \"foo\" crates/"]
        );
        assert_eq!(extract_all_named_targets(criteria, "READ_OK:"), vec!["src/lib.rs"]);
        assert_eq!(extract_all_named_targets(criteria, "WRITE_OK:"), vec!["src/out.rs"]);
    }
}

fn append_belief_analysis_and_halt_conditions(
    criteria_text: &str,
    full_text: &str,
    has_criteria_header: bool,
    has_output: bool,
    conditions: &mut Vec<CompletionCondition>,
) {
    let only_search_markers = conditions.iter().all(|c| {
        matches!(
            c,
            CompletionCondition::SearchTermAcquired { .. }
                | CompletionCondition::SearchCheckedAcquired { .. }
                | CompletionCondition::SearchMarkerAcquired
                | CompletionCondition::SearchMemoryMarkerAcquired
        )
    });
    let has_recon = conditions.iter().any(|c| {
        matches!(
            c,
            CompletionCondition::ReadPathAcquired { .. }
                | CompletionCondition::ReadFullPathAcquired { .. }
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

    // SEARCH_CHECKED_OK accepts documented no-match, so analysis contracts must still
    // require SourceCodeEvidenceRequired when no explicit read/positive search exists.
    let has_analysis_signal =
        has_declared_bare_marker(criteria_text, "ANALYSIS_OK", has_criteria_header)
            || requires_semantic_verification(full_text);
    let has_checked_search = criteria_text.contains("SEARCH_CHECKED_OK:");
    let has_explicit_read_or_positive_search = conditions.iter().any(|c| {
        matches!(
            c,
            CompletionCondition::ReadPathAcquired { .. }
                | CompletionCondition::ReadFullPathAcquired { .. }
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

    if has_declared_bare_marker(criteria_text, "ANALYSIS_OK", has_criteria_header)
        && !conditions.iter().any(|c| matches!(c, CompletionCondition::HaltDelivered))
    {
        conditions.push(CompletionCondition::HaltDelivered);
    }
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

    append_declared_io_and_patch_conditions(
        criteria_text,
        read_only,
        &mut conditions,
        &mut required_artifact_paths,
    );
    append_declared_search_and_read_fn_conditions(
        criteria_text,
        has_criteria_header,
        &mut conditions,
    );
    append_declared_command_conditions(
        criteria_text,
        full_text,
        has_criteria_header,
        &mut conditions,
    );

    if conditions.is_empty() {
        return None;
    }

    let has_output = conditions.iter().any(|c| {
        matches!(
            c,
            CompletionCondition::WritePathAcquired { .. }
                | CompletionCondition::WriteMarkerAcquired
                | CompletionCondition::PatchMarkerAcquired
                | CompletionCondition::PatchPathAcquired { .. }
        )
    });
    append_belief_analysis_and_halt_conditions(
        criteria_text,
        full_text,
        has_criteria_header,
        has_output,
        &mut conditions,
    );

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
/// `rustc --test` objectives that name one .rs file get an exact command.
pub(crate) fn rustc_test_command(objective: &str) -> Option<String> {
    let lower = objective.to_ascii_lowercase();
    if !lower.contains("rustc --test") || !lower.contains("test binary") {
        return None;
    }
    let mut paths: Vec<&str> = objective
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || "_-./".contains(ch)))
        .map(|t| t.trim_end_matches('.'))
        .filter(|t| t.ends_with(".rs") && t.len() > 3 && !t.starts_with('-'))
        .collect();
    paths.sort_unstable();
    paths.dedup();
    let out_bin = objective
        .split(|ch: char| ch.is_whitespace() || ch == '`' || ch == '\'' || ch == '"')
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .windows(2)
        .find(|w| w[0] == "-o" && !w[1].starts_with('-'))
        .map(|w| w[1].trim_end_matches('.'));
    match paths.as_slice() {
        [p] => {
            let bin = out_bin.unwrap_or("/tmp/nexus_rtest");
            let run_bin = if bin.starts_with('/') || bin.starts_with("./") {
                bin.to_string()
            } else {
                format!("./{bin}")
            };
            Some(format!("rustc --test {p} -o {bin} && {run_bin}"))
        }
        _ => None,
    }
}

#[cfg(test)]
mod rustc_binding_tests {
    use super::rustc_test_command;

    #[test]
    fn planner_command_is_rebound_but_user_command_is_kept() {
        use super::append_declared_command_conditions as append;
        use crate::completion_engine::CompletionCondition as CC;

        let bad = "rustc --test -o a/a/libtest a/lib.rs && ./a/libtest";
        let bound = |prose: &str| {
            let criteria = format!("CMD_OK: {bad}\n");
            let full = format!("{prose}\nSUCCESS CRITERIA:\n{criteria}");
            let mut conditions = Vec::new();
            append(&criteria, &full, true, &mut conditions);
            match conditions.as_slice() {
                [CC::CommandExecutionVerified { command }] => command.clone(),
                _ => panic!("expected exactly one command condition"),
            }
        };

        assert_eq!(
            bound("Create a/lib.rs. Compile it with rustc --test and run the test binary."),
            "rustc --test a/lib.rs -o /tmp/nexus_rtest && /tmp/nexus_rtest"
        );
        let asked = format!("For a/lib.rs run `{bad}` (rustc --test), then the test binary.");
        assert_eq!(bound(&asked), bad);
    }

    #[test]
    fn binds_one_file_only() {
        let o = "Create a/lib.rs. Compile it with `rustc --test` and run the test binary.";
        assert_eq!(
            rustc_test_command(o).as_deref(),
            Some("rustc --test a/lib.rs -o /tmp/nexus_rtest && /tmp/nexus_rtest")
        );
        assert!(rustc_test_command(&format!("{o} Also b.rs")).is_none());
    }

    #[test]
    fn preserves_explicit_dash_o_binary() {
        let o = "Compile tmp/stress/a2/lib.rs standalone with `rustc --test tmp/stress/a2/lib.rs -o tmp/stress/a2/lib_test` and then run the resulting test binary `tmp/stress/a2/lib_test`.";
        assert_eq!(
            rustc_test_command(o).as_deref(),
            Some("rustc --test tmp/stress/a2/lib.rs -o tmp/stress/a2/lib_test && ./tmp/stress/a2/lib_test")
        );
    }
}
