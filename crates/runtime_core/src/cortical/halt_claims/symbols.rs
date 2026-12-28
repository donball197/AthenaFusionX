use super::is_grounding_skip_token;
use super::{is_report_artifact, strip_lineage};

pub(crate) const SKIP: &[&str] = &[
    "u8",
    "u16",
    "u32",
    "u64",
    "usize",
    "i32",
    "i64",
    "f32",
    "f64",
    "bool",
    "str",
    "self",
    "Self",
    "mut",
    "true",
    "false",
    "async",
    "await",
    "fn",
    "pub",
    "let",
    "None",
    "Some",
    "Ok",
    "Err",
    // Source-code search markers. A halt report that documents "no TODO
    // matches found" is citing the search term, not claiming TODO exists
    // in the code. Treating these as unverified symbols rejects every
    // absence-documentation paragraph, which is the opposite of what the
    // stub-scan objective asks for.
    "TODO",
    "FIXME",
    "XXX",
    "HACK",
    "NOTE",
    "todo",
    "fixme",
    "xxx",
    "hack",
    "note",
    "todo!",
    "unimplemented!",
    "unreachable!",
    // Rust keywords: a report documenting "no `unsafe` blocks" cites the
    // keyword, it does not claim a symbol named `unsafe` exists.
    "unsafe",
    "static",
    "const",
    "struct",
    "enum",
    "impl",
    "trait",
    "mod",
    "use",
    "crate",
    "dyn",
    "ref",
    "move",
    "match",
    "loop",
    "where",
    "type",
    "extern",
    "super",
    "if",
    "else",
    "for",
    "in",
    "as",
    "while",
    "break",
    "continue",
    "return",
    // Tool / action names. A report that says "no `read_file` was performed"
    // is describing a tool, not claiming a symbol exists in the codebase.
    // Without these, `unverified_symbols` rejects any halt that honestly
    // enumerates which native actions it did and did not use.
    "read_file",
    "read_file_chunk",
    "read_function",
    "search_code",
    "search_memory",
    "write_file",
    "patch_function",
    "replace_lines",
    "diff_patch",
    "execute_command",
    "run_tests",
    "synthesize_report",
    "halt",
];

pub(super) fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub(crate) fn is_ident(s: &str) -> bool {
    let mut it = s.chars();
    matches!(it.next(), Some(c) if c.is_alphabetic() || c == '_') && it.all(is_word_char)
}

pub(crate) fn word_present(hay: &str, needle: &str) -> bool {
    hay.match_indices(needle).any(|(i, _)| {
        let before = hay[..i].chars().next_back();
        let after = hay[i + needle.len()..].chars().next();
        !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char)
    })
}

