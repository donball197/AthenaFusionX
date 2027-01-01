use super::criteria_filter::checked_term_is_concrete;
use super::workspace_paths::named_workspace_files;
use crate::orchestrator_v2::task_graph::TaskGraph;

pub(in crate::orchestrator_v2::planner) fn directive_is_read_only(directive: &str) -> bool {
    let lower = directive.to_lowercase();
    lower.contains("read-only")
        || lower.contains("read only")
        || lower.contains("readonly")
        || lower.contains("audit only")
        || lower.contains("inspection only")
        || crate::cortical::read_only_gate::has_unscoped_negated_phrase(&lower, "do not modify")
        || crate::cortical::read_only_gate::has_unscoped_negated_phrase(&lower, "don't modify")
}

/// For READ-ONLY missions, rewrite a node's SEARCH_CODE_OK: criteria to
/// SEARCH_CHECKED_OK: when the node carries no mutation criterion. A
/// node that also patches/writes is left strict: its search feeds the
/// mutation, and a no-match really does block the mission.
/// True when a criterion represents a mutation of ANY kind, including
/// a report/artifact write. Used by the READ-ONLY rewrite, where the
/// contract explicitly forbids `WRITE_OK:`-family criteria entirely and
/// delivers the report in the response rather than to disk. For the
/// audit rewrite, use `criterion_is_source_mutation` instead: audit
/// missions intentionally allow report writes while still gating on
/// source changes.
pub(super) fn criterion_is_any_mutation(criterion: &str) -> bool {
    let t = criterion.trim();
    t.starts_with("WRITE_OK:")
        || t.starts_with("PATCH_FUNCTION_OK:")
        || t.starts_with("DIFF_PATCH_OK:")
        || t.starts_with("REPLACE_LINES_OK:")
}

pub(in crate::orchestrator_v2::planner) fn apply_read_only_search_rewrite(graph: &mut TaskGraph, directive: &str) {
    if !directive_is_read_only(directive) {
        return;
    }
    // Positive-match guard: a read-only directive that says "find all",
    // "locate every", "must find", etc. must not be weakened to
    // checked-search. The criterion is a mission obligation, not an
    // audit nicety.
    if directive_requires_positive_match(directive) {
        return;
    }
    // Graph-wide ANY-mutation guard: READ-ONLY missions forbid every
    // `WRITE_OK:`-family criterion -- report artifacts included. If the
    // graph carries any such criterion, the graph already violates the
    // READ-ONLY contract; refusing to rewrite is the safe response
    // rather than layering a second policy change on a malformed graph.
    //
    // This uses `criterion_is_any_mutation`, NOT
    // `criterion_is_source_mutation`: READ-ONLY rejects a
    // `WRITE_OK:report.md` even though that write does not touch
    // source, and the audit rewrite's source-only classification would
    // silently weaken that contract. The two policies are intentionally
    // distinct.
    let graph_has_any_mutation = graph
        .nodes
        .values()
        .any(|n| n.success_criteria.iter().any(|c| criterion_is_any_mutation(c)));
    if graph_has_any_mutation {
        return;
    }
    for node in graph.nodes.values_mut() {
        for criterion in node.success_criteria.iter_mut() {
            if criterion.starts_with("SEARCH_CODE_OK:") {
                if let Some(target) = criterion.strip_prefix("SEARCH_CODE_OK:") {
                    if !checked_term_is_concrete(target) {
                        continue;
                    }
                }
                *criterion = criterion.replacen("SEARCH_CODE_OK:", "SEARCH_CHECKED_OK:", 1);
            }
        }
    }
}

/// True when the directive reads as an audit / survey / inventory
/// objective: "look and report", not "find and change". Deliberately
/// narrow -- `report` and `analysis` alone are NOT audit signals because
/// "write a report from this data" and "analyze this function" do not
/// imply that a search result is expected to be empty.
pub(in crate::orchestrator_v2::planner) fn directive_has_audit_intent(directive: &str) -> bool {
    let lower = directive.to_lowercase();
    lower.contains("audit")
        || lower.contains("survey")
        || lower.contains("inventory")
        || crate::completion_engine::any_word_unnegated(
            &lower,
            &["verify", "verification", "investigate"],
        )
}

