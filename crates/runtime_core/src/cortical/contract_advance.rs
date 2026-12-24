//! Contract-advance checks extracted from cortical_loop.rs (no `self`, no state).

use crate::agent_protocol::AgentAction;
use crate::cognition::epistemic_session::EpistemicSession;

/// Returns true if executing `action` would produce evidence that
/// satisfies a currently-unmet condition in the session contract.
///
/// Multi-criteria safety net: when the planner packs several
/// criteria into one node, the cortex's single-strategy model
/// cannot satisfy them sequentially -- after the first criterion
/// is met, the active strategy never transitions to the next, so
/// every action for the remaining criteria is rejected. Accepting
/// any action that advances an unmet criterion lets the model
/// progress through the criteria in any order.
///
/// The DAG verifier independently requires each criterion's marker
/// in evidence, so this relaxation cannot authorize completion
/// without the required physical evidence.
pub(crate) fn action_advances_unmet_contract_condition(
    action: &AgentAction,
    session: &EpistemicSession,
    mission: &str,
) -> bool {
    use crate::completion_engine::CompletionCondition as CC;

    for cond in &session.contract.conditions {
        if condition_is_met(cond, &session.local_evidence) {
            continue;
        }
        let advances = match cond {
            CC::ReadMarkerAcquired => {
                match crate::cortical::util::extract_named_target(mission, "READ_OK:") {
                    Some(target) => {
                        matches!(
                            action,
                            AgentAction::ReadFile { path, .. } if path.trim() == target
                        ) || matches!(
                            action,
                            AgentAction::ReadFileChunk { path, .. } if path.trim() == target
                        )
                    }
                    None => matches!(
                        action,
                        AgentAction::ReadFile { .. } | AgentAction::ReadFileChunk { .. }
                    ),
                }
            }
            CC::ReadPathAcquired { path: target } => {
                matches!(
                    action,
                    AgentAction::ReadFile { path, .. } if same_workspace_path(path, target)
                ) || matches!(
                    action,
                    AgentAction::ReadFileChunk { path, .. } if same_workspace_path(path, target)
                )
            }
            CC::SearchMarkerAcquired => matches!(action, AgentAction::SearchCode { .. }),
            CC::SearchTermAcquired { term } => {
                let expected = term.trim();

                if expected.is_empty() {
                    false
                } else {
                    // Match the evidence verifier's path:term convention.
                    // A colon is a path separator only when its prefix
                    // actually resembles a workspace path.
                    let (expected_path, expected_term) = match expected.split_once(':') {
                        Some((candidate_path, candidate_term))
                            if crate::evidence_markers::looks_like_workspace_path(
                                candidate_path.trim(),
                            ) =>
                        {
                            (Some(candidate_path.trim()), candidate_term.trim())
                        }
                        _ => (None, expected),
                    };

                    if expected_term.is_empty() {
                        false
                    } else {
                        matches!(
                            action,
                            AgentAction::SearchCode { path, query, .. }
                                if !query.trim().is_empty()
                                    && query
                                        .trim()
                                        .to_lowercase()
                                        .contains(
                                            &expected_term.to_lowercase()
                                        )
                                    && expected_path.is_none_or(
                                        |target| {
                                            let effective_path =
                                                if path.trim().is_empty() {
                                                    "crates"
                                                } else {
                                                    path.trim()
                                                };

                                            workspace_path_covers(
                                                effective_path,
                                                target,
                                            )
                                        }
                                    )
                        )
                    }
                }
            }
            CC::SearchCheckedAcquired { target } => search_action_matches_target(action, target),
            CC::SearchMemoryMarkerAcquired => {
                matches!(action, AgentAction::SearchMemory { .. })
            }
            CC::WriteMarkerAcquired => {
                match crate::cortical::util::extract_named_target(mission, "WRITE_OK:") {
                    Some(target) => {
                        matches!(
                            action,
                            AgentAction::WriteFile { path, .. } if path.trim() == target
                        ) || matches!(
                            action,
                            AgentAction::SynthesizeReport { output_path, .. }
                                if output_path.trim() == target
                        )
                    }
                    None => matches!(
                        action,
                        AgentAction::WriteFile { .. } | AgentAction::SynthesizeReport { .. }
                    ),
                }
            }
            CC::WritePathAcquired { path: target } => {
                matches!(
                    action,
                    AgentAction::WriteFile { path, .. } if path.trim() == target
                ) || matches!(
                    action,
                    AgentAction::SynthesizeReport { output_path, .. }
                        if output_path.trim() == target
                )
            }
            CC::PatchMarkerAcquired => {
                match crate::cortical::util::extract_named_target(mission, "PATCH_FUNCTION_OK:") {
                    Some(target) => {
                        let mut parts = target.splitn(2, ':');
                        let expected_path = parts.next().unwrap_or("").trim();
                        let expected_fn = parts.next().unwrap_or("").trim();
                        if expected_path.is_empty() || expected_fn.is_empty() {
                            matches!(
                                action,
                                AgentAction::PatchFunction { .. }
                                    | AgentAction::DiffPatch { .. }
                                    | AgentAction::ReplaceLines { .. }
                            )
                        } else {
                            matches!(
                                action,
                                AgentAction::PatchFunction { path, function_name, .. }
                                    if path.trim() == expected_path
                                        && function_name.trim() == expected_fn
                            )
                        }
                    }
                    None => matches!(
                        action,
                        AgentAction::PatchFunction { .. }
                            | AgentAction::DiffPatch { .. }
                            | AgentAction::ReplaceLines { .. }
                    ),
                }
            }
            CC::PatchPathAcquired { kind, path: target_path, function_name } => {
                patch_action_matches_condition(action, kind, target_path, function_name.as_deref())
            }
            CC::CommandMarkerAcquired => {
                matches!(action, AgentAction::ExecuteCommand { .. })
            }
            CC::CommandExecutionVerified { .. } | CC::MathematicalExecutionVerified { .. } => {
                matches!(action, AgentAction::ExecuteCommand { .. })
            }
            CC::ReadFunctionMarkerAcquired { .. } => {
                match crate::cortical::util::extract_named_target(mission, "READ_FUNCTION_OK:") {
                    Some(target) => {
                        let mut parts = target.splitn(2, ':');
                        let expected_path = parts.next().unwrap_or("").trim();
                        let expected_fn = parts.next().unwrap_or("").trim();
                        if expected_path.is_empty() || expected_fn.is_empty() {
                            matches!(action, AgentAction::ReadFunction { .. })
                        } else {
                            matches!(
                                action,
                                AgentAction::ReadFunction { path, function_name, .. }
                                    if path.trim() == expected_path
                                        && function_name.trim() == expected_fn
                            )
                        }
                    }
                    None => matches!(action, AgentAction::ReadFunction { .. }),
                }
            }
            CC::SourceCodeEvidenceRequired => matches!(
                action,
                AgentAction::ReadFile { .. }
                    | AgentAction::ReadFileChunk { .. }
                    | AgentAction::SearchCode { .. }
            ),
            CC::HaltDelivered => matches!(action, AgentAction::Halt { .. }),
            CC::ExpectedFailureEvidenced => matches!(action, AgentAction::ExecuteCommand { .. }),
            CC::LineageEvidenceAcquired | CC::MinBeliefScore(_) => false,
        };
        if advances {
            return true;
        }
    }
    false
}

