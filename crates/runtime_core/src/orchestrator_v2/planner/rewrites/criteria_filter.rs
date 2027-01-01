use super::audit::{
    criterion_is_any_mutation, directive_has_audit_intent, directive_is_read_only,
};
use crate::orchestrator_v2::task_graph::TaskGraph;

/// True when the directive says the report is delivered in the response
/// (not written to disk).
pub(super) fn directive_delivers_report_inline(directive: &str) -> bool {
    let l = directive.to_lowercase();
    let has_report_word = l.contains("report") || l.contains("findings");
    if !has_report_word {
        return false;
    }
    // Explicit inline markers — always accept.
    if l.contains("inline")
        || l.contains("in the response")
        || l.contains("in your response")
        || l.contains("in your final response")
    {
        return true;
    }
    // Implicit: "return a/the/your ... report" — a direct verb applying to
    // the report as the deliverable. Covers "Return a structured audit
    // report containing..." which was not caught by the previous version,
    // and which caused run a4530759 to complete without any report.
    let has_return_verb = l.contains("return a")
        || l.contains("return the")
        || l.contains("return your")
        || l.contains("deliver a")
        || l.contains("deliver the")
        || l.contains("deliver your")
        || l.contains("produce a")
        || l.contains("produce the")
        || l.contains("produce your");
    if !has_return_verb {
        return false;
    }
    // File-write directives are NOT inline. If the same directive
    // specifies a destination path or "to disk" / "to a file", the write
    // is the deliverable, and the write path handles it separately.
    let writes_to_file = l.contains(".md")
        || l.contains(".txt")
        || l.contains(".json")
        || l.contains(".yaml")
        || l.contains(".yml")
        || l.contains("to disk")
        || l.contains("to a file")
        || l.contains("to the file")
        || l.contains("write a file");
    !writes_to_file
}

pub(super) fn criterion_is_inspection_only(criterion: &str) -> bool {
    let t = criterion.trim();
    t.starts_with("READ_OK:")
        || t.starts_with("READ_FULL_OK:")
        || t.starts_with("READ_FUNCTION_OK:")
        || t.starts_with("SEARCH_CODE_OK:")
        || t.starts_with("SEARCH_CHECKED_OK:")
}

/// A read-only audit that must deliver its report in the response needs a
/// deliverable criterion, otherwise the node completes on searches/reads
/// alone and the report is never required. Adds ANALYSIS_OK to the sink node
/// when (and only when) that node is pure inspection work and nothing in the
/// graph already carries ANALYSIS_OK or a mutation criterion.
/// Extract write-deliverable paths from the directive text.
///
/// Consumes a fixed verb allowlist and returns the first non-absolute
/// path token after each verb that has a reportable extension. Longest
/// verb wins ("write the result to X.md" matches before "write ").
///
/// Deliberately conservative:
///   * only `.md`, `.txt`, `.json`, `.yaml`, `.yml` extensions
///   * only relative or bare paths (rejects absolute and `..`)
///   * no wildcards, no globs, no directory names
pub(in crate::orchestrator_v2::planner) fn apply_report_deliverable_criterion(graph: &mut TaskGraph, directive: &str) {
    if !(directive_is_read_only(directive) || directive_has_audit_intent(directive)) {
        return;
    }
    if !directive_delivers_report_inline(directive) {
        return;
    }
    if graph.nodes.values().any(|n| {
        n.success_criteria.iter().any(|c| c.trim() == "ANALYSIS_OK" || criterion_is_any_mutation(c))
    }) {
        return;
    }
    let depended: std::collections::HashSet<String> =
        graph.nodes.values().flat_map(|n| n.deps.iter().cloned()).collect();
    let mut sinks: Vec<String> = graph
        .nodes
        .iter()
        .filter(|(id, n)| {
            !depended.contains(id.as_str())
                && !n.success_criteria.is_empty()
                && n.success_criteria.iter().all(|c| criterion_is_inspection_only(c))
        })
        .map(|(id, _)| id.clone())
        .collect();
    sinks.sort();
    if let Some(id) = sinks.pop() {
        if let Some(n) = graph.nodes.get_mut(&id) {
            n.success_criteria.push("ANALYSIS_OK".to_string());
        }
    }
}

pub(super) fn filter_abstract_checked(criteria: &mut Vec<String>) {
    let keep: Vec<bool> = criteria
        .iter()
        .map(|c| match c.trim().strip_prefix("SEARCH_CHECKED_OK:") {
            Some(target) => checked_term_is_concrete(target),
            None => true,
        })
        .collect();
    if !keep.iter().any(|k| *k) {
        return;
    }
    let mut i = 0;
    criteria.retain(|_| {
        let k = keep[i];
        i += 1;
        k
    });
}

pub(in crate::orchestrator_v2::planner) fn drop_abstract_checked_criteria(graph: &mut TaskGraph) {
    for node in graph.nodes.values_mut() {
        filter_abstract_checked(&mut node.success_criteria);
    }
}

pub(super) fn checked_term_is_concrete(target: &str) -> bool {
    let t = target.trim();
    if t.is_empty() {
        return false;
    }
    let term = match t.split_once(':') {
        Some((p, rest)) if crate::evidence_markers::looks_like_workspace_path(p.trim()) => {
            rest.trim()
        }
        _ => t,
    };
    if term.is_empty() || term.contains('*') || term.contains('?') || term.ends_with('/') {
        return false;
    }
    let words: Vec<&str> = term.split_whitespace().collect();
    if words.len() >= 2 {
        const CODE_KW: &[&str] = &[
            "fn",
            "pub",
            "struct",
            "enum",
            "trait",
            "impl",
            "mod",
            "async",
            "unsafe",
            "const",
            "static",
            "macro_rules",
        ];
        let has_code_syntax = words.iter().any(|w| {
            w.contains('_')
                || w.contains("::")
                || w.contains('.')
                || w.contains('!')
                || w.contains('(')
                || w.contains('[')
                || w.contains('=')
                || CODE_KW.contains(&w.to_ascii_lowercase().as_str())
                || (w.len() >= 2 && w.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()))
        });
        if !has_code_syntax {
            return false;
        }
    }
    const ABSTRACT: &[&str] = &[
        "worker",
        "reliability",
        "security",
        "performance",
        "quality",
        "error",
        "errors",
        "bug",
        "bugs",
        "issue",
        "issues",
        "risk",
        "risks",
        "behavior",
        "behaviour",
        "logic",
        "flow",
        "state",
        "verify",
        "complete",
        "check",
        "test",
        "audit",
        "review",
        "status",
        "health",
        "coverage",
        "safety",
        "robustness",
        "validation",
        "verification",
        "parsing",
        "reporting",
        "completion",
        "planner",
        "critic",
        "contract",
        "mission",
        "evidence",
        "success",
        "failure",
        "drift",
        "requirement",
        "requirements",
        "deliverable",
        "deliverables",
        "implementation",
    ];
    // Multi-word: concrete if ANY word is not abstract (and passed syntax check above).
    // Single word:  concrete if not abstract.
    !words.iter().all(|w| ABSTRACT.contains(&w.to_ascii_lowercase().as_str()))
}