/// True when the directive contains an explicit "must find" phrase that
/// would make a no-match search a mission failure, not a valid finding.
/// These phrases override the audit rewrite even when the audit intent is
/// otherwise present, so "Audit the code to locate every deprecated_fn"
/// keeps strict search semantics.
pub(super) fn directive_requires_positive_match(directive: &str) -> bool {
    let lower = directive.to_lowercase();
    [
        "must find",
        "must locate",
        "must be found",
        "locate every",
        "locate all",
        "find every",
        "find all",
        "find where",
        "all occurrences",
        "all usages of",
        "every occurrence",
        "every usage of",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// True when a single criterion represents a source-code mutation (as
/// opposed to writing a new report/artifact). `WRITE_OK:` gates the
/// audit rewrite only when the target path is a `.rs` source file, so
/// `WRITE_OK:full_system_audit.md` (a report) does NOT gate while
/// `WRITE_OK:crates/foo/src/new.rs` (a source addition/modification) does.
pub(super) fn criterion_is_source_mutation(criterion: &str) -> bool {
    let t = criterion.trim();
    if t.starts_with("PATCH_FUNCTION_OK:")
        || t.starts_with("DIFF_PATCH_OK:")
        || t.starts_with("REPLACE_LINES_OK:")
    {
        return true;
    }
    if let Some(path) = t.strip_prefix("WRITE_OK:") {
        return path.trim().ends_with(".rs");
    }
    false
}

/// Rewrite every `SEARCH_CODE_OK:` criterion in an audit-class graph to
/// `SEARCH_CHECKED_OK:`, so that a documented no-match counts as a valid
/// audit finding rather than a failure.
///
/// Policy (deliberately conservative, documented here on purpose):
/// * Fires only when the directive reads as an audit ("audit", "survey",
///   "inventory") AND contains no explicit "must find" phrase.
/// * If ANY node in the graph carries a source-mutation criterion, the
///   WHOLE graph keeps strict search semantics. A graph-wide gate is
///   simpler and safer than per-node: two search nodes that would
///   otherwise be audit-checked could each be consumed by a downstream
///   source-mutation node whose dependency the criteria cannot express,
///   so per-node gating would weaken the search in a way the verifier
///   could not detect.
/// * Report/artifact writes (`WRITE_OK:<non-.rs-path>`) do NOT gate the
///   rewrite: writing a new `.md`/`.txt`/`.json`/`.html` audit report
///   does not require any search to have found anything.
/// * The evidence verifier is NOT relaxed: `SEARCH_CODE_OK:` still
///   requires a positive match, and `SEARCH_CHECKED_OK:` is the only
///   criterion that accepts a documented no-match.
pub(in crate::orchestrator_v2::planner) fn apply_audit_search_rewrite(graph: &mut TaskGraph, directive: &str) {
    if !directive_has_audit_intent(directive) {
        return;
    }
    if directive_requires_positive_match(directive) {
        return;
    }
    let graph_has_source_mutation = graph
        .nodes
        .values()
        .any(|n| n.success_criteria.iter().any(|c| criterion_is_source_mutation(c)));
    if graph_has_source_mutation {
        return;
    }
    for node in graph.nodes.values_mut() {
        for criterion in node.success_criteria.iter_mut() {
            if criterion.starts_with("SEARCH_CODE_OK:") {
                if let Some(target) = criterion.strip_prefix("SEARCH_CODE_OK:") {
                    if !checked_term_is_concrete(target) {
                        continue;
                    }
                }
                *criterion = criterion.replacen("SEARCH_CODE_OK:", "SEARCH_CHECKED_OK:", 1);
            }
        }
    }
}

/// Audit missions that write a report file must carry an inspection criterion.
/// The decomposer LLM is nondeterministic: the same prompt once produced
/// per-directory search criteria and once produced none, which let a template
/// report be written before any evidence existed. Floor: read the files the
/// directive names (see `named_workspace_files`) before the report is written.
pub(super) fn directive_requests_full_reads(directive: &str) -> bool {
    directive.to_lowercase().split([';', '\n']).any(|clause| {
        (clause.contains("read") || clause.contains("inspect"))
            && (clause.contains("in full")
                || clause.contains("completely")
                || clause.contains("entire file")
                || clause.contains("whole file")
                || clause.contains("full content"))
    })
}

pub(in crate::orchestrator_v2::planner) fn apply_audit_recon_floor(graph: &mut TaskGraph, directive: &str) {
    let lower = directive.to_lowercase();
    let require_full_reads = directive_requests_full_reads(directive);
    let explicit_reads = require_full_reads
        || lower.contains("read these")
        || lower.contains("read all")
        || lower.contains("inspect these")
        || lower.contains("before writing");
    let is_audit = directive_has_audit_intent(directive);
    if !(is_audit || explicit_reads) {
        return;
    }
    let named = named_workspace_files(directive);
    if named.is_empty() {
        return;
    }
    let write_targets: Vec<String> = graph
        .nodes
        .values()
        .flat_map(|n| n.success_criteria.iter())
        .filter_map(|c| c.trim().strip_prefix("WRITE_OK:").map(|s| s.trim().to_string()))
        .collect();
    if require_full_reads {
        let named_set: std::collections::HashSet<&str> = named.iter().map(String::as_str).collect();
        for node in graph.nodes.values_mut() {
            for c in &mut node.success_criteria {
                if let Some(rest) = c.trim().strip_prefix("READ_OK:") {
                    let f = rest.trim();
                    let is_write_target =
                        write_targets.iter().any(|w| f == w || f.ends_with(w) || w.ends_with(f));
                    if !is_write_target && named_set.contains(f) {
                        *c = format!("READ_FULL_OK:{}", f);
                    }
                }
            }
        }
    }
    let existing_full_reads: std::collections::HashSet<String> = graph
        .nodes
        .values()
        .flat_map(|n| n.success_criteria.iter())
        .filter_map(|c| c.trim().strip_prefix("READ_FULL_OK:").map(|rest| rest.trim().to_string()))
        .collect();
    let existing_any_reads: std::collections::HashSet<String> = graph
        .nodes
        .values()
        .flat_map(|n| n.success_criteria.iter())
        .filter_map(|c| {
            let t = c.trim();
            t.strip_prefix("READ_FULL_OK:")
                .or_else(|| t.strip_prefix("READ_OK:"))
                .map(|rest| rest.trim().to_string())
        })
        .collect();
    for node in graph.nodes.values_mut() {
        let qualifies = if is_audit {
            node.success_criteria.iter().any(|c| {
                let t = c.trim();
                t.starts_with("WRITE_OK:") && !criterion_is_source_mutation(t)
            })
        } else {
            node.success_criteria.iter().any(|c| c.trim().starts_with("WRITE_OK:"))
        };
        if !qualifies {
            continue;
        }
        for file in &named {
            let is_write_target =
                write_targets.iter().any(|w| file == w || file.ends_with(w) || w.ends_with(file));
            if is_write_target {
                continue;
            }
            if require_full_reads {
                if !existing_full_reads.contains(file) {
                    let crit = format!("READ_FULL_OK:{}", file);
                    if !node.success_criteria.contains(&crit) {
                        node.success_criteria.push(crit);
                    }
                }
            } else if !existing_any_reads.contains(file) {
                let crit = format!("READ_OK:{}", file);
                if !node.success_criteria.contains(&crit) {
                    node.success_criteria.push(crit);
                }
            }
        }
    }
}