/// True when a SearchCode action targets the path and query declared
/// by a SearchCheckedAcquired condition.
pub(crate) fn patch_action_matches_condition(
    action: &AgentAction,
    kind: &str,
    target_path: &str,
    function_name: Option<&str>,
) -> bool {
    match kind {
        "DIFF_PATCH_OK" => matches!(
            action,
            AgentAction::DiffPatch { path, search, replace, .. }
                if same_workspace_path(path, target_path)
                    && !search.trim().is_empty()
                    && search != replace
        ),
        "REPLACE_LINES_OK" => matches!(
            action,
            AgentAction::ReplaceLines { path, .. }
                if same_workspace_path(path, target_path)
        ),
        "PATCH_FUNCTION_OK" => match function_name {
            Some(expected_fn) => matches!(
                action,
                AgentAction::PatchFunction { path, function_name, .. }
                    if same_workspace_path(path, target_path)
                        && function_name.trim() == expected_fn
            ),
            None => matches!(
                action,
                AgentAction::PatchFunction { path, .. }
                    if same_workspace_path(path, target_path)
            ),
        },
        "ANY_PATCH" => {
            patch_action_matches_condition(action, "DIFF_PATCH_OK", target_path, None)
                || patch_action_matches_condition(action, "REPLACE_LINES_OK", target_path, None)
                || patch_action_matches_condition(action, "PATCH_FUNCTION_OK", target_path, None)
        }
        _ => false,
    }
}