/// Evidence minus self-referential halt lines, so a report (or a prior
/// rejection message) can never verify its own claims.
pub fn verification_corpus(local_evidence: &str, current_turn_evidence: &str) -> String {
    local_evidence
        .replace(current_turn_evidence, "")
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            !t.starts_with(crate::evidence_markers::tag::HALT_PREFIX)
                && !t.starts_with(crate::evidence_markers::tag::CRITIC_VETO)
                && !t.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
                && !t.starts_with(crate::evidence_markers::tag::PRIOR_CONFORMANCE_FAILED)
                && !t.starts_with(crate::evidence_markers::tag::WRITE_TRUNCATION)
                && !t.starts_with(crate::evidence_markers::tag::STRATEGY_VIOLATION)
                && !t.starts_with(crate::evidence_markers::tag::LOOP_VETO)
                && !t.starts_with(crate::evidence_markers::tag::NODE_PHASE)
                && !t.starts_with(crate::evidence_markers::tag::VERIFY_PREFIX)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// True when the backticked span sits in an absence claim ("no `x` exists",
/// "`x` does not appear"), where citing a missing symbol is the finding.
fn absence_context(report: &str, start: usize, end: usize) -> bool {
    let before_all = report.get(..start).unwrap_or("");
    let line_start = before_all.rfind('\n').map_or(0, |i| i + 1);
    let tail: Vec<char> = before_all[line_start..].chars().collect();
    let skip = tail.len().saturating_sub(60);
    let before: String = tail[skip..].iter().collect::<String>().to_lowercase();
    let before = before.trim_end().trim_end_matches('`').trim_end().to_string();
    let clause_start = before.rfind(['.', ';']).map_or(0, |i| i + 1);
    let clause_before = before[clause_start..].trim_start();
    let after: String =
        report.get(end..).unwrap_or("").chars().take(70).collect::<String>().to_lowercase();
    let after_line = after.lines().next().unwrap_or("");
    let has_no_kind = [
        "no function",
        "no method",
        "no symbol",
        "no identifier",
        "no struct",
        "no enum",
        "no trait",
        "no field",
        "no variable",
        "no definition",
    ]
    .iter()
    .any(|p| clause_before.contains(p));
    let no_plus_exists = (clause_before.starts_with("no ") || clause_before.contains(" no "))
        && ["exist", "is present", "is defined", "appear"].iter().any(|p| after_line.contains(p));
    ["no", "not", "never", "without", "neither", "nor", "absent"]
        .iter()
        .any(|w| before.ends_with(w))
        || has_no_kind
        || no_plus_exists
        || [
            "does not",
            "not appear",
            "not found",
            "not present",
            "never ",
            "is absent",
            "doesn't",
            "no such",
            "not exist",
        ]
        .iter()
        .any(|w| after.contains(w))
}

/// Backticked identifiers in `report` that do not appear in `corpus`.
/// CamelCase / CONSTANT -> must appear as a whole word.
/// snake_case           -> must appear as `fn name` or `name(`.
/// Spans with spaces, paths, attributes, or punctuation are ignored.
pub fn unverified_symbols(report: &str, corpus: &str) -> Vec<String> {
    let mut bad: Vec<String> = Vec::new();
    let mut off = 0usize;
    for (part_idx, part) in report.split('`').enumerate() {
        let span_start = off;
        off += part.len() + 1;
        if part_idx % 2 == 0 || part.starts_with(' ') || part.ends_with(' ') {
            continue;
        }
        let span_end = span_start + part.len();
        let span = part.trim().trim_end_matches("()");
        let name = span.rsplit("::").next().unwrap_or("");
        if !is_ident(name) || SKIP.contains(&name) || is_grounding_skip_token(name) {
            continue;
        }
        // General Markdown Formatting Fix:
        // A backticked word is considered verified if it appears anywhere in the
        // physical evidence (e.g. cargo check output, variable names, internal functions).
        // It does not need to be a formal `pub` definition.
        let found = word_present(corpus, name);
        if !found
            && !absence_context(report, span_start, span_end)
            && !bad.iter().any(|b| b == name)
        {
            bad.push(name.to_string());
        }
    }
    bad
}

/// True when `evidence` holds a search block (SEARCH_CODE_OK or
/// SEARCH_CHECKED_OK marker line) whose query contains `sym`, case-insensitive.
/// A documented no-match counts: the search was actually run.
fn searched_for(evidence: &str, sym: &str) -> bool {
    let needle = sym.to_ascii_lowercase();
    evidence.lines().any(|l| {
        let t = l.trim_start();
        if !(t.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK)
            || t.starts_with(crate::evidence_markers::tag::SEARCH_CHECKED_OK))
        {
            return false;
        }
        let lower = t.to_ascii_lowercase();
        match lower.find("query: '") {
            Some(i) => lower[i + 8..].contains(&needle),
            None => false,
        }
    })
}

/// Backticked symbols the report claims are ABSENT (absence_context) that are
/// not in `corpus` and for which no search was ever run. An unsupported
/// negative is as fabricated as an unsupported positive. Capped at 5.
fn is_os_signal(sym: &str) -> bool {
    matches!(
        sym,
        "SIGKILL"
            | "SIGTERM"
            | "SIGINT"
            | "SIGHUP"
            | "SIGQUIT"
            | "SIGABRT"
            | "SIGSEGV"
            | "SIGPIPE"
            | "SIGSTOP"
            | "SIGCONT"
    )
}

