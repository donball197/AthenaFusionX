use super::rewrites::{
    directive_has_audit_intent, directive_is_read_only, patch_criterion_target_path,
};
use crate::orchestrator_v2::task_graph::TaskGraph;

fn clause_dir_prefix(clause: &str) -> Option<String> {
    let lower = clause.to_ascii_lowercase();
    let has_search_or_read = lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| matches!(w, "search" | "search_code" | "read" | "read_file" | "locate" | "grep"));
    let has_write = lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| matches!(w, "write" | "create" | "save" | "generate" | "draft" | "produce" | "put" | "store" | "output" | "synthesize"));
    if has_search_or_read && !has_write {
        return None;
    }
    let tokens: Vec<&str> = clause.split_whitespace().collect();
    for pair in tokens.windows(2) {
        let prep = pair[0].trim_matches(|c: char| !c.is_ascii_alphanumeric()).to_ascii_lowercase();
        if matches!(prep.as_str(), "in" | "under" | "inside") {
            let dir = pair[1]
                .trim_matches(|c: char| {
                    !c.is_alphanumeric() && c != '/' && c != '_' && c != '-' && c != '.'
                })
                .trim_end_matches('/');
            if !dir.is_empty() && dir.contains('/') && !dir.contains("..") {
                return Some(dir.to_string());
            }
        }
    }
    None
}

fn dir_prefix_for_bare_target(directive: &str, raw_t: &str) -> Option<String> {
    let bytes = directive.as_bytes();
    let mut start = 0usize;
    let mut clauses = Vec::new();
    for (i, &b) in bytes.iter().enumerate() {
        let is_sep = b == b'\n'
            || b == b';'
            || (b == b'.' && bytes.get(i + 1).is_none_or(|n| n.is_ascii_whitespace()));
        if is_sep {
            clauses.push(&directive[start..i]);
            start = i + 1;
        }
    }
    if start < directive.len() {
        clauses.push(&directive[start..]);
    }
    for clause in clauses {
        if clause.contains(raw_t) {
            if let Some(dir) = clause_dir_prefix(clause) {
                return Some(dir);
            }
        }
    }
    None
}

pub(crate) fn extract_write_targets_from_directive(directive: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for spec in crate::completion_engine::extract_required_artifact_paths(directive) {
        let raw_t = spec.path.trim();
        let resolved;
        let t = if !raw_t.contains('/') {
            if let Some(dir) = dir_prefix_for_bare_target(directive, raw_t) {
                resolved = format!("{dir}/{raw_t}");
                resolved.as_str()
            } else {
                raw_t
            }
        } else {
            raw_t
        };
        let lower = t.to_ascii_lowercase();
        let is_write_target = [
            ".md", ".txt", ".json", ".yaml", ".yml", ".py", ".rs", ".ts", ".tsx", ".mts", ".cts",
            ".js", ".jsx", ".mjs", ".cjs", ".toml", ".sh", ".go", ".svelte", ".vue", ".html",
            ".css", ".scss", ".sql", ".csv", ".c", ".cc", ".cpp", ".h", ".hpp", ".java", ".kt",
            ".rb", ".zig",
        ]
        .iter()
        .any(|ext| lower.ends_with(ext));
        let is_ok_path = !t.is_empty()
            && !t.contains("..")
            && (!t.starts_with('/') || crate::executor::is_authorized_external_path_str(t));
        if is_write_target && is_ok_path && !out.iter().any(|e| e == t) {
            out.push(t.to_string());
        }
    }
    out
}