fn is_safe_discovery_command(command: &str) -> bool {
    let sanitized = command
        .trim()
        .replace("2>/dev/null", " ")
        .replace("2> /dev/null", " ")
        .replace("2>&1", " ");
    if sanitized.is_empty()
        || sanitized.contains('`')
        || sanitized.contains("$(")
        || sanitized.contains(';')
        || sanitized.contains('\n')
        || sanitized.contains('\r')
        || sanitized.contains("&&")
        || sanitized.contains("||")
        || sanitized.contains('>')
        || sanitized.contains('<')
        || sanitized.contains('&')
    {
        return false;
    }
    let mut segments = sanitized.split('|').map(str::trim);
    let Some(first) = segments.next() else {
        return false;
    };
    let first_lower = first.to_lowercase();
    let is_discovery_verb = first_lower.starts_with("find ")
        || first_lower.starts_with("ls ")
        || first_lower == "ls"
        || first_lower.starts_with("stat ")
        || first_lower.starts_with("test ")
        || first_lower == "rg --files"
        || first_lower.starts_with("rg --files ");
    if !is_discovery_verb {
        return false;
    }
    let has_unsafe_flag = first_lower.split_whitespace().any(|tok| {
        matches!(
            tok,
            "-delete"
                | "-exec"
                | "-execdir"
                | "-ok"
                | "-okdir"
                | "-fls"
                | "-fprint"
                | "-fprint0"
                | "-fprintf"
        )
    });
    if has_unsafe_flag {
        return false;
    }
    segments.all(|seg| {
        let Some(bin) = seg.split_whitespace().next() else {
            return false;
        };
        matches!(
            bin.to_lowercase().as_str(),
            "head" | "tail" | "sort" | "uniq" | "wc" | "grep" | "rg" | "cut" | "tr"
        )
    })
}

fn discovery_command_matches_parts(
    command: &str,
    expected_path: Option<&str>,
    expected_term: &str,
) -> bool {
    let term_lower = expected_term.trim().to_lowercase();
    let term_clean = term_lower.trim_end_matches('/');
    let looks_like_fs_probe = !term_clean.is_empty()
        && (term_lower.contains('*')
            || term_lower.contains('?')
            || term_lower.ends_with('/')
            || term_clean.contains('.')
            || term_clean.contains('_'));
    if !looks_like_fs_probe
        || !is_safe_discovery_command(command)
        || crate::evidence_markers::command_cannot_prove_absence(command)
    {
        return false;
    }
    let cmd_lower = command.trim().to_lowercase();
    let path_ok = match expected_path {
        Some(p) => {
            let p_norm = p.trim().trim_matches('/').to_lowercase();
            p_norm.is_empty() || p_norm == "." || cmd_lower.contains(&p_norm)
        }
        None => true,
    };
    let cmd_has_term = cmd_lower.contains(&term_lower) || cmd_lower.contains(term_clean);
    path_ok && cmd_has_term
}

pub(crate) fn search_action_matches_target(action: &AgentAction, target: &str) -> bool {
    let expected = target.trim();
    if expected.is_empty() {
        return false;
    }
    let (expected_path, expected_term) = match expected.split_once(':') {
        Some((candidate_path, candidate_term))
            if crate::evidence_markers::looks_like_workspace_path(candidate_path.trim()) =>
        {
            (Some(candidate_path.trim()), candidate_term.trim())
        }
        _ => (None, expected),
    };
    if expected_term.is_empty() {
        return false;
    }
    match action {
        AgentAction::SearchCode { path, query, .. } => {
            !query.trim().is_empty()
                && query.trim().to_lowercase().contains(&expected_term.to_lowercase())
                && expected_path.is_none_or(|t| {
                    let effective_path =
                        if path.trim().is_empty() { "crates" } else { path.trim() };
                    workspace_path_covers(effective_path, t)
                })
        }
        AgentAction::ExecuteCommand { command, .. } => {
            discovery_command_matches_parts(command, expected_path, expected_term)
        }
        _ => false,
    }
}

