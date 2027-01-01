use crate::orchestrator_v2::task_graph::TaskGraph;

pub(super) fn directive_is_read_only(directive: &str) -> bool {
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
fn criterion_is_any_mutation(criterion: &str) -> bool {
    let t = criterion.trim();
    t.starts_with("WRITE_OK:")
        || t.starts_with("PATCH_FUNCTION_OK:")
        || t.starts_with("DIFF_PATCH_OK:")
        || t.starts_with("REPLACE_LINES_OK:")
}

pub(super) fn apply_read_only_search_rewrite(graph: &mut TaskGraph, directive: &str) {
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
pub(super) fn directive_has_audit_intent(directive: &str) -> bool {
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
fn directive_requires_positive_match(directive: &str) -> bool {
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
fn criterion_is_source_mutation(criterion: &str) -> bool {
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
pub(super) fn apply_audit_search_rewrite(graph: &mut TaskGraph, directive: &str) {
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

fn is_safe_workspace_source_rel(t: &str) -> bool {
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
fn expand_module_dir_rs_files(stem: &str) -> Vec<String> {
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
fn named_workspace_files(directive: &str) -> Vec<String> {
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

pub(super) fn normalize_module_dir_read_criteria(graph: &mut TaskGraph) {
    normalize_module_dir_read_criteria_with(
        graph,
        |p| std::path::Path::new(p).is_file(),
        expand_module_dir_rs_files,
    );
}

fn normalize_module_dir_read_criteria_with(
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

fn is_placeholder_or_unrunnable_search(criterion: &str, directive: &str, is_audit: bool) -> bool {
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
pub(super) fn drop_placeholder_search_criteria(graph: &mut TaskGraph, directive: &str) {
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

/// Audit missions that write a report file must carry an inspection criterion.
/// The decomposer LLM is nondeterministic: the same prompt once produced
/// per-directory search criteria and once produced none, which let a template
/// report be written before any evidence existed. Floor: read the files the
/// directive names (see `named_workspace_files`) before the report is written.
fn directive_requests_full_reads(directive: &str) -> bool {
    directive.to_lowercase().split([';', '\n']).any(|clause| {
        (clause.contains("read") || clause.contains("inspect"))
            && (clause.contains("in full")
                || clause.contains("completely")
                || clause.contains("entire file")
                || clause.contains("whole file")
                || clause.contains("full content"))
    })
}

pub(super) fn apply_audit_recon_floor(graph: &mut TaskGraph, directive: &str) {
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

/// True when the directive says the report is delivered in the response
/// (not written to disk).
fn directive_delivers_report_inline(directive: &str) -> bool {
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

fn criterion_is_inspection_only(criterion: &str) -> bool {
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
pub(super) fn apply_report_deliverable_criterion(graph: &mut TaskGraph, directive: &str) {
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

fn filter_abstract_checked(criteria: &mut Vec<String>) {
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

pub(super) fn drop_abstract_checked_criteria(graph: &mut TaskGraph) {
    for node in graph.nodes.values_mut() {
        filter_abstract_checked(&mut node.success_criteria);
    }
}

fn checked_term_is_concrete(target: &str) -> bool {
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

pub(super) fn patch_criterion_target_path(c: &str) -> Option<&str> {
    let t = c.trim();
    let rest = t
        .strip_prefix("DIFF_PATCH_OK:")
        .or_else(|| t.strip_prefix("REPLACE_LINES_OK:"))
        .or_else(|| t.strip_prefix("PATCH_FUNCTION_OK:"))?;
    let path = rest.split(':').next().unwrap_or("").trim();
    (!path.is_empty()).then_some(path)
}

fn collect_ancestor_ids(graph: &TaskGraph, node_id: &str) -> Vec<String> {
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

pub(super) fn apply_patch_criterion_normalization(graph: &mut TaskGraph, directive: &str) {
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

#[cfg(test)]
mod audit_rewrite_tests {
    use super::*;
    use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskGraph, TaskNode, TaskStatus};
    use std::collections::HashMap;

    fn node_with(criteria: &[&str]) -> TaskNode {
        TaskNode {
            id: "t".to_string(),
            deps: vec![],
            required_agent: "CodeAnalyzer".to_string(),
            status: TaskStatus::Pending,
            objective: "test".to_string(),
            success_criteria: criteria.iter().map(|s| s.to_string()).collect(),
            execution_state: TaskExecutionState::default(),
            output_evidence: None,
            priority: 1,
        }
    }

    fn graph_with(criteria: &[&str]) -> TaskGraph {
        let mut g = TaskGraph { nodes: HashMap::new() };
        g.nodes.insert("t".to_string(), node_with(criteria));
        g
    }

    // ---- intent detection ---------------------------------------------

    #[test]
    fn audit_word_triggers_rewrite() {
        let mut g = graph_with(&["SEARCH_CODE_OK:bins:todo!"]);
        apply_audit_search_rewrite(&mut g, "Audit the codebase for stubs.");
        assert_eq!(g.nodes["t"].success_criteria, vec!["SEARCH_CHECKED_OK:bins:todo!".to_string()]);
    }

    #[test]
    fn survey_and_inventory_also_trigger() {
        let mut g = graph_with(&["SEARCH_CODE_OK:bins:todo!"]);
        apply_audit_search_rewrite(&mut g, "Survey the crates for unused code.");
        assert!(g.nodes["t"].success_criteria[0].starts_with("SEARCH_CHECKED_OK:"));
    }

    #[test]
    fn verify_triggers_rewrite_when_not_mutating_source() {
        let mut g =
            graph_with(&["SEARCH_CODE_OK:crates/runtime_core/src/mirror_bridge.rs:MirrorBridge"]);
        apply_audit_search_rewrite(&mut g, "Verify Mirror bridge delegation behavior.");
        assert!(g.nodes["t"].success_criteria[0].starts_with("SEARCH_CHECKED_OK:"));
    }

    #[test]
    fn report_alone_does_not_trigger_rewrite() {
        // "Write a report about X" is NOT an audit if the search is
        // expected to produce the report's content.
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:foo"]);
        apply_audit_search_rewrite(&mut g, "Write a report about the foo module.");
        assert_eq!(g.nodes["t"].success_criteria, vec!["SEARCH_CODE_OK:crates:foo".to_string()]);
    }

    #[test]
    fn analysis_alone_does_not_trigger_rewrite() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:foo"]);
        apply_audit_search_rewrite(&mut g, "Analyze the foo module and produce a summary.");
        assert_eq!(g.nodes["t"].success_criteria, vec!["SEARCH_CODE_OK:crates:foo".to_string()]);
    }

    #[test]
    fn non_audit_find_keeps_strict() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:foo"]);
        apply_audit_search_rewrite(&mut g, "Find all callers of foo.");
        assert_eq!(g.nodes["t"].success_criteria, vec!["SEARCH_CODE_OK:crates:foo".to_string()]);
    }

    // ---- must-find override --------------------------------------------

    #[test]
    fn must_find_overrides_audit_intent() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:deprecated_fn"]);
        apply_audit_search_rewrite(&mut g, "Audit the code to locate every deprecated_fn usage.");
        assert_eq!(
            g.nodes["t"].success_criteria,
            vec!["SEARCH_CODE_OK:crates:deprecated_fn".to_string()]
        );
    }

    #[test]
    fn find_all_overrides_audit_intent() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:foo"]);
        apply_audit_search_rewrite(&mut g, "Audit for foo, then find all usages of bar.");
        assert_eq!(g.nodes["t"].success_criteria, vec!["SEARCH_CODE_OK:crates:foo".to_string()]);
    }

    // ---- mutation gate -------------------------------------------------

    #[test]
    fn patch_like_criteria_gate_the_rewrite() {
        let mut g =
            graph_with(&["SEARCH_CODE_OK:crates:todo!", "PATCH_FUNCTION_OK:crates/foo.rs:bar"]);
        apply_audit_search_rewrite(&mut g, "Audit and fix all stubs.");
        assert!(
            g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")),
            "PATCH_FUNCTION_OK must gate the rewrite"
        );
    }

    #[test]
    fn diff_patch_gates_the_rewrite() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:todo!", "DIFF_PATCH_OK:crates/foo.rs"]);
        apply_audit_search_rewrite(&mut g, "Audit and fix stubs.");
        assert!(g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")));
    }

    #[test]
    fn replace_lines_gates_the_rewrite() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:todo!", "REPLACE_LINES_OK:crates/foo.rs"]);
        apply_audit_search_rewrite(&mut g, "Audit and fix stubs.");
        assert!(g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")));
    }

    #[test]
    fn write_rs_path_gates_the_rewrite() {
        let mut g = graph_with(&[
            "SEARCH_CODE_OK:crates:todo!",
            "WRITE_OK:crates/runtime_core/src/new_file.rs",
        ]);
        apply_audit_search_rewrite(&mut g, "Audit and create the new source file.");
        assert!(g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")));
    }

    #[test]
    fn write_report_does_not_gate_the_rewrite() {
        let mut g = graph_with(&["SEARCH_CODE_OK:bins:todo!", "WRITE_OK:full_system_audit.md"]);
        apply_audit_search_rewrite(&mut g, "Audit the codebase and write a report.");
        assert!(
            g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CHECKED_OK:")),
            "report write must NOT gate the audit rewrite"
        );
        assert!(
            g.nodes["t"].success_criteria.iter().any(|c| c == "WRITE_OK:full_system_audit.md"),
            "the report write criterion itself must be preserved"
        );
    }

    #[test]
    fn no_search_criteria_is_noop() {
        let mut g = graph_with(&["READ_OK:foo.rs"]);
        apply_audit_search_rewrite(&mut g, "Audit the codebase.");
        assert_eq!(g.nodes["t"].success_criteria, vec!["READ_OK:foo.rs".to_string()]);
    }

    // ---- report deliverable criterion ----------------------------------

    const INLINE_AUDIT: &str =
        "READ-ONLY audit. Do not modify files. Return the final report in the response.";

    #[test]
    fn inline_report_audit_gets_analysis_ok_on_search_only_node() {
        let mut g = graph_with(&["SEARCH_CHECKED_OK:bins/:main", "SEARCH_CHECKED_OK:apps/:main"]);
        apply_report_deliverable_criterion(&mut g, INLINE_AUDIT);
        assert_eq!(g.nodes["t"].success_criteria.last().unwrap(), "ANALYSIS_OK");
        assert_eq!(g.nodes["t"].success_criteria.len(), 3);
    }

    #[test]
    fn report_criterion_is_not_duplicated() {
        let mut g = graph_with(&["READ_OK:a.rs", "ANALYSIS_OK"]);
        apply_report_deliverable_criterion(&mut g, INLINE_AUDIT);
        assert_eq!(g.nodes["t"].success_criteria, vec!["READ_OK:a.rs", "ANALYSIS_OK"]);
    }

    #[test]
    fn report_criterion_skips_write_and_command_nodes_and_plain_directives() {
        let mut w = graph_with(&["READ_OK:a.rs", "WRITE_OK:r.md"]);
        apply_report_deliverable_criterion(&mut w, INLINE_AUDIT);
        assert!(!w.nodes["t"].success_criteria.iter().any(|c| c == "ANALYSIS_OK"));

        let mut c = graph_with(&["CMD_OK"]);
        apply_report_deliverable_criterion(&mut c, INLINE_AUDIT);
        assert_eq!(c.nodes["t"].success_criteria, vec!["CMD_OK"]);

        let mut p = graph_with(&["READ_OK:a.rs"]);
        apply_report_deliverable_criterion(&mut p, "Read a.rs and summarize it.");
        assert_eq!(p.nodes["t"].success_criteria, vec!["READ_OK:a.rs"]);
    }

    #[test]
    fn report_criterion_goes_on_the_sink_node_only() {
        let mut g = graph_with(&["READ_OK:a.rs"]);
        let mut second = node_with(&["READ_OK:b.rs"]);
        second.id = "u".to_string();
        second.deps = vec!["t".to_string()];
        g.nodes.insert("u".to_string(), second);
        apply_report_deliverable_criterion(&mut g, INLINE_AUDIT);
        assert_eq!(g.nodes["t"].success_criteria, vec!["READ_OK:a.rs"]);
        assert_eq!(g.nodes["u"].success_criteria.last().unwrap(), "ANALYSIS_OK");
    }

    #[test]
    fn return_a_report_directive_triggers_inline_criterion() {
        assert!(directive_delivers_report_inline(
            "Return a structured audit report containing: 1. Executive summary. 2. Findings."
        ));
    }

    #[test]
    fn deliver_a_report_directive_triggers_inline_criterion() {
        assert!(directive_delivers_report_inline(
            "Deliver a comprehensive findings report in the final response."
        ));
    }

    #[test]
    fn write_report_to_disk_does_not_trigger_inline() {
        assert!(!directive_delivers_report_inline(
            "Write a report to disk at /tmp/audit_report.md."
        ));
        assert!(!directive_delivers_report_inline("Produce a report file named audit.json."));
    }

    #[test]
    fn return_a_report_to_a_file_does_not_trigger_inline() {
        assert!(!directive_delivers_report_inline("Return a report to the file audit_report.md."));
    }

    // ---- structural guard (call-site presence only, NOT routing) -------

    /// Guards against accidental removal of the call site. This is a
    /// source-presence check, not a routing proof -- the behavioral
    /// coverage of `apply_audit_search_rewrite` is provided by the tests
    /// above; the integration of the wrapper into `generate_plan` is
    /// covered by the `.map(...)` presence check just below.
    #[test]
    fn both_rewrites_have_call_sites() {
        let source = include_str!("mod.rs");
        assert!(
            source.contains("apply_read_only_search_rewrite(&mut graph, directive);"),
            "apply_read_only_search_rewrite must have a call site"
        );
        assert!(
            source.contains("apply_audit_search_rewrite(&mut graph, directive);"),
            "apply_audit_search_rewrite must have a call site"
        );
    }

    /// Guards the plumbing: the outer `match text_res { ... }` in
    /// `generate_plan` must wrap into `.map(|mut graph| { ... })`. This
    /// is a source-shape check; it does not prove execution order, but a
    /// refactor that removes the wrapper will break this test.
    #[test]
    fn generate_plan_wraps_result_through_rewrite_map() {
        let source = include_str!("mod.rs");
        assert!(
            source.contains(".map(|graph| Self::normalize_generated_graph(graph, directive))"),
            "generate_plan must wrap its result through normalize_generated_graph"
        );
    }

    // ---- read-only rewrite regression coverage -------------------------

    fn two_node_graph_with_source_mutation() -> TaskGraph {
        let mut g = TaskGraph { nodes: HashMap::new() };
        g.nodes.insert(
            "a".to_string(),
            TaskNode {
                id: "a".to_string(),
                deps: vec![],
                required_agent: "CodeAnalyzer".to_string(),
                status: TaskStatus::Pending,
                objective: "search".to_string(),
                success_criteria: vec!["SEARCH_CODE_OK:crates:deprecated_fn".to_string()],
                execution_state: TaskExecutionState::default(),
                output_evidence: None,
                priority: 1,
            },
        );
        g.nodes.insert(
            "b".to_string(),
            TaskNode {
                id: "b".to_string(),
                deps: vec![],
                required_agent: "CodeAnalyzer".to_string(),
                status: TaskStatus::Pending,
                objective: "patch".to_string(),
                success_criteria: vec!["PATCH_FUNCTION_OK:crates/foo.rs:fix".to_string()],
                execution_state: TaskExecutionState::default(),
                output_evidence: None,
                priority: 2,
            },
        );
        g
    }

    #[test]
    fn read_only_plus_must_find_keeps_strict() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:deprecated_fn"]);
        apply_read_only_search_rewrite(&mut g, "READ-ONLY. Find all usages of deprecated_fn.");
        assert_eq!(
            g.nodes["t"].success_criteria,
            vec!["SEARCH_CODE_OK:crates:deprecated_fn".to_string()],
            "read-only + must-find must keep strict"
        );
    }

    #[test]
    fn read_only_plus_source_mutation_elsewhere_keeps_strict() {
        let mut g = two_node_graph_with_source_mutation();
        apply_read_only_search_rewrite(&mut g, "READ-ONLY. Do not modify any files.");
        assert!(
            g.nodes["a"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")),
            "graph-wide mutation guard must leave node A strict"
        );
    }

    #[test]
    fn read_only_plus_report_artifact_keeps_strict() {
        // READ-ONLY contract: any WRITE_OK: criterion -- including a
        // report artifact -- is a prompt violation. The read-only rewrite
        // must not weaken a search in a malformed graph; the audit
        // helper (which does allow report writes) is the one that
        // distinguishes .md from .rs.
        let mut g = graph_with(&["SEARCH_CODE_OK:bins:todo!", "WRITE_OK:audit_report.md"]);
        apply_read_only_search_rewrite(&mut g, "READ-ONLY. Do not modify any files.");
        assert!(
            g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")),
            "READ-ONLY must keep strict when any WRITE_OK: is present"
        );
    }

    #[test]
    fn read_only_ordinary_inspection_rewrites_to_checked() {
        let mut g = graph_with(&["SEARCH_CODE_OK:crates:todo!"]);
        apply_read_only_search_rewrite(&mut g, "READ-ONLY. Do not modify any files.");
        assert!(
            g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CHECKED_OK:")),
            "read-only ordinary inspection must rewrite to checked"
        );
    }

    #[test]
    fn audit_mission_plus_report_artifact_rewrites_to_checked() {
        // Audit policy: report writes do NOT gate the audit rewrite.
        // This is the mirror of read_only_plus_report_artifact_keeps_strict
        // and demonstrates that the two policies are intentionally distinct.
        let mut g = graph_with(&["SEARCH_CODE_OK:bins:todo!", "WRITE_OK:full_system_audit.md"]);
        apply_audit_search_rewrite(&mut g, "Audit the codebase and write a report.");
        assert!(
            g.nodes["t"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CHECKED_OK:")),
            "audit + report write must rewrite to checked"
        );
    }

    #[test]
    fn combined_wrapper_preserves_strict_for_source_mutation_graph() {
        let mut g = two_node_graph_with_source_mutation();
        let directive = "READ-ONLY. Audit the crates.";
        apply_read_only_search_rewrite(&mut g, directive);
        apply_audit_search_rewrite(&mut g, directive);
        assert!(
            g.nodes["a"].success_criteria.iter().any(|c| c.starts_with("SEARCH_CODE_OK:")),
            "combined wrapper must preserve strict when graph has source mutation"
        );
    }
}

#[cfg(test)]
mod audit_recon_floor_tests {
    use super::named_workspace_files;

    // cargo test runs with cwd = crates/runtime_core, which has a small Cargo.toml.
    #[test]
    fn names_existing_small_files_only() {
        let d = "Audit the repo: inspect Cargo.toml, write system_audit_report.md, find *.bak* files, see /etc/passwd and nope_missing.toml.";
        assert_eq!(named_workspace_files(d), vec!["Cargo.toml".to_string()]);
    }

    #[test]
    fn skips_reports_logs_locks_and_traversal() {
        let d = "Read report.md daemon.log Cargo.lock ../Cargo.toml .venv/bin/activate and e.g. nothing.";
        assert!(named_workspace_files(d).is_empty());
    }

    #[test]
    fn deduplicates_repeated_mentions() {
        let d = "Audit: Cargo.toml, then Cargo.toml again (Cargo.toml).";
        assert_eq!(named_workspace_files(d), vec!["Cargo.toml".to_string()]);
    }

    #[test]
    fn floor_merges_missing_named_files_even_when_one_read_exists() {
        use super::apply_audit_recon_floor;
        use crate::orchestrator_v2::task_graph::{TaskGraph, TaskNode};
        use std::collections::HashMap;

        let mut nodes = HashMap::new();
        nodes.insert(
            "task_1".to_string(),
            TaskNode {
                id: "task_1".to_string(),
                deps: Vec::new(),
                required_agent: "research".to_string(),
                status: crate::orchestrator_v2::task_graph::TaskStatus::Pending,
                objective: "Audit files and write report".to_string(),
                success_criteria: vec![
                    "READ_OK: src/lib.rs".to_string(),
                    "WRITE_OK: audit_report.md".to_string(),
                ],
                execution_state: Default::default(),
                output_evidence: None,
                priority: 0,
            },
        );
        let mut graph = TaskGraph { nodes };
        let d = "Audit codebase: read src/lib.rs and Cargo.toml and write audit_report.md.";
        apply_audit_recon_floor(&mut graph, d);
        let sc = &graph.nodes["task_1"].success_criteria;
        assert!(sc.iter().any(|c| c.contains("Cargo.toml")), "missing Cargo.toml in {:?}", sc);
        assert_eq!(
            sc.iter().filter(|c| c.contains("src/lib.rs")).count(),
            1,
            "src/lib.rs should not be duplicated in {:?}",
            sc
        );
    }
}

#[cfg(test)]
mod noun_filter_tests {
    use super::checked_term_is_concrete;

    #[test]
    fn concrete_identifiers_pass() {
        assert!(checked_term_is_concrete("unimplemented!"));
        assert!(checked_term_is_concrete("tokio::spawn"));
        assert!(checked_term_is_concrete("Cargo.toml"));
        assert!(checked_term_is_concrete("crates/runtime_core/src"));
        assert!(checked_term_is_concrete("sanitize_in"));
        assert!(checked_term_is_concrete("SCREAMING_SNAKE"));
    }

    #[test]
    fn abstract_nouns_rejected() {
        assert!(!checked_term_is_concrete("worker"));
        assert!(!checked_term_is_concrete("reliability"));
        assert!(!checked_term_is_concrete("verify"));
        assert!(!checked_term_is_concrete("security"));
        assert!(!checked_term_is_concrete("robustness"));
    }

    #[test]
    fn multi_word_abstract_phrase_rejected() {
        assert!(!checked_term_is_concrete("verify complete"));
    }

    #[test]
    fn path_scoped_abstract_noun_is_rejected() {
        assert!(!checked_term_is_concrete("crates/runtime_core/src:worker"));
        assert!(!checked_term_is_concrete("bins/ide_backend:reliability"));
    }

    #[test]
    fn path_scoped_concrete_term_passes() {
        assert!(checked_term_is_concrete("crates/runtime_core/src:unimplemented!"));
        assert!(checked_term_is_concrete("crates/runtime_core/src:sanitize_in"));
    }

    #[test]
    fn empty_rejected() {
        assert!(!checked_term_is_concrete(""));
        assert!(!checked_term_is_concrete("  "));
        assert!(!checked_term_is_concrete("crates/runtime_core/src:"));
    }

    #[test]
    fn globs_and_trailing_slash_dirs_rejected() {
        assert!(!checked_term_is_concrete(".:mission_*.md"));
        assert!(!checked_term_is_concrete("mission_*.md"));
        assert!(!checked_term_is_concrete(".:test_evidence/"));
        assert!(!checked_term_is_concrete("foo?bar"));
    }

    #[test]
    fn prose_topic_phrases_rejected_and_code_phrases_accepted() {
        assert!(!checked_term_is_concrete("crates/runtime_core/src:mission-status reporting"));
        assert!(!checked_term_is_concrete("crates/runtime_core/src:planner output validation"));
        assert!(!checked_term_is_concrete("crates/runtime_core/src:critic verification"));
        assert!(!checked_term_is_concrete("crates/runtime_core/src:prompt/contract parsing"));
        assert!(checked_term_is_concrete("crates/runtime_core/src:fn verify_contract"));
        assert!(checked_term_is_concrete("END OF REPORT"));
    }
}

#[cfg(test)]
mod p1b_abstract_checked_tests {
    use super::*;

    #[test]
    fn predicate_rejects_abstract_and_accepts_identifiers() {
        assert!(!checked_term_is_concrete("reliability"));
        assert!(!checked_term_is_concrete("verify complete"));
        assert!(!checked_term_is_concrete("crates/runtime_core/src:worker"));
        assert!(checked_term_is_concrete("crates/runtime_core/src:unimplemented!"));
        assert!(checked_term_is_concrete("deprecated_fn"));
    }

    #[test]
    fn abstract_checked_criterion_is_dropped_when_others_remain() {
        let mut v = vec![
            "SEARCH_CHECKED_OK:crates/runtime_core/src:worker".to_string(),
            "SEARCH_CHECKED_OK:crates/runtime_core/src:unimplemented!".to_string(),
            "ANALYSIS_OK".to_string(),
        ];
        filter_abstract_checked(&mut v);
        assert_eq!(v.len(), 2);
        assert!(v.iter().all(|c| !c.ends_with(":worker")));
    }

    #[test]
    fn last_criterion_is_never_dropped() {
        let mut v = vec!["SEARCH_CHECKED_OK:reliability".to_string()];
        filter_abstract_checked(&mut v);
        assert_eq!(v.len(), 1);
    }

    #[test]
    fn search_code_criteria_are_untouched() {
        let mut v = vec![
            "SEARCH_CODE_OK:crates:worker".to_string(),
            "SEARCH_CHECKED_OK:crates:todo!".to_string(),
        ];
        filter_abstract_checked(&mut v);
        assert_eq!(v.len(), 2);
    }
}

#[cfg(test)]
mod normalize_patch_tests {
    use super::normalize_patch_criterion as n;

    #[test]
    fn config_key_becomes_diff_patch() {
        assert_eq!(
            n("PATCH_FUNCTION_OK:tmp/a4/config.toml:retries"),
            "DIFF_PATCH_OK:tmp/a4/config.toml"
        );
        assert_eq!(
            n("PATCH_FUNCTION_OK:tmp/a4/config.json:retries"),
            "DIFF_PATCH_OK:tmp/a4/config.json"
        );
    }
    #[test]
    fn real_functions_unchanged() {
        assert_eq!(n("PATCH_FUNCTION_OK:crates/foo.rs:bar"), "PATCH_FUNCTION_OK:crates/foo.rs:bar");
        assert_eq!(n("DIFF_PATCH_OK:a.toml"), "DIFF_PATCH_OK:a.toml");
    }
    #[test]
    fn missing_target_patch_becomes_write_ok_unless_created_upstream() {
        use super::{apply_patch_criterion_normalization, TaskGraph};
        use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskNode, TaskStatus};
        use std::collections::HashMap;
        let mk = |id: &str, deps: Vec<&str>, sc: Vec<&str>| TaskNode {
            id: id.to_string(),
            deps: deps.into_iter().map(str::to_string).collect(),
            required_agent: "CodeAnalyzer".to_string(),
            status: TaskStatus::Pending,
            objective: "work".to_string(),
            success_criteria: sc.into_iter().map(str::to_string).collect(),
            execution_state: TaskExecutionState::default(),
            output_evidence: None,
            priority: 1,
        };
        let mut nodes = HashMap::new();
        nodes.insert(
            "t1".to_string(),
            mk(
                "t1",
                vec![],
                vec![
                    "WRITE_OK:__absent_dir__/new.rs",
                    "DIFF_PATCH_OK:__absent_dir__/new.rs",
                    "PATCH_FUNCTION_OK:__absent_dir__/other.py:run",
                    "DIFF_PATCH_OK:Cargo.toml",
                ],
            ),
        );
        nodes.insert(
            "t2".to_string(),
            mk("t2", vec!["t1"], vec!["DIFF_PATCH_OK:__absent_dir__/new.rs"]),
        );
        let mut g = TaskGraph { nodes };
        apply_patch_criterion_normalization(&mut g, "Create files.");
        assert_eq!(
            g.nodes["t1"].success_criteria,
            vec![
                "WRITE_OK:__absent_dir__/new.rs",
                "WRITE_OK:__absent_dir__/other.py",
                "DIFF_PATCH_OK:Cargo.toml",
            ]
        );
        assert_eq!(g.nodes["t2"].success_criteria, vec!["DIFF_PATCH_OK:__absent_dir__/new.rs"]);
    }
}

#[cfg(test)]
mod planner_hygiene_tests {
    use super::{
        drop_placeholder_search_criteria, normalize_module_dir_read_criteria_with, TaskGraph,
    };
    use crate::orchestrator_v2::task_graph::{TaskExecutionState, TaskNode, TaskStatus};
    use std::collections::HashMap;

    fn mk(sc: Vec<&str>) -> TaskGraph {
        let mut nodes = HashMap::new();
        nodes.insert(
            "t1".to_string(),
            TaskNode {
                id: "t1".to_string(),
                deps: vec![],
                required_agent: "CodeAnalyzer".to_string(),
                status: TaskStatus::Pending,
                objective: "audit".to_string(),
                success_criteria: sc.into_iter().map(str::to_string).collect(),
                execution_state: TaskExecutionState::default(),
                output_evidence: None,
                priority: 1,
            },
        );
        TaskGraph { nodes }
    }

    #[test]
    fn module_dir_read_criterion_expands_to_module_source_files_without_duplication() {
        let mut g = mk(vec![
            "READ_FULL_OK:crates/runtime_core/src/orchestrator_v2/planner.rs",
            "READ_FULL_OK:crates/runtime_core/src/orchestrator_v2/planner/mod.rs",
            "READ_FULL_OK:crates/runtime_core/src/outcome_verifier.rs",
        ]);
        normalize_module_dir_read_criteria_with(
            &mut g,
            |p| {
                p == "crates/runtime_core/src/orchestrator_v2/planner/mod.rs"
                    || p == "crates/runtime_core/src/outcome_verifier.rs"
            },
            |stem| {
                if stem == "crates/runtime_core/src/orchestrator_v2/planner" {
                    vec![
                        "crates/runtime_core/src/orchestrator_v2/planner/mod.rs".into(),
                        "crates/runtime_core/src/orchestrator_v2/planner/deliverables.rs".into(),
                        "crates/runtime_core/src/orchestrator_v2/planner/rewrites.rs".into(),
                    ]
                } else {
                    Vec::new()
                }
            },
        );
        assert_eq!(
            g.nodes["t1"].success_criteria,
            vec![
                "READ_FULL_OK:crates/runtime_core/src/orchestrator_v2/planner/mod.rs",
                "READ_FULL_OK:crates/runtime_core/src/orchestrator_v2/planner/deliverables.rs",
                "READ_FULL_OK:crates/runtime_core/src/orchestrator_v2/planner/rewrites.rs",
                "READ_FULL_OK:crates/runtime_core/src/outcome_verifier.rs",
            ]
        );
    }

    #[test]
    fn audit_floor_uses_read_full_ok_only_when_full_read_explicitly_requested() {
        let mut normal = mk(vec![
            "READ_OK:src/coverage.rs",
            "WRITE_OK:audit_report.md",
        ]);
        super::apply_audit_recon_floor(
            &mut normal,
            "Audit src/coverage.rs and src/outcome_verifier.rs and write audit_report.md.",
        );
        assert_eq!(
            normal.nodes["t1"].success_criteria,
            vec![
                "READ_OK:src/coverage.rs",
                "WRITE_OK:audit_report.md",
                "READ_OK:src/outcome_verifier.rs",
            ]
        );

        let mut full = mk(vec![
            "READ_OK:src/coverage.rs",
            "WRITE_OK:audit_report.md",
        ]);
        super::apply_audit_recon_floor(
            &mut full,
            "Read src/coverage.rs and src/outcome_verifier.rs in full before writing audit_report.md.",
        );
        assert_eq!(
            full.nodes["t1"].success_criteria,
            vec![
                "READ_FULL_OK:src/coverage.rs",
                "WRITE_OK:audit_report.md",
                "READ_FULL_OK:src/outcome_verifier.rs",
            ]
        );
    }

    #[test]
    fn drops_unrequested_noop_echo_criterion_when_other_criteria_remain() {
        let mut g = mk(vec![
            "WRITE_OK:out/lib.rs",
            "CMD_OK:rustc --test out/lib.rs -o /tmp/t && /tmp/t",
            "CMD_OK:echo \"Test pass count: 3\"",
        ]);
        super::super::deliverables::drop_planner_noop_echo_criteria(
            &mut g,
            "Create out/lib.rs, compile with rustc --test, run it, and report the pass count.",
        );
        assert_eq!(
            g.nodes["t1"].success_criteria,
            vec![
                "WRITE_OK:out/lib.rs",
                "CMD_OK:rustc --test out/lib.rs -o /tmp/t && /tmp/t",
            ]
        );

        let mut g2 = mk(vec!["CMD_OK:echo \"hello\""]);
        super::super::deliverables::drop_planner_noop_echo_criteria(
            &mut g2,
            "Run `echo \"hello\"` and report stdout.",
        );
        assert_eq!(g2.nodes["t1"].success_criteria, vec!["CMD_OK:echo \"hello\""]);
    }

    #[test]
    fn strips_hallucinated_abs_path_and_glob_searches_on_audit_node() {
        let mut g = mk(vec![
            "READ_OK:crates/runtime_core/src/completion_engine.rs",
            "WRITE_OK:audit_report.md",
            "SEARCH_CODE_OK:/abs/path:report_*.md",
            "SEARCH_CODE_OK:/abs/path:test_evidence/",
            "SEARCH_CHECKED_OK:crates:report_*.md",
        ]);
        drop_placeholder_search_criteria(
            &mut g,
            "Audit runtime completion; write audit_report.md",
        );
        assert_eq!(
            g.nodes["t1"].success_criteria,
            vec![
                "READ_OK:crates/runtime_core/src/completion_engine.rs",
                "WRITE_OK:audit_report.md",
            ]
        );
    }
}