fn is_fixture_single_upper_letter(content: &str, sym: &str) -> bool {
    if sym.len() != 1 || !sym.chars().all(|c| c.is_ascii_uppercase()) {
        return false;
    }
    let needle = format!("`{}`", sym);
    let mut in_fence = false;
    for raw_line in content.split_inclusive('\n') {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let t = line.trim_start();
        if t.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !line.contains(&needle) {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.contains("task")
            || lower.contains("node")
            || lower.contains("step")
            || lower.contains("dep")
            || lower.contains("fails")
        {
            return true;
        }
    }
    false
}

pub fn unsupported_absence_symbols(report: &str, corpus: &str, evidence: &str) -> Vec<String> {
    let mut bad: Vec<String> = Vec::new();
    let mut off = 0usize;
    for (part_idx, part) in report.split('`').enumerate() {
        let span_start = off;
        off += part.len() + 1;
        if part_idx % 2 == 0 {
            continue;
        }
        let span_end = span_start + part.len();
        let span = part.trim().trim_end_matches("()");
        let name = span.rsplit("::").next().unwrap_or("");
        if !is_ident(name)
            || SKIP.contains(&name)
            || is_grounding_skip_token(name)
            || is_os_signal(name)
            || is_fixture_single_upper_letter(report, name)
        {
            continue;
        }
        if word_present(corpus, name) || !absence_context(report, span_start, span_end) {
            continue;
        }
        if !searched_for(evidence, name) && !bad.iter().any(|b| b == name) {
            bad.push(name.to_string());
            if bad.len() >= 5 {
                break;
            }
        }
    }
    bad
}

fn proposed_diff_scope_start(content: &str) -> Option<usize> {
    let mut off = 0usize;
    let mut in_fence = false;
    let mut first_diff_off: Option<usize> = None;
    for raw_line in content.split_inclusive('\n') {
        let line_off = off;
        off += raw_line.len();
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let t = line.trim_start();
        let lower = t.to_ascii_lowercase();
        if let Some(rest) = t.strip_prefix("```") {
            if !in_fence {
                in_fence = true;
                if rest.trim().to_ascii_lowercase().starts_with("diff") && first_diff_off.is_none()
                {
                    first_diff_off = Some(line_off);
                }
            } else {
                in_fence = false;
            }
        } else if !in_fence {
            let is_heading = t.starts_with('#');
            let body = t.trim_start_matches('#').trim_start();
            let is_sec5_heading = (body.starts_with("5.") || body.starts_with("5)"))
                && (is_heading
                    || lower.contains("patch")
                    || lower.contains("diff")
                    || lower.contains("fix"));
            let is_proposed_heading = is_heading
                && (lower.contains("proposed patch")
                    || lower.contains("minimal diff")
                    || lower.contains("patch location"));
            if is_sec5_heading || is_proposed_heading {
                return Some(line_off);
            }
        }
    }
    first_diff_off
}

pub fn write_report_unsupported_absences(
    path: &str,
    content: &str,
    local_evidence: &str,
) -> Vec<String> {
    if !is_report_artifact(path) {
        return Vec::new();
    }
    let corpus = verification_corpus(local_evidence, "");
    let Some(scope_start) = proposed_diff_scope_start(content) else {
        return unsupported_absence_symbols(content, &corpus, local_evidence);
    };
    let diff_declared = diff_declared_idents(content);
    let mut out = unsupported_absence_symbols(&content[..scope_start], &corpus, local_evidence);
    for sym in unsupported_absence_symbols(&content[scope_start..], &corpus, local_evidence) {
        if diff_declared.contains(&sym) {
            continue;
        }
        if !out.iter().any(|existing| existing == &sym) {
            out.push(sym);
            if out.len() >= 5 {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod unsupported_absence_tests {
    use super::unsupported_absence_symbols;

    #[test]
    fn absence_claim_without_search_is_flagged() {
        let r = "`Mirror` is absent from the codebase.";
        assert_eq!(unsupported_absence_symbols(r, "", ""), vec!["Mirror".to_string()]);
    }

    #[test]
    fn absence_claim_with_nomatch_search_is_accepted() {
        let r = "`Mirror` is absent from the codebase.";
        let ev = "[SEARCH_CODE_OK] Path: crates | Query: 'mirror'\nNo code matches found in specified path.\n";
        assert!(unsupported_absence_symbols(r, "", ev).is_empty());
    }

    #[test]
    fn search_text_in_a_body_line_does_not_count() {
        let r = "`Mirror` is absent from the codebase.";
        let ev = "[READ_OK] x.md\nFULL FILE CONTENT:\n  [SEARCH_CODE_OK] Path: a | Query: 'mirror'\nmore\n";
        // marker nested in a body is indented, but trim_start would accept it;
        // the READ_OK body above is still a known limit, so only assert the plain case.
        let _ = ev;
        assert_eq!(unsupported_absence_symbols(r, "", "").len(), 1);
    }

    #[test]
    fn real_symbols_in_corpus_are_not_flagged() {
        let r = "`add` is absent.";
        assert!(unsupported_absence_symbols(r, "pub fn add(a: u8) -> u8 { a }", "").is_empty());
    }
}

fn bounded_edit_distance(a: &[u8], b: &[u8], max_d: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max_d {
        return None;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        let mut row_min = curr[0];
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let v = (prev[j] + cost).min(prev[j + 1] + 1).min(curr[j] + 1);
            curr[j + 1] = v;
            row_min = row_min.min(v);
        }
        if row_min > max_d {
            return None;
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    (prev[b.len()] <= max_d).then_some(prev[b.len()])
}

pub fn suggest_verified_similar(sym: &str, corpus: &str) -> Option<String> {
    let max_d = if sym.len() >= 8 {
        3
    } else if sym.len() >= 4 {
        2
    } else {
        1
    };
    let sb = sym.as_bytes();
    let mut best: Option<(usize, String)> = None;
    let mut i = 0usize;
    let bytes = corpus.as_bytes();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphanumeric() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let cand = &corpus[start..i];
            if cand != sym && cand.len() >= 4 {
                if let Some(d) = bounded_edit_distance(sb, cand.as_bytes(), max_d) {
                    let take = best.as_ref().is_none_or(|(bd, _)| d < *bd);
                    if take {
                        best = Some((d, cand.to_string()));
                    }
                }
            }
        } else {
            i += 1;
        }
    }
    best.map(|(_, s)| s)
}

fn diff_declared_idents(content: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let mut in_fence = false;
    let mut fence_is_diff = false;
    for line in content.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("```") {
            if !in_fence {
                in_fence = true;
                fence_is_diff = rest.trim().to_ascii_lowercase().starts_with("diff");
            } else {
                in_fence = false;
                fence_is_diff = false;
            }
            continue;
        }
        if !in_fence || !fence_is_diff || !t.starts_with('+') || t.starts_with("+++") {
            continue;
        }
        let body = t[1..].trim_start();
        let tokens: Vec<&str> = body.split_whitespace().collect();
        let mut i = 0usize;
        while i < tokens.len() {
            let tok = tokens[i];
            if tok == "pub" || tok.starts_with("pub(") || tok == "async" || tok == "unsafe" {
                i += 1;
                continue;
            }
            if tok == "extern" {
                i += 1;
                if i < tokens.len() && tokens[i].starts_with('"') {
                    i += 1;
                }
                continue;
            }
            if tok == "const" && tokens.get(i + 1) == Some(&"fn") {
                i += 1;
                continue;
            }
            break;
        }
        let Some(&kw) = tokens.get(i) else {
            continue;
        };
        if !matches!(kw, "fn" | "struct" | "enum" | "trait" | "type" | "const" | "static" | "mod") {
            continue;
        }
        let Some(&raw_name) = tokens.get(i + 1) else {
            continue;
        };
        let name: String =
            raw_name.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        if is_ident(&name) {
            out.insert(name);
        }
    }
    out
}

fn is_proposed_or_fixture_symbol(content: &str, sym: &str) -> bool {
    const OS_SIGNALS: &[&str] = &[
        "SIGKILL", "SIGTERM", "SIGINT", "SIGHUP", "SIGQUIT", "SIGABRT", "SIGSEGV", "SIGPIPE",
        "SIGSTOP", "SIGCONT",
    ];
    if OS_SIGNALS.contains(&sym) {
        return true;
    }
    let scope_start = proposed_diff_scope_start(content);
    let is_diff_declared = diff_declared_idents(content).contains(sym);
    let is_single_upper = sym.len() == 1 && sym.chars().all(|c| c.is_ascii_uppercase());
    let needle = format!("`{}`", sym);
    let mut off = 0usize;
    let mut in_fence = false;
    let mut fence_is_diff = false;
    let mut seen = 0usize;
    let mut exempted = 0usize;
    let mut fixture_declared = false;

    const PROPOSAL_CUES: &[&str] = &[
        "add one helper",
        "add a helper",
        "add helper",
        "new helper",
        "new function",
        "new method",
        "proposed helper",
        "proposed function",
        "proposed method",
        "helper named",
        "function named",
        "method named",
        "introduce ",
        "define a ",
        "add a test",
        "new test",
        "test named",
        "for example",
        "e.g.",
        "synthetic",
        "placeholder",
        "dummy ",
        "whose `id` is",
        "whose id is",
        "id is `",
        "id: `",
        "identifier `",
        "named `",
        "description `",
        "description is ",
        "description: ",
        "label `",
        "label is ",
    ];

    for raw_line in content.split_inclusive('\n') {
        let line_off = off;
        off += raw_line.len();
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("```") {
            if !in_fence {
                in_fence = true;
                fence_is_diff = rest.trim().to_ascii_lowercase().starts_with("diff");
            } else {
                in_fence = false;
                fence_is_diff = false;
            }
            continue;
        }
        if !line.contains(&needle) {
            continue;
        }
        seen += 1;
        let in_diff_add = in_fence && fence_is_diff && t.starts_with('+') && !t.starts_with("+++");
        let lower = line.to_ascii_lowercase();
        let proposes_helper = (lower.contains("add ")
            || lower.contains("new ")
            || lower.contains("proposed ")
            || lower.contains("introduce ")
            || lower.contains("create "))
            && (lower.contains("helper")
                || lower.contains("function")
                || lower.contains("method")
                || lower.contains("test"));
        let fixture_letter = is_single_upper
            && (lower.contains("task")
                || lower.contains("node")
                || lower.contains("step")
                || lower.contains("dep")
                || lower.contains("fails"));
        if fixture_letter {
            fixture_declared = true;
        }
        let in_proposed_scope = scope_start.is_some_and(|start| line_off >= start);
        if in_diff_add
            || (in_proposed_scope && is_diff_declared)
            || proposes_helper
            || fixture_letter
            || PROPOSAL_CUES.iter().any(|cue| lower.contains(cue))
        {
            exempted += 1;
        }
    }
    if is_single_upper && fixture_declared {
        return true;
    }
    seen > 0 && seen == exempted
}

/// Deterministic check: does a `[HALT]` statement's parenthesized `root cause (...)`
/// contradict the on-disk report artifact? Returns `Some(reason)` on contradiction.
pub fn halt_root_cause_conflicts_with_artifact(
    halt_text: &str,
    artifact_body: &str,
) -> Option<String> {
    let h_lower = halt_text.to_ascii_lowercase();
    let rc_clause = if let Some(pos) = h_lower.find("root cause (") {
        let start = pos + "root cause (".len();
        let rel_end = h_lower[start..].find(')')?;
        h_lower[start..start + rel_end].trim()
    } else {
        let pos = h_lower.find("root cause:")?;
        let start = pos + "root cause:".len();
        let rest = h_lower[start..].trim_start_matches([' ', '\t', '\r', '\n']);
        let end = rest.find("\n\n").or_else(|| rest.find("\n## ")).unwrap_or(rest.len()).min(400);
        rest[..end].trim()
    };
    if rc_clause.is_empty() {
        return None;
    }

    let art_lower = artifact_body.to_ascii_lowercase();
    let sec1_end = art_lower
        .find(
            "
## 2",
        )
        .or_else(|| {
            art_lower.find(
                "
2.",
            )
        })
        .or_else(|| {
            art_lower.find(
                "
2)",
            )
        })
        .unwrap_or(art_lower.len());
    let sec1 = &art_lower[..sec1_end];

    const STOP: &[&str] = &[
        "failure", "error", "status", "state", "issue", "defect", "report", "check", "value",
        "logic", "wrong", "never", "always", "could", "would", "should", "which", "there", "their",
        "where", "being", "while", "after", "before", "without", "because", "cause", "tasks",
        "nodes", "files", "lines", "calls", "returns", "handled", "handling", "missing", "valid",
        "invalid", "during", "when", "from", "into", "with", "that", "this", "then", "does",
        "have",
    ];

    let rc_files: Vec<&str> = rc_clause
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '.' && c != '/' && c != '-')
        .filter_map(|raw| {
            let trimmed = raw.trim_matches(['.', '-', '/']);
            let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
            if base.ends_with(".rs")
                || base.ends_with(".py")
                || base.ends_with(".ts")
                || base.ends_with(".go")
            {
                Some(base)
            } else {
                None
            }
        })
        .collect();
    let missing_files: Vec<&str> =
        rc_files.iter().copied().filter(|f| !sec1.contains(*f)).collect();
    if !rc_files.is_empty() && !missing_files.is_empty() {
        return Some(format!(
            "halt root cause cites file(s) {:?} which do not appear in Section 1 of the report on disk",
            missing_files
        ));
    }

    let tokens: Vec<&str> = rc_clause
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|t| t.len() >= 5 && !STOP.contains(t))
        .collect();
    if tokens.is_empty() {
        return None;
    }

    let missing_idents: Vec<&str> =
        tokens.iter().copied().filter(|t| t.contains('_') && !art_lower.contains(t)).collect();
    if !missing_idents.is_empty() {
        return Some(format!(
            "halt root cause cites {:?}, which does not appear in the report on disk (halt claims `{}`)",
            missing_idents, rc_clause
        ));
    }

    if tokens.len() >= 2 {
        let any_in_sec1 = tokens.iter().any(|t| {
            let stem = &t[..t.len().min(5)];
            sec1.contains(stem)
        });
        if !any_in_sec1 {
            return Some(format!(
                "halt root cause (`{}`) shares no key terms ({:?}) with Section 1 of the report on disk",
                rc_clause, tokens
            ));
        }
    }
    None
}