/// Probes the outcome verifier against a single condition to
/// determine whether it is already satisfied by the current
/// evidence. Belief is passed as 1.0 so a MinBeliefScore condition
/// would pass; MinBeliefScore is excluded from the match above
/// because no action advances it directly.
pub(crate) fn condition_is_met(
    cond: &crate::completion_engine::CompletionCondition,
    evidence: &str,
) -> bool {
    crate::outcome_verifier::OutcomeVerifier::mission_completion_authorized(
        evidence,
        1.0,
        std::slice::from_ref(cond),
    )
}

/// Path equality that bridges absolute and cwd-relative spellings of the same
/// workspace file (the strategist often emits `/root/.../Cargo.toml` for a
/// contract that names `Cargo.toml`; the evidence verifier already treats them
/// as the same path, so the strategy gate must too).
pub(crate) fn same_workspace_path(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    if a == b {
        return true;
    }
    let rel = |p: &str| -> String {
        std::env::current_dir()
            .ok()
            .and_then(|cwd| {
                std::path::Path::new(p)
                    .strip_prefix(&cwd)
                    .ok()
                    .map(|r| r.to_string_lossy().to_string())
            })
            .unwrap_or_else(|| p.trim_start_matches("./").to_string())
    };
    rel(a) == rel(b)
}

pub(crate) fn workspace_path_covers(searched: &str, target: &str) -> bool {
    if same_workspace_path(searched, target) {
        return true;
    }
    let norm_rel = |p: &str| -> String {
        let trimmed = p.trim();
        std::env::current_dir()
            .ok()
            .and_then(|cwd| {
                std::path::Path::new(trimmed)
                    .strip_prefix(&cwd)
                    .ok()
                    .map(|r| r.to_string_lossy().to_string())
            })
            .unwrap_or_else(|| trimmed.trim_start_matches("./").to_string())
            .trim_end_matches('/')
            .to_string()
    };
    let s = norm_rel(searched);
    let t = norm_rel(target);
    if s.is_empty() || s == "." {
        return true;
    }
    t.starts_with(&format!("{}/", s))
}

#[cfg(test)]
mod same_workspace_path_tests {
    use super::same_workspace_path;

    #[test]
    fn identical_and_dot_slash_paths_match() {
        assert!(same_workspace_path("Cargo.toml", "Cargo.toml"));
        assert!(same_workspace_path("./Cargo.toml", "Cargo.toml"));
    }

    #[test]
    fn absolute_under_cwd_matches_relative() {
        let abs = std::env::current_dir().unwrap().join("crates/runtime_core/Cargo.toml");
        assert!(same_workspace_path(&abs.to_string_lossy(), "crates/runtime_core/Cargo.toml"));
    }

    #[test]
    fn different_files_and_outside_paths_do_not_match() {
        assert!(!same_workspace_path("Cargo.toml", "crates/runtime_core/Cargo.toml"));
        assert!(!same_workspace_path("/elsewhere/Cargo.toml", "Cargo.toml"));
    }
}

#[cfg(test)]
mod search_action_matches_target_tests {
    use super::*;
    use crate::agent_protocol::AgentAction;

    fn sc(path: &str, query: &str) -> AgentAction {
        AgentAction::SearchCode {
            _thought_process: None,
            path: path.into(),
            query: query.into(),
            reasoning: String::new(),
        }
    }

    #[test]
    fn crates_target_matched_by_crates_action() {
        assert!(search_action_matches_target(&sc("crates", "todo!"), "crates:todo!"));
    }

    #[test]
    fn crates_target_rejected_by_bins_action() {
        assert!(!search_action_matches_target(&sc("bins", "todo!"), "crates:todo!"));
    }

    #[test]
    fn empty_path_defaults_to_crates() {
        assert!(search_action_matches_target(&sc("", "todo!"), "crates:todo!"));
    }

    #[test]
    fn empty_query_never_matches() {
        assert!(!search_action_matches_target(&sc("crates", ""), "crates:todo!"));
    }

