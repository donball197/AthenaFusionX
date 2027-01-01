use crate::orchestrator_v2::task_graph::TaskGraph;

/// A config key is not a function: rewrite `PATCH_FUNCTION_OK:<path>:<name>` to
/// `DIFF_PATCH_OK:<path>` when `<path>` is a non-code file.
pub(crate) fn normalize_patch_criterion(c: &str) -> String {
    let t = c.trim();
    if let Some(rest) = t.strip_prefix("PATCH_FUNCTION_OK:") {
        let path = rest.split(':').next().unwrap_or("").trim();
        let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        const NON_CODE: [&str; 8] = ["toml", "json", "yaml", "yml", "md", "txt", "ini", "cfg"];
        if !path.is_empty() && path.contains('.') && NON_CODE.contains(&ext.as_str()) {
            return format!("DIFF_PATCH_OK:{}", path);
        }
    }
    c.to_string()
}

pub(in crate::orchestrator_v2::planner) fn patch_criterion_target_path(c: &str) -> Option<&str> {
    let t = c.trim();
    let rest = t
        .strip_prefix("DIFF_PATCH_OK:")
        .or_else(|| t.strip_prefix("REPLACE_LINES_OK:"))
        .or_else(|| t.strip_prefix("PATCH_FUNCTION_OK:"))?;
    let path = rest.split(':').next().unwrap_or("").trim();
    (!path.is_empty()).then_some(path)
}

pub(super) fn collect_ancestor_ids(graph: &TaskGraph, node_id: &str) -> Vec<String> {
    let mut visited = std::collections::HashSet::new();
    let mut stack = graph.nodes.get(node_id).map(|n| n.deps.clone()).unwrap_or_default();
    let mut out = Vec::new();
    while let Some(dep) = stack.pop() {
        if !visited.insert(dep.clone()) {
            continue;
        }
        out.push(dep.clone());
        if let Some(dn) = graph.nodes.get(&dep) {
            stack.extend(dn.deps.iter().cloned());
        }
    }
    out
}

pub(in crate::orchestrator_v2::planner) fn apply_patch_criterion_normalization(graph: &mut TaskGraph, directive: &str) {
    let dl = directive.to_ascii_lowercase();
    let explicit_patch = dl.contains("diff_patch_ok:")
        || dl.contains("replace_lines_ok:")
        || dl.contains("patch_function_ok:");
    let created_by: std::collections::HashMap<String, Vec<String>> = graph
        .nodes
        .keys()
        .map(|id| {
            let mut paths = Vec::new();
            for anc_id in collect_ancestor_ids(graph, id) {
                if let Some(anc) = graph.nodes.get(&anc_id) {
                    for sc in &anc.success_criteria {
                        if let Some(p) = sc.trim().strip_prefix("WRITE_OK:") {
                            paths.push(p.trim().to_string());
                        }
                    }
                }
            }
            (id.clone(), paths)
        })
        .collect();
    for (id, node) in graph.nodes.iter_mut() {
        let upstream = created_by.get(id);
        let mut dedup = Vec::with_capacity(node.success_criteria.len());
        for raw in &node.success_criteria {
            let mut norm = normalize_patch_criterion(raw);
            if !explicit_patch {
                if let Some(path) = patch_criterion_target_path(&norm) {
                    let exists = std::path::Path::new(path).exists();
                    let from_dep = upstream.is_some_and(|ps| {
                        ps.iter().any(|u| crate::evidence_paths::paths_equivalent(u, path))
                    });
                    if !exists && !from_dep {
                        norm = format!("WRITE_OK:{}", path);
                    }
                }
            }
            if !dedup.iter().any(|existing: &String| existing == &norm) {
                dedup.push(norm);
            }
        }
        node.success_criteria = dedup;
    }
}