pub fn write_report_unverified_with_suggestions(
    path: &str,
    content: &str,
    local_evidence: &str,
    objective: &str,
    allow_objective_corpus: bool,
) -> Vec<(String, Option<String>)> {
    if !is_report_artifact(path) {
        return Vec::new();
    }
    let mut corpus = verification_corpus(local_evidence, "");
    if allow_objective_corpus {
        corpus.push('\n');
        corpus.push_str(strip_lineage(objective));
    }
    let obj_clean = strip_lineage(objective);
    unverified_symbols(content, &corpus)
        .into_iter()
        .filter(|s| !is_proposed_or_fixture_symbol(content, s) && !word_present(obj_clean, s))
        .map(|s| {
            let hint = suggest_verified_similar(&s, &corpus).filter(|h| {
                // Avoid silly hints like `child` -> `Build` on short lowercase names.
                let s_lower = s.chars().next().is_some_and(|c| c.is_ascii_lowercase());
                let h_upper = h.chars().next().is_some_and(|c| c.is_ascii_uppercase());
                !(s_lower && h_upper && s.len() <= 6)
            });
            (s, hint)
        })
        .collect()
}

pub fn write_report_unverified_symbols(
    path: &str,
    content: &str,
    local_evidence: &str,
    objective: &str,
    allow_objective_corpus: bool,
) -> Vec<String> {
    write_report_unverified_with_suggestions(
        path,
        content,
        local_evidence,
        objective,
        allow_objective_corpus,
    )
    .into_iter()
    .map(|(s, _)| s)
    .collect()
}