/// Ensure every write deliverable named in the directive has a
/// corresponding `WRITE_OK:` criterion on some node.
///
/// If the graph already covers a target, no change. If not, the sink
/// node (nothing depends on it, most criteria) receives the criterion.
/// If there are no sinks (all nodes have dependents -- a cycle), do
/// nothing and let validation fail elsewhere.
///
/// This is the load-bearing fix for planner under-decomposition when
/// a multi-part directive combines investigation with a written
/// deliverable: the model frequently keeps the investigation and
/// silently drops the write.
pub(super) fn apply_write_deliverable_criterion(graph: &mut TaskGraph, directive: &str) {
    let mut targets = extract_write_targets_from_directive(directive);
    for spec in
        crate::completion_engine::SubgoalCompletionEngine::infer_contract("ad_hoc", directive)
            .required_artifact_paths
    {
        let t = spec.path.trim();
        if !t.is_empty()
            && !t.contains("..")
            && (!t.starts_with('/') || crate::executor::is_authorized_external_path_str(t))
            && !targets.iter().any(|e| e == t)
            && !(!t.contains('/')
                && targets.iter().any(|e| e.contains('/') && e.rsplit('/').next() == Some(t)))
        {
            targets.push(t.to_string());
        }
    }
    if targets.is_empty() {
        return;
    }
    for target in targets {
        let target = match qualify_in_dir(
            &target,
            graph.nodes.values().map(|n| n.objective.as_str()),
        ) {
            Ok(Some(qualified)) => qualified,
            Ok(None) => target,
            Err(()) => continue,
        };
        let covered = graph.nodes.values().any(|n| {
            n.success_criteria.iter().any(|c| {
                let t = c.trim();
                if let Some(p) = t.strip_prefix("WRITE_OK:") {
                    return crate::evidence_paths::paths_equivalent(p.trim(), &target);
                }
                if let Some(p) = patch_criterion_target_path(t) {
                    return crate::evidence_paths::paths_equivalent(p, &target);
                }
                false
            })
        });
        if covered {
            continue;
        }
        let file_name =
            std::path::Path::new(&target).file_name().and_then(|f| f.to_str()).unwrap_or("");
        let mut named_nodes: Vec<String> = if file_name.is_empty() {
            Vec::new()
        } else {
            graph
                .nodes
                .iter()
                .filter(|(_, n)| {
                    n.objective.contains(&target)
                        || n.success_criteria.iter().any(|c| c.contains(&target))
                        || n.objective.contains(file_name)
                        || n.success_criteria.iter().any(|c| c.contains(file_name))
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        named_nodes.sort_by_key(|id| {
            let n = &graph.nodes[id];
            let mentions_exact = n.objective.contains(&target)
                || n.success_criteria.iter().any(|c| c.contains(&target));
            let is_cmd = n.success_criteria.iter().any(|c| {
                let ct = c.trim();
                ct == "CMD_OK" || ct.starts_with("CMD_OK:") || ct.starts_with("COMMAND_OK:")
            });
            (!mentions_exact, is_cmd, std::cmp::Reverse(n.success_criteria.len()), id.clone())
        });

        let mut sinks: Vec<String> = graph
            .nodes
            .iter()
            .filter(|(id, _)| !graph.nodes.values().any(|n| n.deps.iter().any(|d| d == *id)))
            .map(|(id, _)| id.clone())
            .collect();
        sinks.sort_by_key(|id| std::cmp::Reverse(graph.nodes[id].success_criteria.len()));

        let chosen = named_nodes.first().or_else(|| sinks.first()).cloned();
        if let Some(id) = chosen {
            if let Some(n) = graph.nodes.get_mut(&id) {
                n.success_criteria.push(format!("WRITE_OK:{}", target));
                tracing::warn!(
                    "PLANNER_DELIVERABLE_ENFORCEMENT: added WRITE_OK:{} to node '{}' \
                     (directive names this deliverable but graph had no matching criterion)",
                    target,
                    id
                );
            }
        }
    }
}

/// `result.txt` becomes `dir/result.txt` only when objectives identify
/// exactly one distinct valid directory.
fn qualify_in_dir<'a>(
    file: &str,
    objectives: impl Iterator<Item = &'a str>,
) -> Result<Option<String>, ()> {
    if file.contains('/') {
        return Ok(None);
    }

    let needle = format!("{file} in ");
    let mut matched_dir: Option<String> = None;

    for objective in objectives {
        for (at, _) in objective.match_indices(&needle) {
            if objective[..at]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_whitespace() && c != '`')
            {
                continue;
            }

            let dir = objective[at + needle.len()..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_start_matches(['`', '"', '\''])
                .trim_end_matches(['`', '"', '\'', ',', ';', ':', '.', '/']);

            if !dir.contains('/') || dir.starts_with('/') || dir.contains("..") {
                continue;
            }

            match &matched_dir {
                None => matched_dir = Some(dir.to_string()),
                Some(existing) if existing == dir => {}
                Some(_) => return Err(()),
            }
        }
    }

    Ok(matched_dir.map(|dir| format!("{dir}/{file}")))
}

/// True when the directive says a command is EXPECTED to fail. Such a command
/// can never yield [CMD_OK] (exit != 0), so a CMD_OK criterion is unsatisfiable.
fn directive_expects_failure(directive: &str) -> bool {
    let l = directive.to_ascii_lowercase();
    [
        "only if the compile fails",
        "only if it fails",
        "only if the command fails",
        "must fail",
        "expected to fail",
        "must not compile",
        "should not compile",
    ]
    .iter()
    .any(|p| l.contains(p))
}

fn normalize_planner_rustc_test_criteria(graph: &mut TaskGraph, directive: &str) {
    for node in graph.nodes.values_mut() {
        let Some(canonical) = crate::completion_engine::rustc_test_command(&node.objective)
            .or_else(|| crate::completion_engine::rustc_test_command(directive))
        else {
            continue;
        };
        for criterion in &mut node.success_criteria {
            let trimmed = criterion.trim();
            let prefix = if trimmed.starts_with("CMD_OK:") {
                Some("CMD_OK:")
            } else if trimmed.starts_with("COMMAND_OK:") {
                Some("COMMAND_OK:")
            } else {
                None
            };
            if let Some(p) = prefix {
                let cmd = trimmed[p.len()..].trim();
                if cmd.contains("rustc --test")
                    && !node.objective.contains(cmd)
                    && !directive.contains(cmd)
                {
                    *criterion = format!("{p}{canonical}");
                }
            }
        }
        // The canonical command already runs the binary; a bare path can be a stale file.
        if node.success_criteria.iter().any(|c| c.trim().ends_with(&canonical)) {
            node.success_criteria.retain(|c| {
                let t = c.trim();
                let Some(cmd) = t.strip_prefix("CMD_OK:").or_else(|| t.strip_prefix("COMMAND_OK:"))
                else {
                    return true;
                };
                let cmd = cmd.trim();
                let bare_binary = cmd.contains('/') && !cmd.contains(char::is_whitespace);
                !bare_binary || node.objective.contains(cmd) || directive.contains(cmd)
            });
        }
    }
}

fn command_head_word(cmd: &str) -> &str {
    let mut s = cmd.trim();
    while let Some(rest) = s.strip_prefix("cd ") {
        let Some(idx) = rest.find("&&") else {
            break;
        };
        s = rest[idx + 2..].trim_start();
    }
    s.split_whitespace().next().unwrap_or("")
}

fn directive_mentions_command_word(directive: &str, cmd: &str) -> bool {
    let head = command_head_word(cmd);
    if head.is_empty() {
        return false;
    }
    if head == ":" {
        return directive.contains(cmd.trim());
    }
    let lower = directive.to_ascii_lowercase();
    let needle = head.to_ascii_lowercase();
    lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|w| w == needle)
}

pub(super) fn drop_planner_noop_echo_criteria(graph: &mut TaskGraph, directive: &str) {
    for node in graph.nodes.values_mut() {
        let kept: Vec<String> = node
            .success_criteria
            .iter()
            .filter(|c| {
                let t = c.trim();
                let Some(cmd) =
                    t.strip_prefix("CMD_OK:").or_else(|| t.strip_prefix("COMMAND_OK:"))
                else {
                    return true;
                };
                let cmd = cmd.trim().trim_matches('`');
                !(crate::evidence_paths::is_noop_echo_command(cmd)
                    && !directive_mentions_command_word(directive, cmd))
            })
            .cloned()
            .collect();
        if !kept.is_empty() {
            node.success_criteria = kept;
        }
    }
}

fn is_prose_pseudo_command(cmd: &str, directive: &str) -> bool {
    let t = cmd.trim().trim_matches('`');
    if t.is_empty()
        || directive.contains(t)
        || t.contains("&&")
        || t.contains("||")
        || t.contains(';')
        || t.contains('|')
        || t.contains('>')
        || t.contains('<')
    {
        return false;
    }
    let cl = format!(" {} ", t.to_ascii_lowercase());
    [
        " exists and ",
        " exits with ",
        " succeeds with ",
        " compiles cleanly",
        " compiles with ",
        " is executable",
        " is created",
        " returns exit ",
        " passes ",
    ]
    .iter()
    .any(|p| cl.contains(p))
}

pub(super) fn drop_planner_prose_cmd_criteria(graph: &mut TaskGraph, directive: &str) {
    for node in graph.nodes.values_mut() {
        let kept: Vec<String> = node
            .success_criteria
            .iter()
            .filter(|c| {
                let t = c.trim();
                let Some(cmd) =
                    t.strip_prefix("CMD_OK:").or_else(|| t.strip_prefix("COMMAND_OK:"))
                else {
                    return true;
                };
                !is_prose_pseudo_command(cmd, directive)
            })
            .cloned()
            .collect();
        if !kept.is_empty() {
            node.success_criteria = kept;
        }
    }
}

pub(super) fn apply_command_deliverable_criterion(graph: &mut TaskGraph, directive: &str) {
    if directive_expects_failure(directive) {
        for n in graph.nodes.values_mut() {
            n.success_criteria.retain(|c| {
                let t = c.trim();
                !(t == "CMD_OK" || t.starts_with("CMD_OK:") || t.starts_with("COMMAND_OK:"))
            });
            let l = n.objective.to_ascii_lowercase();
            let runs = l.contains("compile") || l.contains("run ") || l.contains("execute");
            if runs {
                for want in ["CMD_FAIL_OK", "ANALYSIS_OK"] {
                    if !n.success_criteria.iter().any(|c| c.trim() == want) {
                        n.success_criteria.push(want.to_string());
                    }
                }
            }
        }
        return;
    }
    drop_planner_noop_echo_criteria(graph, directive);
    drop_planner_prose_cmd_criteria(graph, directive);
    if directive_is_read_only(directive) && directive_has_audit_intent(directive) {
        return;
    }
    normalize_planner_rustc_test_criteria(graph, directive);
    let Some(cmd) = crate::completion_engine::extract_required_command(directive) else {
        return;
    };
    let has_cmd_criterion = graph.nodes.values().any(|n| {
        n.success_criteria.iter().any(|c| {
            let t = c.trim();
            t == "CMD_OK" || t.starts_with("CMD_OK:") || t.starts_with("COMMAND_OK:")
        })
    });
    if has_cmd_criterion {
        return;
    }
    let depended: std::collections::HashSet<String> =
        graph.nodes.values().flat_map(|n| n.deps.iter().cloned()).collect();
    let mut candidates: Vec<String> = graph.nodes.keys().cloned().collect();
    candidates.sort_by_key(|id| {
        let n = &graph.nodes[id];
        let has_mutation = n.success_criteria.iter().any(|c| {
            let t = c.trim();
            t.starts_with("WRITE_OK:")
                || t.starts_with("DIFF_PATCH_OK:")
                || t.starts_with("PATCH_FUNCTION_OK:")
                || t.starts_with("REPLACE_LINES_OK:")
        });
        let is_sink = !depended.contains(id.as_str());
        (!has_mutation, !is_sink, std::cmp::Reverse(n.success_criteria.len()), id.clone())
    });
    if let Some(id) = candidates.into_iter().next() {
        if let Some(n) = graph.nodes.get_mut(&id) {
            n.success_criteria.push("CMD_OK".to_string());
            if !n.objective.contains(&cmd) {
                n.objective.push_str(&format!(
                    "\n\nAfter completing edits, execute this verification command:\nrun: {}",
                    cmd
                ));
            }
            tracing::warn!(
                "PLANNER_COMMAND_ENFORCEMENT: added CMD_OK to node '{}' (directive specifies required command)",
                id
            );
        }
    }
}

fn writer_spec_bullets(directive: &str) -> Vec<String> {
    directive
        .lines()
        .filter_map(|raw| {
            let t = raw.trim();
            let rest = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| {
                let dot = t.find(". ")?;
                let h = &t[..dot];
                let ok = !h.is_empty() && h.len() <= 3 && h.chars().all(|c| c.is_ascii_digit());
                if ok {
                    Some(&t[dot + 2..])
                } else {
                    None
                }
            })?;
            let head = rest.split('(').next().unwrap_or(rest).trim();
            let sym = head
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches(|c: char| matches!(c, '`' | ':' | ',' | ';' | '"' | '\''));
            if sym.len() >= 3 && (rest.contains('(') || rest.contains(':')) {
                Some(sym.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn is_code_or_test_write_target(c: &str) -> bool {
    let Some(p) = c.trim().strip_prefix("WRITE_OK:") else {
        return false;
    };
    let p = p.trim();
    [".py", ".rs", ".ts", ".tsx", ".js", ".jsx"].iter().any(|ext| p.ends_with(ext))
}

pub(super) fn apply_directive_constraints_to_writers(graph: &mut TaskGraph, directive: &str) {
    let dl = directive.to_ascii_lowercase();
    let has_ref = dl.contains("independent reference")
        || dl.contains("reference implementation")
        || dl.contains("explicit loops");
    let bullets = writer_spec_bullets(directive);
    let has_behavior_list = bullets.len() >= 3
        && directive.lines().any(|l| {
            let t = l.trim();
            t.contains('(') && t.contains(',') && t.contains(')')
        });
    let has_report_spec = dl.contains("end of report")
        || dl.contains("file:line")
        || (directive.contains("1. ") && directive.contains("2. ") && directive.contains("3. "));
    let has_method_constraint =
        has_ref || dl.contains("zero unit coverage") || has_behavior_list || has_report_spec;
    if !has_method_constraint {
        return;
    }
    let spec: String = directive.trim().chars().take(6000).collect();
    for n in graph.nodes.values_mut() {
        let is_writer = n.success_criteria.iter().any(|c| c.trim().starts_with("WRITE_OK:"));
        if !is_writer {
            continue;
        }
        let is_code_writer = n.success_criteria.iter().any(|c| is_code_or_test_write_target(c));
        let nl = n.objective.to_ascii_lowercase();
        let missing_ref = has_ref
            && !(nl.contains("independent reference")
                || nl.contains("reference implementation")
                || nl.contains("explicit loops"));
        let missing_details = is_code_writer
            && has_behavior_list
            && (n.objective.len() * 2 < spec.len()
                || bullets.iter().any(|b| !n.objective.contains(b.as_str()))
                || directive.lines().any(|l| {
                    let t = l.trim();
                    t.starts_with("- ")
                        && t.contains('(')
                        && t.contains(',')
                        && !n.objective.contains(t)
                }));
        let missing_report_spec = !is_code_writer
            && has_report_spec
            && ((dl.contains("end of report") && !nl.contains("end of report"))
                || (dl.contains("file:line") && !nl.contains("file:line"))
                || (directive.contains("1. ")
                    && directive.contains("2. ")
                    && !(n.objective.contains("1. ") && n.objective.contains("2. "))));
        let marker = "DELIVERABLE SPECIFICATION FROM DIRECTIVE";
        if (missing_ref || missing_details || missing_report_spec)
            && !n.objective.contains(marker)
        {
            n.objective.push_str(&format!("\n\n{}:\n{}", marker, spec));
        }
    }
}

pub(super) fn apply_post_write_read_and_report_criterion(graph: &mut TaskGraph, directive: &str) {
    let dl = directive.to_ascii_lowercase();
    let asks_post_write_read = [
        "read both",
        "read all",
        "read them",
        "read back",
        "read each",
        "then read",
        "with read_file",
        "after writing",
        "after modification",
    ]
    .iter()
    .any(|p| dl.contains(p));
    if !asks_post_write_read {
        return;
    }

    let mut write_targets: Vec<String> = Vec::new();
    for node in graph.nodes.values() {
        for c in &node.success_criteria {
            let t = c.trim();
            let path = t
                .strip_prefix("WRITE_OK:")
                .map(str::trim)
                .or_else(|| patch_criterion_target_path(t));
            if let Some(p) = path {
                if !p.is_empty() && !write_targets.iter().any(|e| e == p) {
                    write_targets.push(p.to_string());
                }
            }
        }
    }
    if write_targets.is_empty() {
        return;
    }

    let existing_reads: Vec<String> = graph
        .nodes
        .values()
        .flat_map(|n| n.success_criteria.iter())
        .filter_map(|c| {
            let t = c.trim();
            t.strip_prefix("READ_FULL_OK:")
                .or_else(|| t.strip_prefix("READ_OK:"))
                .map(|p| p.trim().to_string())
        })
        .collect();

    let depended: std::collections::HashSet<String> =
        graph.nodes.values().flat_map(|n| n.deps.iter().cloned()).collect();
    let mut sinks: Vec<String> = graph
        .nodes
        .keys()
        .filter(|id| !depended.contains(id.as_str()))
        .cloned()
        .collect();
    sinks.sort_by_key(|id| {
        let n = &graph.nodes[id];
        let nl = n.objective.to_ascii_lowercase();
        let mentions_verify =
            nl.contains("read") || nl.contains("verify") || nl.contains("report") || nl.contains("compare");
        (!mentions_verify, std::cmp::Reverse(n.success_criteria.len()), id.clone())
    });
    let Some(chosen_id) = sinks.into_iter().next() else {
        return;
    };

    let has_report_write = write_targets
        .iter()
        .any(|p| crate::cortical::halt_claims::is_report_artifact(p));
    let has_analysis_ok = graph
        .nodes
        .values()
        .any(|n| n.success_criteria.iter().any(|c| c.trim() == "ANALYSIS_OK"));

    let Some(node) = graph.nodes.get_mut(&chosen_id) else {
        return;
    };

    for target in &write_targets {
        let already_read = existing_reads
            .iter()
            .any(|r| crate::evidence_paths::paths_equivalent(r, target));
        if !already_read {
            let crit = format!("READ_OK:{target}");
            if !node.success_criteria.contains(&crit) {
                node.success_criteria.push(crit);
            }
        }
    }

    if !has_report_write
        && !has_analysis_ok
        && crate::completion_engine::requires_semantic_verification(directive)
    {
        node.success_criteria.push("ANALYSIS_OK".to_string());
    }

    let nl = node.objective.to_ascii_lowercase();
    let missing_report_clause = (dl.contains("report") && !nl.contains("report"))
        || (dl.contains("difference") && !nl.contains("difference"))
        || (dl.contains("compare") && !nl.contains("compare"))
        || (dl.contains("read both") && !nl.contains("read both"));
    let marker = "DELIVERABLE SPECIFICATION FROM DIRECTIVE";
    if missing_report_clause && !node.objective.contains(marker) {
        let spec: String = directive.trim().chars().take(6000).collect();
        node.objective.push_str(&format!("\n\n{}:\n{}", marker, spec));
    }
}

pub(super) fn is_short_plain_directive(d: &str) -> bool {
    let t = d.trim();
    t.len() <= 400 && !t.starts_with('#') && !t.contains("\n## ") && t.lines().count() <= 6
}

#[cfg(test)]
mod writer_spec_preservation_tests {
    use super::*;

    #[test]
    fn compressed_test_writer_gets_full_behavior_checklist() {
        let json = r#"{
            "nodes": {
                "task_2": {
                    "id": "task_2",
                    "deps": [],
                    "required_agent": "CodeAnalyzer",
                    "objective": "Write tests/test_unit.py with ref math.",
                    "success_criteria": ["WRITE_OK:tests/test_unit.py"]
                }
            }
        }"#;
        let dir = concat!(
            "Write tests/test_unit.py with over 20 unit tests and ",
            "independent reference implementations:\n",
            "- AlphaCfg (defaults, custom, validate() errors)\n",
            "- BetaLayer (forward shape, weight math, dtype check)\n",
            "- GammaHead (causal mask, gradient flow, zero-len error)\n",
        );
        let mut g: TaskGraph = serde_json::from_str(json).unwrap();
        apply_directive_constraints_to_writers(&mut g, dir);
        let obj = &g.nodes["task_2"].objective;
        assert!(obj.contains("DELIVERABLE SPECIFICATION FROM DIRECTIVE"));
        assert!(obj.contains("validate() errors"));
        assert!(obj.contains("over 20 unit tests"));
    }
}

#[cfg(test)]
mod short_directive_tests {
    use super::is_short_plain_directive;

    #[test]
    fn short_requests_still_qualify() {
        assert!(is_short_plain_directive("Search memory for the last roadmap report"));
        assert!(is_short_plain_directive("Use SearchMemory to recall the openfang notes."));
    }

    #[test]
    fn long_structured_missions_do_not() {
        let mission =
            "# MISSION: X\n\n## Objective\n\nSearch the checkout. Do not use semantic memory.\n";
        assert!(!is_short_plain_directive(mission));
        assert!(!is_short_plain_directive(&"search memory ".repeat(40)));
        assert!(!is_short_plain_directive("a\nb\nc\nd\ne\nf\ng search memory"));
    }
}

#[cfg(test)]
mod write_deliverable_tests {
    use super::extract_write_targets_from_directive;

    #[test]
    fn simple_write_is_extracted() {
        assert_eq!(
            extract_write_targets_from_directive("Write mission_04_worker_recovery.md."),
            vec!["mission_04_worker_recovery.md".to_string()]
        );
    }

    #[test]
    fn write_result_to_is_extracted() {
        assert_eq!(
            extract_write_targets_from_directive(
                "Write the result to mission_01_completion_audit.md."
            ),
            vec!["mission_01_completion_audit.md".to_string()]
        );
    }

    #[test]
    fn source_extension_is_extracted_as_write_target() {
        assert_eq!(
            extract_write_targets_from_directive(
                "Write the implementation to crates/foo/src/lib.rs"
            ),
            vec!["crates/foo/src/lib.rs".to_string()]
        );
    }

    #[test]
    fn python_test_file_is_extracted() {
        assert_eq!(
            extract_write_targets_from_directive(
                "Create glm-5.3-flash-from-scratch/tests/test_vision_unit.py"
            ),
            vec!["glm-5.3-flash-from-scratch/tests/test_vision_unit.py".to_string()]
        );
    }

    #[test]
    fn absolute_path_is_rejected() {
        assert!(
            extract_write_targets_from_directive("Write the report to /etc/passwd.md").is_empty()
        );
        assert!(extract_write_targets_from_directive(
            "Write the report to /root/athena-research/../etc/passwd.md"
        )
        .is_empty());
        assert_eq!(
            extract_write_targets_from_directive(
                "Write the report to /root/athena-research/audit_report.md"
            ),
            vec!["/root/athena-research/audit_report.md".to_string()]
        );
    }

    #[test]
    fn traversal_is_rejected() {
        assert!(
            extract_write_targets_from_directive("Write the report to ../etc/report.md").is_empty()
        );
    }

    #[test]
    fn multiple_deliverables_are_extracted() {
        let out = extract_write_targets_from_directive(
            "Write findings to a.md. Then save the result to b.json.",
        );
        assert!(out.contains(&"a.md".to_string()));
        assert!(out.contains(&"b.json".to_string()));
    }

    #[test]
    fn only_file_you_may_write_clause_is_extracted_and_negation_ignored() {
        let out = extract_write_targets_from_directive(
            "Do not write `ignored.md`. The only file you may write is `report.md`.",
        );
        assert_eq!(out, vec!["report.md".to_string()]);
    }

    #[test]
    fn search_inside_dir_does_not_prefix_bare_report_deliverable() {
        let out = extract_write_targets_from_directive(
            "Also use search_code inside crates/runtime_core/src to locate foo.
Write mission_02b_success_vs_completion.md.",
        );
        assert_eq!(out, vec!["mission_02b_success_vs_completion.md".to_string()]);

        let scoped = extract_write_targets_from_directive(
            "Create add.rs and add.py inside tmp/stress/a1/.",
        );
        assert_eq!(scoped, vec!["tmp/stress/a1/add.rs".to_string(), "tmp/stress/a1/add.py".to_string()]);
    }
}

#[cfg(test)]
mod directive_deliverable_presence_tests {
    use super::extract_write_targets_from_directive;

    fn missing(directive: &str) -> Vec<String> {
        extract_write_targets_from_directive(directive)
            .into_iter()
            .filter(|p| !std::path::Path::new(p).exists())
            .collect()
    }

    #[test]
    fn missing_deliverable_is_detected() {
        // A path with an unlikely extension, definitely not on disk.
        let missing = missing("Write to __impossible_deliverable_xyzzy.md");
        assert_eq!(missing, vec!["__impossible_deliverable_xyzzy.md".to_string()]);
    }

    #[test]
    fn multiple_missing_are_all_reported() {
        let m = missing("Write to __absent_a.md. Save the result to __absent_b.json.");
        assert!(m.contains(&"__absent_a.md".to_string()));
        assert!(m.contains(&"__absent_b.json".to_string()));
    }
}

/// True when a SEARCH_CHECKED_OK target's term is a concrete code
/// identifier, macro, filename, or explicit path -- not an abstract
/// prompt noun.  Enforces CRITICAL RULE [AUDIT SEARCH USES CHECKED FORM]
/// at minting time.  Parsing mirrors search_checked_satisfied
/// (evidence_markers.rs) so the two agree on what the "term" is.
/// Enforce the planner-prompt rule "do not turn abstract nouns into mandatory
/// SEARCH_CHECKED_OK criteria" in code. Drops non-concrete SEARCH_CHECKED_OK
/// criteria, but never empties a node: if every criterion would be dropped,
/// the node is left untouched (an empty contract fails closed).
#[cfg(test)]
mod write_deliverable_enforcement_tests {
    use super::apply_write_deliverable_criterion;
    use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskGraph, TaskNode, TaskStatus};
    use std::collections::HashMap;

    fn mk_node(id: &str, objective: &str, criteria: Vec<&str>) -> TaskNode {
        TaskNode {
            id: id.to_string(),
            deps: vec![],
            required_agent: "CodeAnalyzer".to_string(),
            status: TaskStatus::Pending,
            objective: objective.to_string(),
            success_criteria: criteria.into_iter().map(str::to_string).collect(),
            execution_state: TaskExecutionState::default(),
            output_evidence: None,
            priority: 1,
        }
    }

    #[test]
    fn injects_write_ok_even_when_objective_mentions_path_with_only_read_ok() {
        let mut nodes = HashMap::new();
        nodes.insert(
            "t1".to_string(),
            mk_node(
                "t1",
                "Create tmp/stress/a1/add.ts with export function add",
                vec!["READ_OK:tmp/stress/a1/add.ts"],
            ),
        );
        let mut graph = TaskGraph { nodes };
        apply_write_deliverable_criterion(
            &mut graph,
            "Create tmp/stress/a1/add.ts exporting add(a, b)",
        );
        assert!(
            graph.nodes["t1"].success_criteria.iter().any(|c| c == "WRITE_OK:tmp/stress/a1/add.ts"),
            "expected WRITE_OK injection, got: {:?}",
            graph.nodes["t1"].success_criteria
        );
    }

    #[test]
    fn does_not_duplicate_existing_write_or_patch_criterion() {
        let mut nodes = HashMap::new();
        nodes.insert(
            "t1".to_string(),
            mk_node("t1", "Create tmp/stress/a1/add.rs", vec!["WRITE_OK:tmp/stress/a1/add.rs"]),
        );
        let mut graph = TaskGraph { nodes };
        apply_write_deliverable_criterion(&mut graph, "Create tmp/stress/a1/add.rs");
        assert_eq!(graph.nodes["t1"].success_criteria.len(), 1);
    }

    #[test]
    fn ambiguous_bare_deliverable_is_not_assigned_by_basename() {
        let mut nodes = HashMap::new();
        nodes.insert(
            "a8".to_string(),
            mk_node(
                "a8",
                "Write result.txt in tmp/stress/a8",
                vec!["READ_OK:tmp/stress/a8/result.txt"],
            ),
        );
        nodes.insert(
            "a9".to_string(),
            mk_node(
                "a9",
                "Write result.txt in tmp/stress/a9",
                vec!["READ_OK:tmp/stress/a9/result.txt"],
            ),
        );

        let mut graph = TaskGraph { nodes };
        let before_a8 = graph.nodes["a8"].success_criteria.clone();
        let before_a9 = graph.nodes["a9"].success_criteria.clone();

        apply_write_deliverable_criterion(&mut graph, "Write result.txt");

        assert_eq!(graph.nodes["a8"].success_criteria, before_a8);
        assert_eq!(graph.nodes["a9"].success_criteria, before_a9);
    }
}

#[cfg(test)]
mod expected_failure_tests {
    use super::directive_expects_failure as f;
    #[test]
    fn detects_expected_failure() {
        assert!(f("compile it with rustc. The task succeeds only if the compile fails and the error is quoted."));
        assert!(!f("run the tests and fix any failures"));
        assert!(!f("compile it and report the pass count"));
    }
}

#[cfg(test)]
mod planner_rustc_binding_tests {
    use super::apply_command_deliverable_criterion;
    use crate::completion_engine::{CompletionCondition, SubgoalCompletionEngine};
    use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskGraph, TaskNode, TaskStatus};
    use std::collections::HashMap;

    fn mk_node(objective: &str, criteria: Vec<&str>) -> TaskGraph {
        let mut nodes = HashMap::new();
        nodes.insert(
            "task_1".to_string(),
            TaskNode {
                id: "task_1".to_string(),
                deps: vec![],
                required_agent: "CodeAnalyzer".to_string(),
                status: TaskStatus::Pending,
                objective: objective.to_string(),
                success_criteria: criteria.into_iter().map(str::to_string).collect(),
                execution_state: TaskExecutionState::default(),
                output_evidence: None,
                priority: 1,
            },
        );
        TaskGraph { nodes }
    }

    #[test]
    fn normalizes_planner_hallucinated_rustc_test_criterion_and_matches_completion_engine() {
        let directive = "Create tmp/stress/a2/lib.rs with fib. Compile it standalone with `rustc --test` and run the test binary.";
        let bad = "CMD_OK: rustc --test -o tmp/stress/a2/tmp/stress/a2/libtest tmp/stress/a2/lib.rs && ./tmp/stress/a2/libtest";
        let mut graph = mk_node(directive, vec!["WRITE_OK:tmp/stress/a2/lib.rs", bad]);
        apply_command_deliverable_criterion(&mut graph, directive);

        let expected_cmd = "rustc --test tmp/stress/a2/lib.rs -o /tmp/nexus_rtest && /tmp/nexus_rtest";
        assert_eq!(
            graph.nodes["task_1"].success_criteria,
            vec![
                "WRITE_OK:tmp/stress/a2/lib.rs".to_string(),
                format!("CMD_OK:{expected_cmd}"),
            ]
        );

        let mission = format!(
            "OBJECTIVE: {directive}\n\nMANDATORY NODE SUCCESS CRITERIA:\n- {}\n- {}",
            graph.nodes["task_1"].success_criteria[0], graph.nodes["task_1"].success_criteria[1]
        );
        let contract = SubgoalCompletionEngine::infer_contract("task_1", &mission);
        assert!(contract.conditions.iter().any(|c| matches!(
            c,
            CompletionCondition::CommandExecutionVerified { command } if command == expected_cmd
        )));
    }

    #[test]
    fn drops_planner_invented_bare_binary_beside_rustc_test() {
        let directive = "Create a/lib.rs. Compile it with `rustc --test` and run the test binary.";
        let mut graph = mk_node(
            directive,
            vec!["CMD_OK: rustc --test a/lib.rs -o a/t && ./a/t", "CMD_OK: /tmp/a/fib_test"],
        );
        apply_command_deliverable_criterion(&mut graph, directive);
        assert_eq!(
            graph.nodes["task_1"].success_criteria,
            vec!["CMD_OK:rustc --test a/lib.rs -o /tmp/nexus_rtest && /tmp/nexus_rtest".to_string()]
        );
    }

    #[test]
    fn preserves_explicit_user_rustc_test_command() {
        let explicit = "rustc --test -o a/custom a/lib.rs && ./a/custom";
        let directive = format!("Compile a/lib.rs with `{explicit}` (rustc --test) and run the test binary.");
        let crit = format!("CMD_OK:{explicit}");
        let mut graph = mk_node(&directive, vec![&crit]);
        apply_command_deliverable_criterion(&mut graph, &directive);
        assert_eq!(graph.nodes["task_1"].success_criteria, vec![crit]);
    }
}

#[cfg(test)]
mod qualify_in_dir_tests {
    use super::qualify_in_dir;

    #[test]
    fn qualifies_only_an_explicit_in_dir_phrase() {
        let q = |f, o: &'static str| qualify_in_dir(f, std::iter::once(o));
        let o = "write the output to result.txt in tmp/stress/a8";
        assert_eq!(q("result.txt", o), Ok(Some("tmp/stress/a8/result.txt".to_string())));
        assert_eq!(q("sult.txt", o), Ok(None));
        assert_eq!(q("notes.md", "Write notes.md in full"), Ok(None));
        assert_eq!(q("dir/result.txt", o), Ok(None));
    }

    #[test]
    fn repeated_reference_to_same_directory_is_unambiguous() {
        let objectives = [
            "write result.txt in tmp/stress/a8",
            "verify result.txt in tmp/stress/a8",
        ];
        assert_eq!(
            qualify_in_dir("result.txt", objectives.iter().copied()),
            Ok(Some("tmp/stress/a8/result.txt".to_string()))
        );
    }

    #[test]
    fn conflicting_directories_are_rejected() {
        let objectives = [
            "write result.txt in tmp/stress/a8",
            "write result.txt in tmp/stress/a9",
        ];
        assert_eq!(qualify_in_dir("result.txt", objectives.iter().copied()), Err(()));
    }

    #[test]
    fn conflicting_directories_are_rejected_in_either_order() {
        let objectives = [
            "write result.txt in tmp/stress/a9",
            "write result.txt in tmp/stress/a8",
        ];
        assert_eq!(qualify_in_dir("result.txt", objectives.iter().copied()), Err(()));
    }
}

#[cfg(test)]
mod post_write_read_report_tests {
    use super::apply_post_write_read_and_report_criterion;
    use crate::completion_engine::{CompletionCondition, SubgoalCompletionEngine};
    use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskGraph, TaskNode, TaskStatus};
    use std::collections::HashMap;

    fn mk_node(objective: &str, criteria: Vec<&str>) -> TaskGraph {
        let mut nodes = HashMap::new();
        nodes.insert(
            "task_1".to_string(),
            TaskNode {
                id: "task_1".to_string(),
                deps: vec![],
                required_agent: "CodeAnalyzer".to_string(),
                status: TaskStatus::Pending,
                objective: objective.to_string(),
                success_criteria: criteria.into_iter().map(str::to_string).collect(),
                execution_state: TaskExecutionState::default(),
                output_evidence: None,
                priority: 1,
            },
        );
        TaskGraph { nodes }
    }

    #[test]
    fn enforces_read_back_and_analysis_ok_when_planner_drops_compare_clause() {
        let directive = concat!(
            "Create tmp/stress/a5/greet.py and tmp/stress/a5/greet.ts. ",
            "Both must define `greet(name)` returning exactly \"Hello, <name>!\". ",
            "Then read both and report any difference in output for the name \"Ada\". ",
            "Do not modify files after the check."
        );
        let mut graph = mk_node(
            "Create tmp/stress/a5/greet.py and tmp/stress/a5/greet.ts. Both must define greet(name) returning exactly \"Hello, <name>!\".",
            vec![
                "WRITE_OK:tmp/stress/a5/greet.py",
                "WRITE_OK:tmp/stress/a5/greet.ts",
            ],
        );

        apply_post_write_read_and_report_criterion(&mut graph, directive);

        let n = &graph.nodes["task_1"];
        assert!(n.success_criteria.contains(&"READ_OK:tmp/stress/a5/greet.py".to_string()));
        assert!(n.success_criteria.contains(&"READ_OK:tmp/stress/a5/greet.ts".to_string()));
        assert!(n.success_criteria.contains(&"ANALYSIS_OK".to_string()));
        assert!(n.objective.contains("report any difference in output for the name \"Ada\""));

        let mission = format!(
            "OBJECTIVE: {}\n\nMANDATORY NODE SUCCESS CRITERIA:\n{}",
            n.objective,
            n.success_criteria
                .iter()
                .map(|c| format!("- {c}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let contract = SubgoalCompletionEngine::infer_contract("task_1", &mission);
        assert!(contract.conditions.iter().any(|c| matches!(
            c, CompletionCondition::ReadPathAcquired { path } if path == "tmp/stress/a5/greet.py"
        )));
        assert!(contract.conditions.iter().any(|c| matches!(
            c, CompletionCondition::ReadPathAcquired { path } if path == "tmp/stress/a5/greet.ts"
        )));
        assert!(contract
            .conditions
            .iter()
            .any(|c| matches!(c, CompletionCondition::HaltDelivered)));
    }

    #[test]
    fn plain_write_directive_is_untouched() {
        let mut graph = mk_node("Create tmp/stress/a1/add.rs", vec!["WRITE_OK:tmp/stress/a1/add.rs"]);
        apply_post_write_read_and_report_criterion(&mut graph, "Create tmp/stress/a1/add.rs");
        assert_eq!(
            graph.nodes["task_1"].success_criteria,
            vec!["WRITE_OK:tmp/stress/a1/add.rs"]
        );
    }

    #[test]
    fn drops_planner_prose_cmd_criteria_while_keeping_real_command() {
        let mut graph = mk_node(
            "Compile tmp/stress/a6/broken.rs",
            vec![
                "CMD_OK:rustc tmp/stress/a6/broken.rs -o /tmp/a6_fixed",
                "CMD_OK:/tmp/a6_fixed exists and exits with status 0",
            ],
        );
        super::drop_planner_prose_cmd_criteria(
            &mut graph,
            "Compile tmp/stress/a6/broken.rs with `rustc tmp/stress/a6/broken.rs -o /tmp/a6_fixed` until exit status 0.",
        );
        assert_eq!(
            graph.nodes["task_1"].success_criteria,
            vec!["CMD_OK:rustc tmp/stress/a6/broken.rs -o /tmp/a6_fixed"]
        );
    }
}