    #[test]
    fn bare_target_matches_any_path() {
        assert!(search_action_matches_target(&sc("bins", "todo!"), "todo!"));
    }

    #[test]
    fn empty_target_never_matches() {
        assert!(!search_action_matches_target(&sc("crates", "todo!"), ""));
    }
}

// SURGICAL PATCH 1: expected-failure remediation bypass guard
pub(crate) fn has_expected_failure_intent(
    conditions: &[crate::completion_engine::CompletionCondition],
    objective: &str,
) -> bool {
    use crate::completion_engine::CompletionCondition as CC;
    if conditions.iter().any(|c| matches!(c, CC::ExpectedFailureEvidenced)) {
        return true;
    }
    let obj = objective.to_ascii_lowercase();
    let asks_fail = obj.contains("compile fails")
        || obj.contains("fails to compile")
        || obj.contains("fail to compile")
        || obj.contains("cmd_fail_ok")
        || obj.contains("expected compile")
        || obj.contains("intentional compile");
    asks_fail && (obj.contains("rustc") || obj.contains("compile"))
}

/// True if the objective names `file` by path or path suffix.
fn objective_names_file(objective: &str, file: &str) -> bool {
    let file = file.trim_start_matches("./");
    objective
        .split(|c: char| !(c.is_ascii_alphanumeric() || "_./-".contains(c)))
        .map(|t| t.trim_end_matches('.').trim_start_matches("./"))
        .filter(|t| t.ends_with(".rs"))
        .any(|t| t == file || file.ends_with(&format!("/{t}")) || t.ends_with(&format!("/{file}")))
}

pub(crate) fn is_expected_failure_remediation(
    conditions: &[crate::completion_engine::CompletionCondition],
    objective: &str,
    failed_targets: &[String],
) -> bool {
    use crate::completion_engine::CompletionCondition as CC;
    if !has_expected_failure_intent(conditions, objective) {
        return false;
    }
    let wp: Vec<&str> = conditions
        .iter()
        .filter_map(|c| match c {
            CC::WritePathAcquired { path } if path.trim().ends_with(".rs") => Some(path.trim()),
            _ => None,
        })
        .collect();
    if failed_targets.is_empty()
        || !failed_targets.iter().all(|ft| ft.contains('/') || ft.ends_with(".rs"))
    {
        return false;
    }
    if wp.is_empty() {
        // Expects a failure and edits no Rust: the broken file is not its to repair.
        return failed_targets.iter().all(|ft| objective_names_file(objective, ft))
            && conditions.iter().any(|c| matches!(c, CC::ExpectedFailureEvidenced))
            && !conditions.iter().any(|c| match c {
                CC::PatchMarkerAcquired => true,
                CC::PatchPathAcquired { path, .. } => path.trim().ends_with(".rs"),
                _ => false,
            });
    }
    failed_targets.iter().all(|ft| wp.iter().any(|w| same_workspace_path(ft, w)))
}

#[cfg(test)]
mod expected_failure_guard_tests {
    use super::is_expected_failure_remediation;
    use crate::completion_engine::CompletionCondition as CC;

    #[test]
    fn guard_cases() {
        let p = "crates/runtime_core/src/b.rs";
        let ef = vec![CC::WritePathAcquired { path: p.into() }, CC::ExpectedFailureEvidenced];
        assert!(is_expected_failure_remediation(&ef, "", &[p.into()]));
        let report =
            vec![CC::WritePathAcquired { path: "r.md".into() }, CC::ExpectedFailureEvidenced];
        let named = "compile b.rs, expect failure, write r.md";
        assert!(is_expected_failure_remediation(&report, named, &[p.into()]));
        let other = "crates/runtime_core/src/unrelated.rs";
        assert!(!is_expected_failure_remediation(&report, named, &[other.into()]));
        assert!(!is_expected_failure_remediation(&report, named, &[p.into(), other.into()]));
        assert!(!is_expected_failure_remediation(&ef, "", &["runtime_core".into()]));
        assert!(!is_expected_failure_remediation(&ef, "", &[]));
        assert!(!is_expected_failure_remediation(&ef[..1], "", &[p.into()]));
        let obj = "compile with rustc; succeeds only if the compile fails";
        assert!(is_expected_failure_remediation(&ef[..1], obj, &[p.into()]));
    }
}