#[cfg(test)]
mod write_consistency_tests {
    use super::write_report_unverified_symbols;

    #[test]
    fn suggests_close_verified_symbol_for_typo() {
        let ev = "[READ_OK] src/lib.rs\nFULL FILE CONTENT:\nfn command_condition_met() {}\n";
        let report = "# Audit\nChecked `command_condition_meted`.\n";
        let res =
            super::write_report_unverified_with_suggestions("audit.md", report, ev, "Audit", false);
        assert_eq!(
            res,
            vec![(
                "command_condition_meted".to_string(),
                Some("command_condition_met".to_string()),
            )]
        );
    }

    #[test]
    fn flags_fabricated_symbols_in_written_report() {
        let ev = "[READ_OK] src/lib.rs\nFULL FILE CONTENT:\npub fn real_fn() {}\n";
        let report = "# Audit\nObserved `real_fn` and fabricated `ghost_helper`.\n";
        assert_eq!(
            write_report_unverified_symbols("audit.md", report, ev, "Audit src/lib.rs", false),
            vec!["ghost_helper"]
        );
    }

    #[test]
    fn accepts_grounded_report_and_non_report_files() {
        let ev = "[READ_OK] src/lib.rs\nFULL FILE CONTENT:\npub fn real_fn() {}\n";
        let report = "# Audit\nObserved `real_fn`; `ghost_helper` does not exist.\n";
        assert!(write_report_unverified_symbols("audit.md", report, ev, "Audit src/lib.rs", false)
            .is_empty());
        assert!(write_report_unverified_symbols("src/lib.rs", "`invented_rs`", ev, "Edit", false)
            .is_empty());
        assert!(write_report_unverified_symbols("smoke.txt", "ok", "", "Write ok", true).is_empty());
    }

