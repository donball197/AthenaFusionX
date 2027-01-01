use super::audit::{
    criterion_is_source_mutation, directive_has_audit_intent, directive_requires_positive_match,
};
use crate::orchestrator_v2::task_graph::TaskGraph;

pub(super) fn is_safe_workspace_source_rel(t: &str) -> bool {
    !(t.is_empty()
        || !t.contains('.')
        || t.starts_with('/')
        || t.contains("..")
        || t.ends_with(".md")
        || t.ends_with(".log")
        || t.ends_with(".lock")
        || t.starts_with(".venv/")
        || t.contains("/.venv/")
        || t.starts_with("venv/")
        || t.contains("/venv/")
        || t.starts_with(".git/")
        || t.contains("/.git/")
        || t.starts_with("node_modules/")
        || t.contains("/node_modules/")
        || t.starts_with("target/")
        || t.contains("/target/")
        || t.contains("/__pycache__/")
        || t.starts_with("__pycache__/")
        || t.ends_with("/bin/activate")
        || t == "bin/activate")
}

/// Expand `<stem>/` to safe `.rs` files in that module directory (`mod.rs`
/// first, then sorted), capped at 12 files.
pub(super) fn expand_module_dir_rs_files(stem: &str) -> Vec<String> {
    if !is_safe_workspace_source_rel(&format!("{stem}.rs")) {
        return Vec::new();
    }
    let mod_path = format!("{stem}/mod.rs");
    if !std::fs::metadata(&mod_path).map(|m| m.is_file()).unwrap_or(false) {
        return Vec::new();
    }
    let mut stack = vec![std::path::PathBuf::from(stem)];
    let mut found: Vec<String> = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let raw_s = path.to_string_lossy();
            let s = raw_s.trim_start_matches("./").to_string();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                if is_safe_workspace_source_rel(&format!("{s}/.probe")) {
                    stack.push(path);
                }
            } else if ft.is_file()
                && s.ends_with(".rs")
                && is_safe_workspace_source_rel(&s)
                && entry.metadata().map(|m| m.len() <= 524_288).unwrap_or(false)
            {
                found.push(s);
            }
        }
    }
    found.sort();
    if let Some(pos) = found.iter().position(|x| x == &mod_path) {
        let m = found.remove(pos);
        found.insert(0, m);
    }
    found.truncate(12);
    found
}

/// Files the directive names that exist in the workspace and are small enough to
/// read whole. Relative paths only; reports, logs and lockfiles are skipped.
pub(super) fn named_workspace_files(directive: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in directive.split_whitespace() {
        let t = raw.trim_matches(|c: char| {
            !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
        });
        if !is_safe_workspace_source_rel(t) {
            continue;
        }
        let path = std::path::Path::new(t);
        let resolved: Vec<String> = if std::fs::metadata(path)
            .map(|m| m.is_file() && m.len() <= 524_288)
            .unwrap_or(false)
        {
            vec![t.to_string()]
        } else if let Some(stem) = t.strip_suffix(".rs") {
            expand_module_dir_rs_files(stem)
        } else {
            Vec::new()
        };
        for item in resolved {
            if !out.iter().any(|e| e == &item) {
                out.push(item);
            }
            if out.len() >= 12 {
                return out;
            }
        }
    }
    out
}

pub(in crate::orchestrator_v2::planner) fn normalize_module_dir_read_criteria(graph: &mut TaskGraph) {
    normalize_module_dir_read_criteria_with(
        graph,
        |p| std::path::Path::new(p).is_file(),
        expand_module_dir_rs_files,
    );
}

pub(super) fn normalize_module_dir_read_criteria_with(
    graph: &mut TaskGraph,
    is_file: impl Fn(&str) -> bool,
    list_module_files: impl Fn(&str) -> Vec<String>,
) {
    for node in graph.nodes.values_mut() {
        let mut updated = Vec::with_capacity(node.success_criteria.len());
        for c in &node.success_criteria {
            let trimmed = c.trim();
            let parsed = trimmed
                .strip_prefix("READ_FULL_OK:")
                .map(|p| ("READ_FULL_OK:", p))
                .or_else(|| trimmed.strip_prefix("READ_OK:").map(|p| ("READ_OK:", p)));
            if let Some((prefix, raw_path)) = parsed {
                let path_s = raw_path.trim();
                if let Some(stem) = path_s.strip_suffix(".rs") {
                    let mod_path = format!("{stem}/mod.rs");
                    if !is_file(path_s) && is_file(&mod_path) {
                        let expanded = list_module_files(stem);
                        let files = if expanded.is_empty() { vec![mod_path] } else { expanded };
                        for f in files.into_iter().take(12) {
                            let next = format!("{prefix}{f}");
                            if !updated.contains(&next) {
                                updated.push(next);
                            }
                        }
                        continue;
                    }
                }
            }
            if !updated.contains(c) {
                updated.push(c.clone());
            }
        }
        node.success_criteria = updated;
    }
}

pub(super) fn is_placeholder_or_unrunnable_search(criterion: &str, directive: &str, is_audit: bool) -> bool {
    let t = criterion.trim();
    let Some(target) =
        t.strip_prefix("SEARCH_CODE_OK:").or_else(|| t.strip_prefix("SEARCH_CHECKED_OK:"))
    else {
        return false;
    };
    let target = target.trim();
    let prefix = target.split_once(':').map(|(p, _)| p.trim()).unwrap_or("");
    let synthetic = [
        "/abs/path",
        "abs/path",
        "/apps/external_repo",
        "apps/external_repo",
        "<target-path>",
        "<external-dir>",
    ];
    if !prefix.is_empty()
        && synthetic.iter().any(|s| prefix == *s || prefix.starts_with(&format!("{s}/")))
        && !directive.contains(prefix)
    {
        return true;
    }
    if is_audit && !directive_requires_positive_match(directive) {
        let term = target.split_once(':').map(|(_, r)| r.trim()).unwrap_or(target);
        if term.contains('*') || term.contains('?') || term.ends_with('/') {
            return true;
        }
    }
    false
}

/// Drop planner-hallucinated placeholder search paths (e.g. `/abs/path:...`
/// copied from prompt examples) and unrunnable glob/dir audit search terms
/// whenever the node still retains at least one remaining criterion.
pub(in crate::orchestrator_v2::planner) fn drop_placeholder_search_criteria(graph: &mut TaskGraph, directive: &str) {
    let is_audit = directive_has_audit_intent(directive);
    for node in graph.nodes.values_mut() {
        let is_mut = node.success_criteria.iter().any(|c| criterion_is_source_mutation(c));
        if is_mut {
            continue;
        }
        let kept: Vec<String> = node
            .success_criteria
            .iter()
            .filter(|c| !is_placeholder_or_unrunnable_search(c, directive, is_audit))
            .cloned()
            .collect();
        if !kept.is_empty() {
            node.success_criteria = kept;
        }
    }
}