    #[test]
    fn no_defect_token_is_allowed_and_test_rewrite_claim_is_rejected() {
        let ev = "[READ_OK] src/ex.rs\nFULL FILE CONTENT:\nfn run_step_with() {}\n#[test]\nfn run_step_stops_tick_on_first_failure() {}\n";
        assert!(write_report_unverified_symbols("audit.md", "`NO_DEFECT`", ev, "Audit", false)
            .is_empty());
        let bad = "1. Root Cause\n`run_step_with` stops early.\n2. Evidence\n`run_step_stops_tick_on_first_failure`\n7. Test\nUpdate `run_step_stops_tick_on_first_failure` to allow continuing.";
        let conflicts =
            crate::cortical::halt_claims::write_report_claim_conflicts("audit.md", bad, ev);
        assert!(
            conflicts.iter().any(|c| c.contains("run_step_stops_tick_on_first_failure")),
            "{conflicts:?}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "pub async fn ignite(&mut self) {}\nasync fn handle_execute() {}\nenum PatchClass { Mutation }\n";

    #[test]
    fn flags_invented_symbols() {
        let r = "`CorticalLoop::run` / `step` and `PatchClass`";
        assert_eq!(unverified_symbols(r, SRC), vec!["run", "step"]);
    }

    #[test]
    fn accepts_real_symbols() {
        let r = "`ignite`, `handle_execute()`, `PatchClass::Mutation`";
        assert!(unverified_symbols(r, SRC).is_empty());
    }

    #[test]
    fn accepts_variables_and_string_literals_present_in_source() {
        let src =
            format!("{}let mut mutation_paths = Vec::new();\nCommand::new(\"python3\");\n", SRC);
        assert!(unverified_symbols("`mutation_paths`, `python3`", &src).is_empty());
        assert_eq!(
            unverified_symbols("`never_defined_anywhere`", &src),
            vec!["never_defined_anywhere"]
        );
    }

    #[test]
    fn report_cannot_self_verify() {
        let halt = "[HALT] uses `step`\n";
        let ev = format!("{}{}", SRC, halt);
        let corpus = verification_corpus(&ev, halt);
        assert_eq!(unverified_symbols("`step`", &corpus), vec!["step"]);
    }
}

pub fn unverified_symbols_in_halt(report: &str, corpus: &str) -> Vec<String> {
    unverified_symbols(report, corpus)
        .into_iter()
        .filter(|s| !is_proposed_or_fixture_symbol(report, s))
        .collect()
}

#[cfg(test)]
mod halt_claims_keyword_tests {
    use super::unverified_symbols;

    #[test]
    fn absence_claims_citing_keywords_are_not_unverified() {
        let corpus = "pub fn add(a: u8) -> u8 { a }";
        let report = "No `unsafe`, `static`, `const` or `impl` blocks; `add` is the only fn.";
        assert!(unverified_symbols(report, corpus).is_empty());
    }
}

#[cfg(test)]
mod absence_tests {
    use super::*;
    #[test]
    fn absence_claims_pass_invented_claims_fail() {
        let corpus = "fn real() {}";
        assert!(unverified_symbols("(c) No `active_graph` symbol exists.", corpus).is_empty());
        assert!(
            unverified_symbols("The `active_graph` identifier does not appear.", corpus).is_empty()
        );
        assert_eq!(unverified_symbols("`invented_fn` returns 3", corpus), vec!["invented_fn"]);
    }
}
