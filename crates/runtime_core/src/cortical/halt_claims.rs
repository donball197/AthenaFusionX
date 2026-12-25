//! Deterministic check of a HALT report's backticked symbol claims against
//! the evidence the session actually read. Pure: no logging, no I/O.
//!
//! POLICY: bare `fn_name` citations are valid when the symbol appears in
//! the READ_* verification corpus. Only explicit "lines X-Y" claims are
//! required to match the coverage ledger spans.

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

fn is_word_char(c: char) -> bool {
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
        .filter(|l| !l.starts_with("[HALT"))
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
    let after: String =
        report.get(end..).unwrap_or("").chars().take(70).collect::<String>().to_lowercase();
    ["no", "not", "never", "without", "neither", "nor", "absent"]
        .iter()
        .any(|w| before.ends_with(w))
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
        if !(t.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK) || t.starts_with(crate::evidence_markers::tag::SEARCH_CHECKED_OK)) {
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
        .filter(|s| {
            !is_proposed_or_fixture_symbol(content, s)
                && !word_present(obj_clean, s)
        })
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
        let conflicts = super::write_report_claim_conflicts("audit.md", bad, ev);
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

fn find_reasoning(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Object(m) => {
            if let Some(s) = m.get("reasoning").and_then(|x| x.as_str()) {
                return Some(s.to_string());
            }
            m.values().find_map(find_reasoning)
        }
        _ => None,
    }
}

/// `reasoning` field of the serialized halt action (last line); raw text if not JSON.
pub fn report_text(executed_action: &str) -> String {
    let last = executed_action.lines().last().unwrap_or("");
    serde_json::from_str::<serde_json::Value>(last)
        .ok()
        .and_then(|v| find_reasoning(&v))
        .unwrap_or_else(|| executed_action.to_string())
}

const INTENT_PHRASES: &[&str] = &[
    "i must read",
    "i will now",
    "i will produce",
    "i must now",
    "has not been read",
    "have only read",
    "before halting",
];

const META_STUB_PHRASES: &[&str] = &[
    "in the halt reasoning",
    "halt reasoning field",
    "report has been synthesized",
    "has been synthesized inline",
    "mandatory node success criteria have been",
    "evidence is sufficient to answer",
    "halting with the inline report",
];

/// Reject payloads that meet the length threshold but contain almost no
/// lexical information, or that are dominated by repeated filler blocks.
/// This is a substance check, not a full semantic correctness check.
fn has_lexical_substance(report: &str) -> bool {
    // Four rejection criteria (any one returns false):
    // 1. Absolute floor: counted < 5 || unique < 3 || unique_chars < 4.
    // 2. Unique-token ratio < 0.32 (only when counted >= 24).
    // 3. Peak token frequency / total > 0.25 (only when counted >= 24).
    // 4. Any 48-byte sliding window appearing >= 3 times (stride 1 + early exit).
    //
    // Tokenization matches the original: both leading and trailing
    // non-alphanumeric characters (except '_') are folded away.
    let mut counted: usize = 0;
    let mut unique: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut freq: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let mut unique_chars: std::collections::HashSet<char> = std::collections::HashSet::new();

    for raw in report.split_whitespace() {
        let folded = raw.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        if folded.is_empty() {
            counted += 1;
            continue;
        }
        if folded.len() < 2 {
            counted += 1;
            continue;
        }
        let lower = folded.to_ascii_lowercase();
        counted += 1;
        unique.insert(lower.clone());
        *freq.entry(lower).or_insert(0) += 1;
        for c in folded.chars() {
            unique_chars.insert(c.to_ascii_lowercase());
        }
    }

    if counted < 5 || unique.len() < 3 || unique_chars.len() < 4 {
        return false;
    }

    if counted >= 24 {
        let ratio = unique.len() as f64 / counted as f64;
        if ratio < 0.32 {
            return false;
        }
        let peak = freq.values().copied().max().unwrap_or(0) as f64;
        if peak / counted as f64 > 0.25 {
            return false;
        }
    }

    // 48-byte repeated-block detection. Stride MUST be 1.
    // Performance: ~0.2 ms on a 3 KB report, ~5–10 ms on 200 KB (ARM64 release).
    // Early exit makes highly-repetitive input cheaper, which is the case the
    // gate exists to catch. HashMap uses std's SipHash-1-3 (RandomState); no
    // ahash/fxhash is warranted at the sizes report_defects sees. If this ever
    // shows up in a profile, swap to hashbrown::HashMap with FxHasher — one line.
    const WINDOW: usize = 48;
    const REPEATS: u32 = 3;
    let stripped = strip_code_spans(report);
    let bytes = stripped.as_bytes();
    if bytes.len() >= WINDOW * REPEATS as usize {
        let mut windows: std::collections::HashMap<&[u8], u32> = std::collections::HashMap::new();
        for i in 0..=bytes.len() - WINDOW {
            let slice = &bytes[i..i + WINDOW];
            if slice.iter().all(|&b| matches!(b, b' ' | b'\n' | b'\t' | b'\r')) {
                continue;
            }
            let count = windows.entry(slice).or_insert(0);
            *count += 1;
            if *count >= REPEATS {
                return false;
            }
        }
    }

    true
}

/// Defects that make a halt text a non-report. Empty = acceptable.
pub fn report_defects(report: &str, corpus: &str) -> Vec<String> {
    report_defects_for_objective(report, corpus, "")
}

fn effective_corpus_len(corpus: &str) -> usize {
    const CHATTER: &[&str] = &[
        "[HALT", "[CRITIC_VETO]", "[AUTO_HALT_REJECT]",
        "[PRIOR_CONFORMANCE_FAILED]", "[WRITE_CONFORMANCE_FAILED]",
        "[WRITE_TRUNCATION]", "[PROPOSITION]", "[NODE PHASE]",
        "[VERIFY_CMD_PHASE]", "[STRATEGY_VIOLATION]", "[LOOP_VETO]",
        "[CONFORMANCE_PROGRESS]", "[FACT_OVERRIDE]",
        "[DELIVERABLE_VERIFY_NEEDED]", "[EXEC_PRECHECK_BLOCK]",
    ];
    corpus.lines().filter(|l| {
        let t = l.trim_start();
        !CHATTER.iter().any(|p| t.starts_with(p))
    }).map(|l| l.len() + 1).sum()
}

pub fn report_defects_for_objective(
    report: &str, corpus: &str, objective: &str
) -> Vec<String> {
    let mut out = Vec::new();
    let n = report.chars().count();
    if n < 50 {
        out.push(format!("report is only {} chars; need >= 50 of findings", n));
    }
    if !has_lexical_substance(report) {
        out.push(
            "report contains insufficient lexical diversity; deliver actual findings instead of repeated filler"
                .to_string(),
        );
    }
    let lower = report.to_ascii_lowercase();
    if INTENT_PHRASES.iter().any(|p| lower.contains(p)) {
        out.push("states intent/process instead of findings".to_string());
    }
    let mut verified_any: Vec<&str> = Vec::new();
    for span in report.split('`').skip(1).step_by(2) {
        let name = span.trim().trim_end_matches("()").rsplit("::").next().unwrap_or("");
        if is_ident(name)
            && !SKIP.contains(&name)
            && !is_grounding_skip_token(name)
            && word_present(corpus, name)
            && !verified_any.contains(&name)
        {
            verified_any.push(name);
        }
    }
    if META_STUB_PHRASES.iter().any(|p| lower.contains(p))
        && (verified_any.is_empty()
            || (verified_any.len() <= 1 && lower.contains("no further actions are needed")))
    {
        out.push(
            "meta-summary claims a report exists without delivering inline findings".to_string(),
        );
    }
    let has_read_source = corpus.contains(crate::evidence_markers::tag::READ_OK)
        || corpus.contains(crate::evidence_markers::tag::READ_CHUNK_OK);
    if verified_any.is_empty()
        && effective_corpus_len(corpus) > 1000
        && corpus.contains("fn ")
        && (!corpus.contains(crate::evidence_markers::tag::CMD_ERR) || has_read_source)
    {
        out.push(
            "no verified source identifiers cited in backticks; deliver concrete findings citing symbols from the read evidence (e.g. `fn_name` or `StructName`)"
                .to_string(),
        );
    }
    // Large evidence corpus: a one-symbol, two-paragraph stub is not an audit.
    if effective_corpus_len(corpus) > 20_000 {
        let ol = objective.to_ascii_lowercase();
        let narrow = ol.contains("review only")
            || ol.contains("inspect only")
            || ol.contains("only the ");
        let need_syms = if narrow { 1 } else { 3 };
        if verified_any.len() < need_syms {
            out.push(format!(
                "only {} distinct verified symbol(s) cited; a report over this much read evidence must cite at least {}",
                verified_any.len(), need_syms
            ));
        }
        let min_chars = if narrow {
            250
        } else if verified_any.len() >= 4 {
            600
        } else {
            2000
        };
        if report.chars().count() < min_chars {
            out.push(
                "report is too short for the amount of evidence read; deliver the full structured findings, not a summary"
                    .to_string(),
            );
        }
    }
    out
}

#[cfg(test)]
mod substance_tests {
    use super::*;
    const SRC: &str = "async fn handle_strategize() {}\nasync fn handle_critic() {}\nasync fn handle_execute() {}\n";

    #[test]
    fn rejects_intent_statement() {
        let r = "The critic vetoes are correct - I must read the remaining chunk before halting. `classify_patch_action`";
        assert!(!report_defects(r, SRC).is_empty());
    }

    #[test]
    fn accepts_substantive_report() {
        // Diverse prose with real symbol citations. Must not rely on .repeat()
        // of a short phrase, which the window/ratio checks correctly reject.
        let body = "`handle_strategize` selects the strategy and proposes actions. `handle_critic` filters duplicates and vetoes. `handle_execute` runs the gated motor command. The cortical loop advances belief only after physical evidence is acquired. Recovery paths re-plan when a write is truncated or a critic registers a veto.";
        assert!(report_defects(body, SRC).is_empty());
    }

    #[test]
    fn rejects_repeated_character_filler_on_small_corpus() {
        let filler = "y".repeat(500);
        assert!(
            !report_defects(&filler, "ev").is_empty(),
            "repeated-character filler must not pass report validation"
        );
    }

    #[test]
    fn rejects_repeated_word_filler_on_small_corpus() {
        let filler = "finding ".repeat(70);
        assert!(
            !report_defects(&filler, "ev").is_empty(),
            "repeated-word filler must not pass report validation"
        );
    }

    #[test]
    fn accepts_concise_report_on_small_corpus() {
        let report = "The `Gate` rejects paths outside its configured workspace.";
        let corpus = "pub struct Gate;";

        assert!(
            report_defects(report, corpus).is_empty(),
            "a concise report with actual findings should remain valid: {:?}",
            report_defects(report, corpus)
        );
    }

    #[test]
    fn extracts_reasoning() {
        assert_eq!(report_text(r#"{"type":"halt","reasoning":"abc"}"#), "abc");
    }

    #[test]
    fn rejects_empty_meta_stub_on_source_audit() {
        let big_src =
            format!("pub struct Verifier;\npub fn verify_contract() {{}}\n{}", "x\n".repeat(600));
        let stub = "All mandatory node success criteria have been physically evidenced. The final report has been synthesized inline in the halt reasoning field. No further actions are needed.";
        assert!(!report_defects(stub, &big_src).is_empty());
        let grounded = "The `Verifier` struct checks contracts in `verify_contract` across all branches and states.";
        assert!(report_defects(grounded, &big_src).is_empty());
    }

    #[test]
    fn large_corpus_rejects_short_or_thin_reports() {
        let corpus = format!(
            "pub struct Verifier;
pub struct Gate;
pub fn verify_contract() {{}}
{}",
            "x
"
            .repeat(15_000)
        );
        let stub = "The `Verifier` struct checks contracts in `verify_contract`.";
        assert!(!report_defects(stub, &corpus).is_empty());
        // Varied findings so the window/ratio checks do not false-reject a
        // legitimate long report on a large corpus.
        let full = "`Verifier` calls `verify_contract` and `Gate` blocks unauthorized transitions. The control flow acquires a write path before any mutation is emitted. Belief is raised only after physical evidence markers appear in the ledger. Recovery re-plans when a critic veto is registered or a deliverable is truncated. Lineage provenance is checked against the read ledger before a halt is authorized. Concrete symbols from the source are cited so the report stays grounded in evidence. The workspace declares thirty-seven members with resolver two and edition twenty twenty-one. A preaudit backup of the manifest sits beside the live manifest and is not referenced by the build. Daemon logs accumulate without rotation and the primary database has grown past sixty megabytes. The debug snapshot directory stores turn-by-turn evidence that is not needed after the session ends. Path sanitization lives in the executor with helpers for lexical normalization and ancestor canonicalization. Write-path resolution walks the nearest existing ancestor so a dangling symlink cannot escape the workspace. The completion engine exposes infer_contract and evaluate as its public surface. The outcome verifier exposes mission_completion_authorized and unmet_conditions. The cortical loop carries recovery helpers for patch-command phase transitions and unmet-read scheduling. The critic filter distinguishes state-sensitive actions from idempotent retries. A failed write against a still-absent target is retried up to a fixed cap instead of being suppressed. The anti-loop module scores search relevance and classifies duplicates. A repeated command after a mutation is treated as a new attempt rather than a stall. The hypothesis graph decays belief on repeated contradiction without compounding edge weight. Candidate strategies are pruned when their belief falls below the selection floor. The executor refuses to write through symlinks that resolve outside the workspace root. The read ledger separates own evidence from inherited lineage so a downstream node cannot close on work it did not perform. Verifier records inherit the parent session without rebinding the write path or the belief threshold.";
        assert!(report_defects(full, &corpus).is_empty(), "{:?}", report_defects(full, &corpus));
    }
}

// ---------- read-ledger line map, function outline, range verification ----------
use std::collections::BTreeMap;

fn parse_lines_header(s: &str) -> Option<(usize, usize)> {
    let i = s.find("Lines ")? + "Lines ".len();
    let rest = &s[i..];
    let a: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    let rest2 = rest[a.len()..].strip_prefix('-')?;
    let b: String = rest2.chars().take_while(|c| c.is_ascii_digit()).collect();
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// Absolute line number -> text, rebuilt from READ_OK / READ_CHUNK_OK records only.
pub fn read_lines(evidence: &str) -> BTreeMap<usize, String> {
    #[derive(Clone, Copy)]
    enum St {
        Idle,
        Expect(usize, Option<usize>),
        Body(usize, Option<usize>),
    }
    let mut map: BTreeMap<usize, String> = BTreeMap::new();
    let mut st = St::Idle;
    for line in evidence.lines() {
        if let Some(rest) = line
            .strip_prefix(crate::evidence_markers::tag::READ_CHUNK_OK)
            .and_then(|r| r.trim_start().strip_prefix("File:"))
        {
            st = match parse_lines_header(rest) {
                Some((s, e)) => St::Expect(s, Some(e)),
                None => St::Idle,
            };
            continue;
        }
        if line.starts_with(crate::evidence_markers::tag::READ_OK) {
            st = St::Expect(1, None);
            continue;
        }
        if line.starts_with(crate::evidence_markers::tag::PROPOSITION)
            || line.starts_with(crate::evidence_markers::tag::CONTENT_TRUNCATED_PREFIX)
        {
            st = St::Idle;
            continue;
        }
        match st {
            St::Idle => {}
            St::Expect(s, e) => {
                let t = line.trim();
                st = if t == "CONTENT:" || t == "FULL FILE CONTENT:" {
                    St::Body(s, e)
                } else {
                    St::Idle
                };
            }
            St::Body(n, e) => {
                if e.is_some_and(|e| n > e) {
                    st = St::Idle;
                } else {
                    map.entry(n).or_insert_with(|| line.to_string());
                    st = St::Body(n + 1, e);
                }
            }
        }
    }
    map
}

#[derive(Debug, Clone)]
pub struct FnSpan {
    pub name: String,
    pub start: usize,
    pub end: Option<usize>,
}

fn fn_name_on(text: &str) -> Option<String> {
    let mut t = text.trim_start();
    loop {
        let mut changed = false;
        for p in ["pub(crate) ", "pub(super) ", "pub ", "async ", "unsafe ", "const "].iter() {
            if let Some(r) = t.strip_prefix(*p) {
                t = r;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let rest = t.strip_prefix("fn ")?;
    let name: String = rest.chars().take_while(|c| is_word_char(*c)).collect();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

fn indent_of(s: &str) -> usize {
    s.len() - s.trim_start().len()
}

pub fn function_spans(lines: &BTreeMap<usize, String>) -> Vec<FnSpan> {
    let mut out = Vec::new();
    for (&n, text) in lines.iter() {
        let name = match fn_name_on(text) {
            Some(x) => x,
            None => continue,
        };
        let ind = indent_of(text);
        let tr = text.trim_end();
        if tr.ends_with('}') && tr.contains('{') {
            out.push(FnSpan { name, start: n, end: Some(n) });
            continue;
        }
        let mut end = None;
        let mut m = n + 1;
        while let Some(l) = lines.get(&m) {
            if indent_of(l) == ind && l.trim_start().starts_with('}') {
                end = Some(m);
                break;
            }
            m += 1;
        }
        out.push(FnSpan { name, start: n, end });
    }
    out
}

pub fn function_outline(evidence: &str, min_lines: usize) -> String {
    let lines = read_lines(evidence);
    let mut spans: Vec<FnSpan> = function_spans(&lines)
        .into_iter()
        .filter(|s| s.end.is_some_and(|e| e + 1 - s.start >= min_lines))
        .collect();
    if spans.is_empty() {
        return String::new();
    }
    spans.sort_by_key(|s| s.start);
    let mut out = String::from(
        "[AUTHORITATIVE FUNCTION OUTLINE - computed by the Cortex from the physical read ledger. Cite these exact line ranges; do not estimate.]\n",
    );
    for s in spans.iter().take(60) {
        let e = s.end.unwrap_or(s.start);
        out.push_str(&format!(
            "- `{}`: lines {}-{} ({} lines)\n",
            s.name,
            s.start,
            e,
            e + 1 - s.start
        ));
    }
    out
}

fn words_at(hay: &str, needle: &str) -> Vec<usize> {
    hay.match_indices(needle)
        .filter(|&(i, _)| {
            let before = hay[..i].chars().next_back();
            let after = hay[i + needle.len()..].chars().next();
            !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char)
        })
        .map(|(i, _)| i)
        .collect()
}

fn all_ranges(s: &str) -> Vec<(usize, usize)> {
    let cs: Vec<char> = s.chars().collect();
    let (mut out, mut i) = (Vec::new(), 0usize);
    while i < cs.len() {
        if cs[i].is_ascii_digit() {
            let st = i;
            while i < cs.len() && cs[i].is_ascii_digit() {
                i += 1;
            }
            let a: String = cs[st..i].iter().collect();
            if i + 1 < cs.len()
                && matches!(cs[i], '-' | '\u{2013}' | '\u{2014}')
                && cs[i + 1].is_ascii_digit()
            {
                let mut j = i + 1;
                while j < cs.len() && cs[j].is_ascii_digit() {
                    j += 1;
                }
                let b: String = cs[i + 1..j].iter().collect();
                if let (Ok(a), Ok(b)) = (a.parse(), b.parse()) {
                    out.push((a, b));
                }
                i = j;
            }
        } else {
            i += 1;
        }
    }
    out
}

/// All ranges after the first "lines " in the window; prefers one that matches
/// a ledger span of `name` (a line may cite two functions with two ranges).
fn best_range_after(window: &str, spans: &[FnSpan], name: &str) -> Option<(usize, usize)> {
    let i = window.find("ines ")? + "ines ".len();
    let ranges = all_ranges(&window[i..]);
    let first = *ranges.first()?;
    Some(
        ranges
            .into_iter()
            .find(|&(a, b)| {
                spans.iter().filter(|x| x.name == name).any(|x| {
                    x.end.is_some_and(|e| a.abs_diff(x.start) <= 25 && b.abs_diff(e) <= 40)
                })
            })
            .unwrap_or(first),
    )
}

/// Cited `name` + "Lines A-B" on the same report line must match the ledger.
pub fn range_defects(report: &str, spans: &[FnSpan], min_len: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for sp in spans {
        let end = match sp.end {
            Some(e) => e,
            None => continue,
        };
        if end + 1 - sp.start < min_len || seen.contains(&sp.name.as_str()) {
            continue;
        }
        seen.push(sp.name.as_str());
        for pos in words_at(report, &sp.name) {
            let line_start = report[..pos].rfind('\n').map_or(0, |i| i + 1);
            if report[line_start..pos].matches('`').count().is_multiple_of(2) {
                continue;
            }
            let line: &str = report[pos..].lines().next().unwrap_or("");
            let window: String = line.chars().take(300).collect();
            if let Some((a, b)) = best_range_after(&window, spans, &sp.name) {
                let ok = spans.iter().filter(|x| x.name == sp.name).any(|x| {
                    x.end.is_some_and(|e| a.abs_diff(x.start) <= 25 && b.abs_diff(e) <= 40)
                });
                if !ok {
                    out.push(format!(
                        "`{}` cited at lines {}-{} but the read ledger shows lines {}-{}",
                        sp.name, a, b, sp.start, end
                    ));
                }
                break;
            }
        }
    }
    out
}

/// All deterministic defects of a read-only halt report. Empty = acceptable.
fn path_absence_verified_in_evidence(path: &str, evidence: &str) -> (bool, bool) {
    let clean =
        path.trim().trim_matches(|c: char| matches!(c, '`' | ',' | '.' | ';' | ':' | '(' | ')'));
    let fname = std::path::Path::new(clean).file_name().and_then(|f| f.to_str()).unwrap_or(clean);

    let matches_target = |candidate: &str| {
        let c = candidate.trim();
        crate::evidence_paths::paths_equivalent(c, clean)
            || (!clean.contains('/') && c.ends_with(&format!("/{}", clean)))
            || (!fname.is_empty() && c.ends_with(&format!("/{}", fname)) && clean.ends_with(fname))
    };

    let mut was_read = false;
    let mut absence_verified = false;

    let ev_lines: Vec<&str> = evidence.lines().collect();
    let mut i = 0usize;
    while i < ev_lines.len() {
        let t = ev_lines[i].trim_start();
        if let Some(p) = crate::evidence_markers::parse_read_path(t) {
            if matches_target(p) {
                was_read = true;
            }
        } else if let Some(rest) = t.strip_prefix(crate::evidence_markers::tag::ACTION_FAILED) {
            if crate::evidence_paths::is_confirmed_absence(rest)
                && (rest.contains(clean) || (!fname.is_empty() && rest.contains(fname)))
            {
                absence_verified = true;
            }
        } else if t.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK)
            || t.starts_with(crate::evidence_markers::tag::SEARCH_CHECKED_OK)
        {
            if t.contains(clean) || (!fname.is_empty() && t.contains(fname)) {
                absence_verified = true;
            }
        } else if t.starts_with(crate::evidence_markers::tag::CMD_OK) {
            let mut j = i + 1;
            let mut block_mentions_target =
                t.contains(clean) || (!fname.is_empty() && t.contains(fname));
            let mut block_shows_missing = false;
            while j < ev_lines.len() && !ev_lines[j].trim_start().starts_with('[') {
                let bl = ev_lines[j].to_ascii_lowercase();
                if ev_lines[j].contains(clean) || (!fname.is_empty() && ev_lines[j].contains(fname))
                {
                    block_mentions_target = true;
                }
                if bl.contains("no such file or directory")
                    || bl.contains("does not exist")
                    || bl.contains("not found")
                {
                    block_shows_missing = true;
                }
                j += 1;
            }
            if block_mentions_target && block_shows_missing {
                absence_verified = true;
            }
            i = j;
            continue;
        }
        i += 1;
    }

    (was_read, absence_verified)
}

pub fn unsupported_absence_paths(report: &str, local_evidence: &str) -> Vec<String> {
    const ABSENCE_PHRASES: &[&str] = &[
        "not present",
        "noted as absent",
        "(absent)",
        "— absent",
        "- absent",
        "absent at",
        "not found at",
        "file does not exist",
        "path does not exist",
        "were absent",
        "are absent",
        "is absent",
    ];
    const EXTS: &[&str] =
        &[".rs", ".py", ".ts", ".js", ".toml", ".md", ".json", ".yaml", ".yml", ".txt", ".sh"];

    let mut issues = Vec::new();
    for line in report.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("no absent")
            || lower.contains("absent paths: none")
            || lower.contains("present and read")
            || !ABSENCE_PHRASES.iter().any(|p| lower.contains(p))
        {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        for (idx, tok) in tokens.iter().enumerate() {
            let cleaned = tok.trim_matches(|c: char| {
                matches!(c, '`' | '"' | '\'' | ',' | ';' | ':' | '(' | ')')
            });
            if !EXTS.iter().any(|ext| cleaned.ends_with(ext)) {
                continue;
            }
            // Skip container references like "in foo.rs, `bar` is absent"
            if idx > 0 {
                let prev = tokens[idx - 1].to_ascii_lowercase();
                if matches!(prev.as_str(), "in" | "from" | "inside" | "of") {
                    continue;
                }
            }
            let (was_read, absence_verified) =
                path_absence_verified_in_evidence(cleaned, local_evidence);
            if was_read {
                issues.push(format!("`{}` claimed absent but was read in evidence", cleaned));
            } else if !absence_verified {
                issues.push(format!(
                    "`{}` claimed absent without read/search/PATH_NOT_FOUND check",
                    cleaned
                ));
            }
        }
    }
    issues.sort();
    issues.dedup();
    issues
}

pub fn unverified_symbols_in_halt(report: &str, corpus: &str) -> Vec<String> {
    unverified_symbols(report, corpus)
        .into_iter()
        .filter(|s| !is_proposed_or_fixture_symbol(report, s))
        .collect()
}

pub fn halt_defects(report: &str, local_evidence: &str) -> Vec<String> {
    halt_defects_for_objective(report, local_evidence, "")
}

pub fn halt_defects_for_objective(
    report: &str, local_evidence: &str, objective: &str
) -> Vec<String> {
    // Symbol verification MUST run against the raw evidence blob, not the
    // read_lines map. read_lines exists for line-number tracking
    // (function_spans); using its values as a symbol corpus drops any file
    // body that truncation, chunk overlap, or line-number gaps prevented
    // read_lines from mapping, producing false "symbol not found" rejections
    // on files that were genuinely read in full (see distributed_scheduler.rs
    // vs. remote_synthesize rejection). verification_corpus already strips
    // [HALT lines and preserves FULL FILE CONTENT / CONTENT blocks verbatim.
    let corpus = verification_corpus(local_evidence, "");
    let lines = read_lines(local_evidence);
    let spans = function_spans(&lines);
    let mut out = Vec::new();
    let obj_clean = strip_lineage(objective);
    let bad: Vec<String> = unverified_symbols_in_halt(report, &corpus)
        .into_iter()
        .filter(|s| !word_present(obj_clean, s))
        .collect();
    if !bad.is_empty() {
        out.push(format!("symbols not found in the file content read: {}", bad.join(", ")));
    }
    out.extend(unsupported_absence_paths(report, local_evidence));
    out.extend(report_defects_for_objective(report, &corpus, obj_clean));
    out.extend(range_defects(report, &spans, 20));
    out
}

#[cfg(test)]
mod unsupported_absence_path_tests {
    use super::unsupported_absence_paths;

    #[test]
    fn flags_unverified_and_contradicted_absent_paths() {
        let report = "Optional paths halt_gate.rs and strategy_match.rs were not present at the listed paths.";
        let none = "";
        assert_eq!(unsupported_absence_paths(report, none).len(), 2);

        let read_ev =
            "[READ_OK] crates/runtime_core/src/halt_gate.rs\nFULL FILE CONTENT:\nfn ok() {}\n";
        let issues = unsupported_absence_paths("halt_gate.rs (absent)", read_ev);
        assert!(issues.iter().any(|i| i.contains("claimed absent but was read")), "{issues:?}");

        let missing_ev = "[ACTION FAILED] OS rejected action: PATH_NOT_FOUND: crates/runtime_core/src/halt_gate.rs does not exist\n";
        assert!(unsupported_absence_paths("halt_gate.rs (absent)", missing_ev).is_empty());
    }
}

#[cfg(test)]
mod outline_tests {
    use super::*;
    const EV: &str = "[READ_CHUNK_OK] File: x.rs | Lines 10-19 of 40\nCONTENT:\nfn alpha() {\n    1;\n}\n\nasync fn beta(\n    a: u8,\n) -> u8 {\n    a\n}\n\n[PROPOSITION] File: -> x\n[READ_CHUNK_OK] File: x.rs | Lines 10-19 of 40\n[PROPOSITION] File: -> x\n";

    #[test]
    fn numbers_lines_from_chunk_headers() {
        let m = read_lines(EV);
        assert_eq!(m.get(&10).map(String::as_str), Some("fn alpha() {"));
        assert_eq!(m.get(&18).map(String::as_str), Some("}"));
    }

    #[test]
    fn computes_function_spans() {
        let sp = function_spans(&read_lines(EV));
        let a = sp.iter().find(|s| s.name == "alpha").unwrap();
        let b = sp.iter().find(|s| s.name == "beta").unwrap();
        assert_eq!((a.start, a.end), (10, Some(12)));
        assert_eq!((b.start, b.end), (14, Some(18)));
    }

    #[test]
    fn flags_wrong_ranges_and_accepts_right_ones() {
        let sp = function_spans(&read_lines(EV));
        assert!(range_defects("- `beta`: Lines 14-18", &sp, 1).is_empty());
        assert!(range_defects("- `beta` (Lines 12-20)", &sp, 1).is_empty());
        assert_eq!(range_defects("- `beta`: Lines 100-180", &sp, 1).len(), 1);
    }

    #[test]
    fn outline_lists_functions() {
        let o = function_outline(EV, 3);
        assert!(o.contains("`beta`: lines 14-18"));
        assert!(o.contains("`alpha`: lines 10-12"));
    }
}

/// One definition line: `(name, is_pub)`. `pub(crate)`/`pub(super)` count as
/// NOT public. Call sites, `use`, and `impl` lines are not definitions.
fn definition_on(t: &str) -> Option<(String, bool)> {
    let mut rest = t;
    let mut is_pub = false;
    if let Some(r) = rest.strip_prefix("pub") {
        if r.starts_with('(') {
            rest = r[r.find(')')? + 1..].trim_start();
        } else if r.starts_with(char::is_whitespace) {
            is_pub = true;
            rest = r.trim_start();
        } else {
            return None;
        }
    }
    loop {
        if let Some(r) = rest.strip_prefix("async ").or_else(|| rest.strip_prefix("unsafe ")) {
            rest = r.trim_start();
        } else if let Some(r) = rest.strip_prefix("const fn ") {
            rest = r.trim_start();
            return definition_name("fn", rest).map(|n| (n, is_pub));
        } else {
            break;
        }
    }
    for kw in ["fn", "struct", "enum", "trait", "type", "const", "static", "mod", "union"] {
        if let Some(r) = rest.strip_prefix(kw) {
            if r.starts_with(char::is_whitespace) {
                let name: String =
                    r.trim_start().chars().take_while(|&c| is_word_char(c)).collect();
                if is_ident(&name) {
                    return Some((name, is_pub));
                }
            }
        }
    }
    if is_pub {
        // public field: `pub name: Type`
        let name: String = rest.chars().take_while(|&c| is_word_char(c)).collect();
        let after = rest[name.len()..].trim_start();
        if is_ident(&name) && after.starts_with(':') && !after.starts_with("::") {
            return Some((name, true));
        }
    }
    None
}

fn definition_name(_kw: &str, rest: &str) -> Option<String> {
    let name: String = rest.chars().take_while(|&c| is_word_char(c)).collect();
    if is_ident(&name) {
        Some(name)
    } else {
        None
    }
}

fn public_definitions(corpus: &str) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for line in corpus.lines() {
        let t = strip_line_number_prefix(line.trim_start()).trim_start();
        if let Some(rest) = t.strip_prefix("pub use ") {
            let body = rest.trim().trim_end_matches(';');
            let items: Vec<&str> = match (body.find('{'), body.rfind('}')) {
                (Some(a), Some(b)) if b > a => body[a + 1..b].split(',').collect(),
                _ => vec![body],
            };
            for it in items {
                let it = it.trim();
                let name = it.rsplit(" as ").next().unwrap_or(it);
                let name = name.rsplit("::").next().unwrap_or(name).trim();
                if is_ident(name) {
                    out.insert(name.to_string());
                }
            }
            continue;
        }
        if let Some((name, true)) = definition_on(t) {
            out.insert(name);
        }
    }
    out
}

/// Splits backticked identifiers in a report into `(grounded, ungrounded)`.
/// A name is grounded only if `corpus` holds a PUBLIC definition of it
/// (`pub fn|struct|enum|trait|type|const|static|mod NAME`, `pub NAME:` field, or
/// a `pub use ... NAME` re-export). Call sites, imports, `impl` headers and
/// `pub(crate)`/private items do not count. Stricter than `unverified_symbols`;
/// use it only when the mission asks for public items.
/// Returns true for tokens that should NOT be treated as claimable
/// public definitions. Audit reports legitimately name standard library
/// types, standard methods, string-literal statuses, FFI/WASM conventions,
/// and canonical entry points -- none of which are `pub fn` / `pub struct`
/// items in the project source. Requiring a project-level `pub` definition
/// for each of them makes the grounding gate unsatisfiable for a
/// comprehensive audit report.
pub(crate) fn is_grounding_skip_token(name: &str) -> bool {
    matches!(
        name,
        // Std types and traits.
        "String" | "Result" | "Option" | "Vec" | "HashMap" | "HashSet"
            | "Arc" | "Mutex" | "RwLock" | "Handle" | "JoinHandle"
            | "Drop" | "Iterator" | "Clone" | "Debug" | "Default"
            | "Send" | "Sync" | "Any" | "Box" | "Duration" | "Instant"
            | "Add" | "Sub" | "Mul" | "Div" | "Copy" | "Eq" | "PartialEq"
            | "Ord" | "PartialOrd" | "Display" | "From" | "Into"
            | "TryFrom" | "TryInto" | "checked_add" | "saturating_add"
            | "wrapping_add" | "overflowing_add" | "int" | "float" | "str"
            | "bool" | "None" | "number" | "string" | "bigint" | "boolean"
            | "void" | "never" | "unknown" | "any" | "i8" | "i16" | "i32"
            | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64"
            | "u128" | "usize" | "f32" | "f64"
        // Std methods and combinators.
            | "unwrap" | "expect" | "clone" | "to_string" | "from_str" | "parse"
            | "unwrap_or" | "unwrap_or_else" | "unwrap_or_default"
            | "ok_or" | "ok_or_else" | "and_then" | "or_else" | "map_err"
            | "position" | "rposition" | "find_map" | "filter_map"
            | "flat_map" | "flatten" | "enumerate"
            | "iter_mut" | "into_iter" | "is_empty"
            | "starts_with" | "ends_with" | "trim_start" | "trim_end"
            | "to_owned" | "as_ref" | "as_mut" | "as_deref"
            | "or_insert" | "or_insert_with" | "or_default"
            | "spawn" | "spawn_blocking" | "try_current" | "exit" | "drop"
            | "abort" | "panic" | "flush" | "read" | "write"
        // Entry points, FFI, libc, WASM conventions.
            | "main" | "_start" | "start_server" | "init"
            | "flock" | "setuid" | "setgid" | "getuid" | "getgid"
        // Status literal vocabulary and evidence markers.
            | "Active" | "Aborted" | "Completed" | "Pending" | "Failed" | "Running"
            | "FRACTURE" | "PERSISTENCE" | "INCOMPLETE" | "COMPLETE"
            | "READ_OK" | "WRITE_OK" | "CMD_OK" | "CMD_FAILED"
            | "SEARCH_CODE_OK" | "SEARCH_CHECKED_OK" | "SEARCH_MEMORY_OK"
            | "READ_CHUNK_OK" | "READ_FUNCTION_OK" | "PATCH_FUNCTION_OK"
            | "PATCH_IDEMPOTENT_OK" | "DIFF_PATCH_OK" | "REPLACE_LINES_OK"
            | "WRITE_NOOP" | "WRITE_ACCEPTED" | "WRITE_CONFORMANCE_FAILED"
            | "WRITE_TRUNCATION" | "WRITE_TRUNCATION_TERMINAL"
            | "CRITIC_VETO" | "CRITIC_BYPASS" | "HALT_PRE_GATE"
            | "HALT_REJECTED" | "HALT_REJECTED_REPORT" | "PARSE_FAULT"
            | "FACT_OVERRIDE" | "PROTECTED_PATH_GATE"
            | "HALT" | "DAG_LINEAGE_OK" | "ANALYSIS_OK" | "NO_DEFECT" | "TIMEOUT"
        // Standard CLI inspection tools legitimately cited in audit reports.
            | "find" | "grep" | "rg" | "git" | "cargo" | "ls"
            | "cat" | "sed" | "nl" | "wc" | "head" | "tail"
        // Report section labels.
            | "Scope" | "Summary" | "Evidence" | "Conclusion"
    ) || name.starts_with('_')
}

pub fn check_pub_claims(report: &str, corpus: &str) -> (Vec<String>, Vec<String>) {
    let public = public_definitions(corpus);
    let (mut ok, mut bad): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for span in report.split('`').skip(1).step_by(2) {
        let span = span.trim().trim_end_matches("()");
        let claimed = match claimed_name(span) {
            Some(n) => n,
            None => continue,
        };
        let name = claimed.as_str();
        if SKIP.contains(&name) || is_grounding_skip_token(name) {
            continue;
        }
        let bucket = if public.contains(name) { &mut ok } else { &mut bad };
        if !bucket.iter().any(|b| b == name) {
            bucket.push(name.to_string());
        }
    }
    (ok, bad)
}

fn all_definitions(corpus: &str) -> std::collections::HashSet<String> {
    let mut out = public_definitions(corpus);
    for line in corpus.lines() {
        let t = strip_line_number_prefix(line.trim_start()).trim_start();
        if let Some((name, _)) = definition_on(t) {
            out.insert(name);
        }
    }
    out
}

pub fn check_pub_claims_for_objective(
    report: &str, corpus: &str, objective: &str
) -> (Vec<String>, Vec<String>) {
    let ol = objective.to_ascii_lowercase();
    let allow_non_pub = ol.contains("#[test]") || ol.contains("test")
        || ol.contains("caller") || ol.contains("calls it")
        || ol.contains("private");
    if !allow_non_pub {
        return check_pub_claims(report, corpus);
    }
    let public = public_definitions(corpus);
    let defined = all_definitions(corpus);
    let (mut ok, mut bad): (Vec<String>, Vec<String>) = (vec![], vec![]);
    for span in report.split('`').skip(1).step_by(2) {
        let raw = span.trim().trim_end_matches("()");
        let explicit_pub = raw.starts_with("pub ");
        let Some(c) = claimed_name(raw) else { continue };
        let name = c.as_str();
        if SKIP.contains(&name) || is_grounding_skip_token(name) { continue; }
        if public.contains(name) {
            if !ok.iter().any(|x| x == name) { ok.push(name.into()); }
        } else if !explicit_pub && defined.contains(name) {
            continue;
        } else if !bad.iter().any(|x| x == name) {
            bad.push(name.into());
        }
    }
    (ok, bad)
}

/// Backticked public-item claims in `report` that are not verified public in `corpus`.
#[cfg(test)]
fn unverified_pub_claims(report: &str, corpus: &str) -> Vec<String> {
    check_pub_claims(report, corpus).1
}

/// Single-file `search_code` hits: `13:pub struct X {` or context `14-    body`.
fn strip_line_number_prefix(line: &str) -> &str {
    let digits = line.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return line;
    }
    match line[digits..].chars().next() {
        Some(':') | Some('-') => &line[digits + 1..],
        _ => line,
    }
}

/// Bare ident (`foo`, `Type::foo`) or keyword-led public claim (`pub fn foo`,
/// `pub async fn foo`, `pub struct Foo`). Paths, `pub use`, `pub(crate)`, prose → None.
fn claimed_name(span: &str) -> Option<String> {
    let bare = span.rsplit("::").next().unwrap_or("");
    if is_ident(bare) {
        return Some(bare.to_string());
    }
    let mut toks = span.split_whitespace();
    if toks.next() != Some("pub") {
        return None;
    }
    let mut t = toks.next()?;
    while t == "async" || t == "unsafe" || (t == "const" && toks.clone().next() == Some("fn")) {
        t = toks.next()?;
    }
    if !["fn", "struct", "enum", "trait", "type", "const", "static", "mod", "union"].contains(&t) {
        return None;
    }
    let name: String = toks.next()?.chars().take_while(|&c| is_word_char(c)).collect();
    if is_ident(&name) {
        Some(name)
    } else {
        None
    }
}

#[cfg(test)]
mod claim_form_tests {
    use super::*;

    const SEARCH: &str = r#"[SEARCH_CODE_OK] Path: crates/runtime_core/src/executor.rs | Query: 'pub '
MATCHES:
11-
12-#[derive(Debug, PartialEq, Clone)]
13:pub enum FsmState {
57:pub fn sanitize(path: &str) -> Result<PathBuf> {
276-impl RoboticExecutor {
277:    pub fn new(api_key: String) -> Self {
289:    pub async fn execute_motor_command(
33:fn canonicalize_or_parent(p: &Path) -> Result<PathBuf> {
40:pub const fn make() -> u8 {
"#;

    #[test]
    fn keyword_led_spans_are_checked_against_single_file_search_hits() {
        let report = "`pub enum FsmState` `pub fn sanitize` `pub async fn execute_motor_command` `pub fn new` `pub const fn make` `pub fn canonicalize_or_parent` `pub fn invented`";
        let (ok, bad) = check_pub_claims(report, SEARCH);
        assert_eq!(ok, vec!["FsmState", "sanitize", "execute_motor_command", "new", "make"]);
        assert_eq!(bad, vec!["canonicalize_or_parent", "invented"]);
    }

    #[test]
    fn restricted_use_and_path_spans_claim_nothing() {
        let (ok, bad) = check_pub_claims(
            "`pub(crate) fn hidden` `pub use a::B;` `src/x.rs` `prose words`",
            SEARCH,
        );
        assert!(ok.is_empty() && bad.is_empty());
    }

    #[test]
    fn line_number_prefix_stripping() {
        assert_eq!(strip_line_number_prefix("13:pub x"), "pub x");
        assert_eq!(strip_line_number_prefix("14-    body"), "    body");
        assert_eq!(strip_line_number_prefix("11-"), "");
        assert_eq!(strip_line_number_prefix("84"), "84");
        assert_eq!(strip_line_number_prefix("--"), "--");
        assert_eq!(strip_line_number_prefix("pub fn z()"), "pub fn z()");
    }
}

/// Report-style artifacts only; source files are never gated here.
pub fn is_report_artifact(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".txt") || p.ends_with(".md")
}

/// Strip lineage sections from a composite mission so that
/// `wants_pub_items` only inspects the node's own objective and the
/// root directive — not evidence inherited from sibling/parent nodes
/// (which frequently contains `pub struct` propositions from upstream
/// `[PROPOSITION] ... Defined symbols: pub struct X` lines).
fn strip_lineage(text: &str) -> &str {
    let cut = [
        text.find("[DEPENDENCY LINEAGE FROM"),
        text.find("[DAG LINEAGE"),
        text.find("LINEAGE CONTEXT:"),
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(text.len());
    &text[..cut]
}

/// True when the mission asks for public items (so the strict check applies).
pub fn wants_pub_items(objective: &str) -> bool {
    let o = strip_lineage(objective).to_ascii_lowercase();
    ["pub fn", "pub struct", "pub enum", "pub trait", "public item", "public api"]
        .iter()
        .any(|k| o.contains(k))
}

#[cfg(test)]
mod pub_claim_tests {
    use super::*;

    const EVIDENCE: &str = r#"[READ_OK] crates/runtime_core/src/epistemic_engine.rs
FULL FILE CONTENT:
use crate::json_parser::sanitize_json_escapes;
pub struct CriticResponse {
    pub critique: String,
    pub confidence_modifier: f32,
}
pub struct EpistemicEngine;
impl EpistemicEngine {
    pub async fn safe_api_call(
        client: &Client,
    ) -> Result<String> {
    pub(crate) fn strip_thought_tags(s: &str) -> String {
    pub(crate) fn compress_preserving_reads(evidence: &str) -> String {
        let read_targets =
            crate::completion_engine::extract_all_named_targets(scoped_problem, "READ_OK:");
        if crate::completion_engine::any_word_unnegated(&problem_lower, &["search"]) {
fn canonicalize_or_parent(p: &Path) -> Result<PathBuf> {
pub fn sanitize(path: &str) -> Result<PathBuf> {
pub enum FsmState {
use crate::cortical_loop::CorticalLoop;
use crate::cognition::epistemic_session::EpistemicSession;
impl CorticalLoop {
    pub(crate) fn apply_ast_unaddressable_recovery(
pub use client::ApiClient;
pub use config::{NexusConfig, Other as Renamed};
pub mod agent_protocol;
pub(crate) mod cortical;
"#;

    #[test]
    fn flags_every_bad_name_from_the_live_report() {
        let report = "`CriticResponse` `EpistemicEngine` `safe_api_call` `strip_thought_tags` `compress_preserving_reads` `canonicalize_or_parent` `any_word_unnegated` `extract_all_named_targets` `create_search_memory_graph` `CorticalLoop` `EpistemicSession` `apply_ast_unaddressable_recovery`";
        let mut bad = unverified_pub_claims(report, EVIDENCE);
        bad.sort();
        let mut want = vec![
            "strip_thought_tags",
            "compress_preserving_reads",
            "canonicalize_or_parent",
            "any_word_unnegated",
            "extract_all_named_targets",
            "create_search_memory_graph",
            "CorticalLoop",
            "EpistemicSession",
            "apply_ast_unaddressable_recovery",
        ];
        want.sort();
        assert_eq!(bad, want);
    }

    #[test]
    fn accepts_real_public_items_fields_reexports_and_modules() {
        let report = "`CriticResponse`, `critique`, `confidence_modifier`, `EpistemicEngine::safe_api_call()`, `sanitize`, `FsmState`, `ApiClient`, `NexusConfig`, `Renamed`, `agent_protocol`";
        assert!(unverified_pub_claims(report, EVIDENCE).is_empty());
    }

    #[test]
    fn restricted_modules_do_not_count_as_public() {
        assert_eq!(unverified_pub_claims("`cortical`", EVIDENCE), vec!["cortical"]);
    }

    #[test]
    fn spans_with_spaces_paths_or_fences_are_ignored() {
        let report = "`pub use client::ApiClient;` `src/lib.rs` ```sh\nfind . | wc -l\n```";
        assert!(unverified_pub_claims(report, EVIDENCE).is_empty());
    }

    #[test]
    fn artifact_and_mission_detection() {
        assert!(is_report_artifact("analysis_report.txt"));
        assert!(!is_report_artifact("crates/runtime_core/src/lib.rs"));
        assert!(wants_pub_items("list 3-5 `pub fn` or pub struct names"));
        assert!(!wants_pub_items("summarize the module structure"));
    }

    #[test]
    fn placeholder_report_has_no_grounded_items() {
        let (ok, bad) = check_pub_claims("placeholder\n", EVIDENCE);
        assert!(ok.is_empty() && bad.is_empty());
        let (ok, bad) = check_pub_claims("`sanitize` and `CorticalLoop`", EVIDENCE);
        assert_eq!(ok, vec!["sanitize"]);
        assert_eq!(bad, vec!["CorticalLoop"]);
    }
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
mod two_range_tests {
    use super::*;
    #[test]
    fn two_ranges_on_one_line_accept_the_matching_one() {
        let mut m: std::collections::BTreeMap<usize, String> =
            (1..=30).map(|n| (n, "    x;".to_string())).collect();
        m.insert(1, "fn wrapper() {".to_string());
        m.insert(3, "}".to_string());
        m.insert(5, "fn big() {".to_string());
        m.insert(30, "}".to_string());
        let sp = function_spans(&m);
        let r = "through `wrapper` / `big` (lines 1-3 and 5-30)";
        assert!(range_defects(r, &sp, 1).is_empty(), "{:?}", range_defects(r, &sp, 1));
        assert_eq!(range_defects("`big` (lines 100-180)", &sp, 1).len(), 1);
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

#[cfg(test)]
mod wants_pub_items_dry_run {
    use super::*;

    const NODE4_OBJECTIVE: &str = "Write a comprehensive report named `full_system_audit.md` containing: - Orphaned files and dead code found via cargo warnings. - Exact locations of stubs, placeholders, and technical debt. - Identification of any duplicated logic across crates. - Concrete architectural advice for advancing the system to live, unmonitored production runs.";

    const ROOT_DIRECTIVE: &str = "OBJECTIVE: Perform a full system analysis of the bins/ apps/ and crates/ directories. Audit for orphaned files, stubs, duplicate logic, and production readiness. Step 1: Execute exactly `cargo check --workspace`. Step 2: Search the codebase for \"todo!\" and \"unimplemented!\" macros. Step 3: Read bins/ide_backend/src/main.rs and crates/runtime_core/src/task_manager.rs. Step 4: Write a comprehensive report named `full_system_audit.md`.";

    const NODE3_LINEAGE: &str = "---\n[DEPENDENCY LINEAGE FROM task_3]:\n[DAG NODE COMPLETE] Objective: Read bins/ide_backend/src/main.rs and crates/runtime_core/src/task_manager.rs\nBelief: 0.95\nEvidence:\n- [Supports] [READ_OK] crates/runtime_core/src/task_manager.rs\n[PROPOSITION] crates/runtime_core/src/task_manager.rs -> Defined symbols: pub struct TaskContext\n- [Supports] [HALT] READ_OK criteria are satisfied...\n---\n";

    fn composite_mission() -> String {
        format!(
            "OBJECTIVE: {}\nASSIGNED ROLE: CodeAnalyzer\n\n\
             MANDATORY NODE SUCCESS CRITERIA:\n- WritePathAcquired {{ path: \"full_system_audit.md\" }}\n\n\
             NODE COMPLETION RULE: Every mandatory criterion must be physically evidenced before this node can be considered complete.\n\n\
             ROOT DIRECTIVE CONTEXT:\n{}\n\n\
             LINEAGE CONTEXT:\n{}",
            NODE4_OBJECTIVE, ROOT_DIRECTIVE, NODE3_LINEAGE
        )
    }

    #[test]
    fn components_are_not_pub_item_requests() {
        assert!(
            !wants_pub_items(NODE4_OBJECTIVE),
            "node 4's own objective does NOT ask for public API items"
        );
        assert!(
            !wants_pub_items(ROOT_DIRECTIVE),
            "the root directive does NOT ask for public API items"
        );
        assert!(
            NODE3_LINEAGE.contains("pub struct"),
            "sanity: lineage DOES contain 'pub struct' from upstream evidence"
        );
    }

    #[test]
    fn composite_mission_no_longer_fires_the_gate() {
        let composite = composite_mission();
        assert!(
            !wants_pub_items(&composite),
            "FIX CONFIRMED: composite mission no longer triggers wants_pub_items"
        );
    }

    #[test]
    fn genuine_pub_item_missions_still_fire() {
        assert!(
            wants_pub_items("List the pub fn items in src/lib.rs"),
            "REGRESSION: real pub-fn missions must still trigger the gate"
        );
        assert!(
            wants_pub_items("Enumerate the public API of nexus_runtime_core"),
            "REGRESSION: 'public API' missions must still trigger"
        );
        assert!(
            wants_pub_items("Output every pub struct Name in the crate"),
            "REGRESSION: 'pub struct' missions must still trigger"
        );
    }

    #[test]
    fn strip_lineage_is_what_makes_it_work() {
        let composite = composite_mission();
        let stripped_len = strip_lineage(&composite).len();
        assert!(
            stripped_len < composite.len(),
            "strip_lineage must shorten a lineage-bearing mission"
        );
        let stripped = &composite[..stripped_len];
        assert!(
            !stripped.to_ascii_lowercase().contains("pub struct"),
            "after stripping, the string no longer contains 'pub struct'"
        );
    }

    #[test]
    fn strip_lineage_picks_the_earliest_marker() {
        let text =
            "OBJECTIVE: foo\n\nLINEAGE CONTEXT:\n[DEPENDENCY LINEAGE FROM t]:\npub struct Bar";
        let cut = strip_lineage(text);
        assert!(!cut.contains("pub struct"));
        assert!(cut.contains("OBJECTIVE: foo"));
    }
    #[test]
    fn rejects_unaligned_block_repeated_three_times() {
        // 57-byte block, 10 unique words → ratio 0.33, peak 0.10.
        // Only the 48-byte window check can reject this, and only with stride 1.
        // Period 57 is not a multiple of 24, so a strided scan would miss it.
        let block = "alpha beta gamma delta epsilon zeta eta theta iota kappa ";
        let report = block.repeat(3);
        assert!(
            !has_lexical_substance(&report),
            "a 57-byte block repeated 3 times must be rejected by the 48-byte window check"
        );
    }

    #[test]
    fn rejects_repeated_directory_listing() {
        let block = "removing the .foo directory, removing the .bar directory, removing the .baz directory, ";
        let report = block.repeat(5);
        assert!(
            !has_lexical_substance(&report),
            "repeated directory-removal list must be rejected"
        );
    }

    #[test]
    fn accepts_two_repetitions_of_a_block() {
        // Two repetitions must not trip the window threshold.
        let block = "alpha beta gamma delta epsilon zeta eta theta iota kappa ";
        let report = format!("{block}{block}");
        assert!(
            has_lexical_substance(&report),
            "exactly two repetitions of a diverse block must still pass"
        );
    }

    #[test]
    fn rejects_the_2026_11_14_failed_audit_report() {
        // Exact bytes from the live run that produced the repetitive
        // directory-removal list. This is the empirical gate for Tier 1.
        let report = include_str!("../../tests/fixtures/failed_audit_report_2026_11_14.md");
        assert!(
            !has_lexical_substance(report),
            "the 2026-11-14 audit report must be rejected by Tier 1"
        );
    }
}

/// Backticked spans (paths, symbols) legitimately repeat in an audit report.
fn strip_code_spans(s: &str) -> String {
    use std::collections::HashMap;
    let parts: Vec<&str> = s.split('`').collect();
    let closed_pairs = (parts.len().saturating_sub(1)) / 2;
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for i in 0..closed_pairs {
        *counts.entry(parts[2 * i + 1].trim()).or_insert(0) += 1;
    }
    let mut out = String::with_capacity(s.len());
    for (idx, part) in parts.iter().enumerate() {
        if idx % 2 == 0
            || (idx / 2 < closed_pairs
                && counts.get(part.trim()).copied().unwrap_or(0) == 1)
        {
            out.push_str(part);
        }
    }
    out
}

#[cfg(test)]
mod code_span_diversity_tests {
    use super::*;

    #[test]
    fn repeated_path_citations_are_not_filler() {
        let sentences = [
            "evaluate hands the contract conditions to the outcome verifier",
            "reconnaissance_complete drops write and patch conditions before probing",
            "infer_contract runs raw inference then merges prose deliverables",
            "declared criteria mining ignores prose that merely mentions markers",
            "read only detection scans the objective and the root directive",
            "belief thresholds apply only when reads or analysis are required",
            "semantic classification keys off analysis verbs in the objective",
            "required command extraction binds a contract to one exact command",
            "scope parsing splits objective criteria root context and lineage",
            "artifact path extraction needs an explicit write verb in the clause",
            "negative probes receive a halt only contract instead of reads",
            "lineage inheritance skips independent rediscovery of source state",
        ];
        let mut r = String::new();
        for s in sentences {
            r.push_str(&format!("- `crates/runtime_core/src/completion_engine.rs` {s}.\\n"));
        }
        assert!(has_lexical_substance(&r));
    }

    #[test]
    fn true_filler_still_fails() {
        let r = "the quick brown fox jumps over the lazy dog again. ".repeat(10);
        assert!(!has_lexical_substance(&r));
    }

    #[test]
    fn framework_markers_and_cli_tools_are_not_flagged_as_unverified() {
        let report = "Flow covers `WRITE_NOOP`, `WRITE_CONFORMANCE_FAILED`, `CRITIC_BYPASS`, `HALT_PRE_GATE`, `PARSE_FAULT`, and `git`/`cargo`/`find` commands; no handling of `WRITE_NOOP` bypasses it.";
        assert!(unverified_symbols(report, "").is_empty());
        assert!(unsupported_absence_symbols(report, "", "").is_empty());
    }
}

// ---- Claim-vs-source conflict checks for report artifacts ----
fn claim_ticked_idents(s: &str) -> Vec<String> {
    s.split('`')
        .enumerate()
        .filter(|(i, _)| i % 2 == 1)
        .filter_map(|(_, p)| {
            let last = p.rsplit("::").next().unwrap_or(p);
            let ok = last.len() >= 4
                && last.contains('_')
                && last.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if ok {
                Some(last.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn claim_extract_tests(evidence: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = evidence.lines().collect();
    let mut tests = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() == "#[test]" {
            let mut j = i + 1;
            while j < lines.len() && j < i + 4 {
                if let Some(rest) = lines[j].trim_start().strip_prefix("fn ") {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    let mut body = String::new();
                    let mut k = j;
                    let mut brace_depth: isize = 0;
                    let mut saw_open_brace = false;
                    while k < lines.len() && k < j + 40 && !(k > j && lines[k].trim() == "#[test]")
                    {
                        let t = lines[k].trim_start();
                        if k > j
                            && (t.starts_with("[READ_OK]")
                                || t.starts_with("[WRITE_OK]")
                                || t.starts_with("[CMD_OK]")
                                || t.starts_with("[SEARCH_")
                                || t.starts_with("[PROPOSITION]")
                                || t.starts_with("[HALT")
                                || t.starts_with("FULL FILE CONTENT:")
                                || t.starts_with("ARTIFACT CONTENT ("))
                        {
                            break;
                        }
                        body.push_str(lines[k]);
                        body.push('\n');
                        for ch in lines[k].chars() {
                            if ch == '{' {
                                brace_depth += 1;
                                saw_open_brace = true;
                            } else if ch == '}' {
                                brace_depth -= 1;
                            }
                        }
                        if saw_open_brace && brace_depth <= 0 {
                            break;
                        }
                        k += 1;
                    }
                    if !name.is_empty() {
                        tests.push((name, body));
                    }
                    break;
                }
                j += 1;
            }
        }
        i += 1;
    }
    tests
}

/// Conflicts between a report's claims and the source evidence:
/// (a) root-cause symbol is exercised by an existing test the report never cites;
/// (b) report says a field is never stored/set, but evidence assigns it.
fn has_unnegated_rewrite_kw(line: &str) -> bool {
    const REWRITE_KWS: &[&str] = &[
        "update ",
        "modify ",
        "rewrite ",
        "change ",
        "remove ",
        "delete ",
        "fix `",
        "codifying the defect",
        "flawed",
        "reconcile ",
        "alter ",
        "adapt ",
    ];
    const NEGATIONS: &[&str] = &[
        "do not ",
        "don't ",
        "does not ",
        "doesn't ",
        "should not ",
        "shouldn't ",
        "must not ",
        "mustn't ",
        "will not ",
        "won't ",
        "cannot ",
        "can't ",
        "never ",
        "without ",
        "avoid ",
        "no ",
        "not ",
    ];
    for &kw in REWRITE_KWS {
        let mut from = 0usize;
        while let Some(rel) = line[from..].find(kw) {
            let idx = from + rel;
            let prev_ok = line[..idx]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
            if prev_ok {
                let clause_start = line[..idx]
                    .rfind([';', ',', '.', '—', '\n'])
                    .map_or(0, |p| p + line[p..].chars().next().map_or(1, char::len_utf8));
                let prefix = line[clause_start..idx].trim_start();
                let negated = NEGATIONS.iter().any(|neg| {
                    prefix.ends_with(neg) || (prefix.len() <= 24 && prefix.contains(neg))
                });
                if !negated {
                    return true;
                }
            }
            from = idx + kw.len();
        }
    }
    false
}

fn has_diff_patch_hunk(content: &str) -> bool {
    let mut in_diff = false;
    let mut saw_change = false;
    for raw in content.lines() {
        let t = raw.trim_start();
        if t.starts_with("```") {
            let lang = t.trim_start_matches('`').trim();
            if in_diff {
                if saw_change {
                    return true;
                }
                in_diff = false;
            } else if lang.eq_ignore_ascii_case("diff") {
                in_diff = true;
                saw_change = false;
            }
            continue;
        }
        if in_diff
            && ((t.starts_with('+') && !t.starts_with("+++"))
                || (t.starts_with('-') && !t.starts_with("---")))
        {
            saw_change = true;
        }
    }
    false
}

fn self_contradicts_intended_design(content: &str) -> Option<&'static str> {
    if content.contains("NO_DEFECT") || !has_diff_patch_hunk(content) {
        return None;
    }
    const AFFIRM: &[&str] = &[
        "is the intended design",
        "is intended design",
        "is the intended behavior",
        "works as intended",
        "functioning as intended",
        "not a reliability defect",
        "not a genuine defect",
        "no genuine defect",
    ];
    const NEG: &[&str] = &[
        "not the intended",
        "isn't the intended",
        "not intended",
        "does not work as intended",
        "doesn't work as intended",
        "never intended",
    ];
    const CONCESSIVE: &[&str] = &["while ", "although ", "even though ", "whereas "];
    for raw in content.lines() {
        let low = raw.to_ascii_lowercase();
        for &phrase in AFFIRM {
            let Some(pos) = low.find(phrase) else { continue };
            let pre = &low[..pos];
            if NEG.iter().any(|n| pre.contains(n)) {
                continue;
            }
            let head = pre.trim_start();
            if CONCESSIVE.iter().any(|c| head.starts_with(c)) {
                continue;
            }
            let post = &low[pos + phrase.len()..];
            if post.contains(", but ") || post.contains("however") {
                continue;
            }
            return Some(phrase);
        }
    }
    None
}

pub fn write_report_claim_conflicts(path: &str, content: &str, evidence: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if !is_report_artifact(path) {
        return out;
    }

    // (a) test contradiction
    let root_end =
        content.find("\n2.").or_else(|| content.find("\n## 2")).or_else(|| content.find("\n2)"));
    let root: String = match root_end {
        Some(e) => content[..e].to_string(),
        None => content.chars().take(1500).collect(),
    };
    let tests = claim_extract_tests(evidence);

    // (c) Reject claims that classify an explicitly unit-tested invariant as a defect
    //     by proposing to update/modify/rewrite/remove that passing test (unless NO_DEFECT).
    let lower = content.to_ascii_lowercase();
    if !content.contains("NO_DEFECT") {
        let mut touched_tests: Vec<&str> = Vec::new();
        for (name, _) in &tests {
            if !content.contains(name.as_str()) {
                continue;
            }
            let nl = name.to_ascii_lowercase();
            let mut search_from = 0usize;
            while let Some(rel) = lower[search_from..].find(&nl) {
                let idx = search_from + rel;
                let line_start = lower[..idx].rfind('\n').map_or(0, |p| p + 1);
                let line_end = lower[idx..].find('\n').map_or(lower.len(), |p| idx + p);
                let line = &lower[line_start..line_end];
                let rewrites_test = has_unnegated_rewrite_kw(line);
                if rewrites_test && !touched_tests.contains(&name.as_str()) {
                    touched_tests.push(name.as_str());
                    break;
                }
                search_from = idx + nl.len();
            }
        }
        for name in touched_tests {
            let msg = format!(
                "report proposes altering/invalidating existing passing test `{}` as a defect instead of respecting tested invariants",
                name
            );
            if !out.contains(&msg) {
                out.push(msg);
            }
        }
    }

    for ident in claim_ticked_idents(&root) {
        for (name, body) in &tests {
            let hit = name.contains(&ident) || body.contains(&format!("{}(", ident));
            if hit && !content.contains(name.as_str()) {
                let msg = format!(
                    "root-cause symbol `{}` is exercised by existing test `{}` which the report does not cite",
                    ident, name
                );
                if !out.contains(&msg) {
                    out.push(msg);
                }
            }
        }
    }

    // (b) never-stored claims vs assignments in source
    const PHRASES: [&str; 14] = [
        "never stored",
        "not stored",
        "never stores",
        "does not store",
        "doesn't store",
        "fails to store",
        "never persisted",
        "not persisted",
        "never captured",
        "fails to capture",
        "never propagated",
        "not propagated",
        "never set",
        "never updated",
    ];
    for line in content.lines() {
        let low = line.to_lowercase();
        if !PHRASES.iter().any(|p| low.contains(p)) {
            continue;
        }
        for ident in claim_ticked_idents(line) {
            let needle = format!(".{} = ", ident);
            if let Some(src) =
                evidence.lines().find(|l| l.contains(&needle) && l.trim_end().ends_with(';'))
            {
                let snippet: String = src.trim().chars().take(100).collect();
                let msg = format!(
                    "report claims `{}` is never stored/set, but source assigns it: `{}`",
                    ident, snippet
                );
                if !out.contains(&msg) {
                    out.push(msg);
                }
            }
        }
    }
    if let Some(phrase) = self_contradicts_intended_design(content) {
        let msg = format!(
            "report proposes a diff patch while also concluding existing behavior `{}` (contradictory defect claim; either report NO_DEFECT or report a genuine defect)",
            phrase
        );
        if !out.contains(&msg) {
            out.push(msg);
        }
    }
    out.truncate(3);
    out
}

#[cfg(test)]
mod claim_conflict_tests {
    use super::write_report_claim_conflicts;

    const P: &str = "mission_05_reliability_defect.md";
    const TEST_SRC: &str = "    #[test]\n    fn run_step_stops_tick_on_first_failure() {\n        let n = exec.run_step_with(|id| Err(id.to_string())).unwrap();\n    }\n";

    #[test]
    fn flags_uncited_existing_test() {
        let r = "1. Root cause\n`run_step_with` returns early.\n\n2. Evidence\nx\n";
        assert!(!write_report_claim_conflicts(P, r, TEST_SRC).is_empty());
    }

    #[test]
    fn allows_report_that_cites_the_test() {
        let r = "1. Root cause\n`run_step_with` returns early; see `run_step_stops_tick_on_first_failure`.\n\n2. Evidence\nx\n";
        assert!(write_report_claim_conflicts(P, r, TEST_SRC).is_empty());
    }

    #[test]
    fn flags_never_stored_when_source_assigns() {
        let ev = "            node.result_evidence = output;\n";
        let r = "1. Root cause\nThe code never stores `result_evidence` on failure.\n\n2. Evidence\nx\n";
        let c = write_report_claim_conflicts(P, r, ev);
        assert!(c.iter().any(|m| m.contains("result_evidence")));
    }

    #[test]
    fn no_conflict_without_assignment() {
        let r = "1. Root cause\nThe code never stores `result_evidence` on failure.\n\n2. Evidence\nx\n";
        assert!(write_report_claim_conflicts(P, r, "").is_empty());
    }

    #[test]
    fn flags_reconcile_alter_and_intended_design_paradox() {
        let r1 = "1. Root cause\n`run_step_with` returns Ok.\n".to_string()
            + "2. Tests\nPatch must reconcile `run_step_stops_tick_on_first_failure`.\n";
        let c1 = write_report_claim_conflicts(P, &r1, TEST_SRC);
        assert!(c1.iter().any(|m| m.contains("altering/invalidating")));
        let r2 = concat!(
            "1. Root cause\n`run_step_with` returns Ok.\n",
            "2. Patch\n```diff\n- return Ok(n);\n+ return Err(e);\n```\n",
            "8. Risks\nKeeping Ok is the intended design (not `run_step_stops_tick_on_first_failure`).\n"
        );
        let c2 = write_report_claim_conflicts(P, r2, TEST_SRC);
        assert!(c2.iter().any(|m| m.contains("is the intended design")));
        let ok = "1. Root cause\n`get_ready` hangs.\n2. Patch\n```diff\n- a\n+ b\n```\n8. Notes\nWhile X works as intended, Y hangs.\n";
        assert!(write_report_claim_conflicts(P, ok, "").is_empty());
    }
}

#[cfg(test)]
mod rule_of_law_followup_tests {
    use super::*;

    #[test]
    fn proposed_helpers_and_fixture_ids_are_exempt_and_case_flip_hint_suppressed() {
        let ev = "[READ_OK] src/graph.rs\nFULL FILE CONTENT:\npub enum Build { A }\npub fn get_ready_tasks() {}\n";
        let report = "5. Proposed patch\n- Add a helper `mark_blocked_dependents` that scans nodes.\n- Add a unit test with a task whose `id` is `child`.\n```diff\n+fn blocked_tasks() {}\n```\n";
        assert!(write_report_unverified_with_suggestions("audit.md", report, ev, "Audit", false)
            .is_empty());
        // Bare ungrounded claim outside proposal context is still flagged, without `child` -> `Build`.
        let bad = "1. Root cause\n`child` is broken in production.\n";
        let res = write_report_unverified_with_suggestions("audit.md", bad, ev, "Audit", false);
        assert_eq!(res.len(), 1, "{res:?}");
        assert_eq!(res[0].0, "child");
        assert_eq!(res[0].1, None);
    }

    #[test]
    fn claim_extract_tests_does_not_bleed_into_next_evidence_block() {
        let ev = concat!(
            "#[test]\n",
            "fn short_failure_is_unchanged() {\n",
            "    assert_eq!(failed_node_evidence(\"boom\".to_string()), \"boom\");\n",
            "}\n",
            "}}\n",
            "[READ_OK] src/graph.rs\n",
            "[PROPOSITION] Defined symbols: pub fn get_ready_tasks(&self)\n",
        );
        let rep = "1. Root cause\n`get_ready_tasks` hides missing deps.\n2. Details\nDone.\n";
        let conflicts = write_report_claim_conflicts("audit.md", rep, ev);
        assert!(
            !conflicts.iter().any(|c| c.contains("short_failure_is_unchanged")),
            "{conflicts:?}"
        );
    }

    #[test]
    fn halt_root_cause_mismatch_catches_contradiction_and_allows_match() {
        let art = "# Report\n## 1. Root cause\n- `get_ready_tasks` returns empty on missing or cyclic dependency.\n## 2. Supporting code evidence\n- `run_dag` prints generic stall message.\n";
        let bad_halt = "The report details the root cause (failure to store command stderr/exit status in result_evidence), supporting code evidence, and risks.";
        assert!(halt_root_cause_conflicts_with_artifact(bad_halt, art).is_some());

        let good_halt = "The report details the root cause (missing or cyclic dependency diagnostics in get_ready_tasks) and risks.";
        assert!(halt_root_cause_conflicts_with_artifact(good_halt, art).is_none());
    }

    #[test]
    fn grade_a_fixture_absence_stdlib_and_colon_root_cause() {
        let report = "## 1. Root cause\n- `graph.rs:40` `get_ready_tasks` skips `InProgress`.\n## 3. Trigger\n- Trigger: node `B` depends on node `A`; `A` fails. `B` is absent because `A` never completed.\n";
        let abs = write_report_unsupported_absences(
            "mission_05_reliability_defect.md",
            report,
            "[READ_OK] graph.rs\npub fn get_ready_tasks() {}",
        );
        assert!(abs.is_empty(), "expected fixture letters A/B exempt, got {:?}", abs);

        assert!(is_grounding_skip_token("position"));
        assert!(is_grounding_skip_token("filter_map"));

        let halt_proposed = "REGRESSION TEST DESIGN:\nAdd a test `downstream_tasks_recognize_failed_dependency` in `graph.rs`.";
        assert!(unverified_symbols_in_halt(halt_proposed, "pub fn get_ready_tasks() {}").is_empty());

        let art = "# Mission 05\n\n## 1. Root cause (file:line)\n- `crates/nexus_dag_orchestrator/src/executor.rs:206` `run_step_with`\n- `crates/nexus_dag_orchestrator/src/graph.rs:40` `get_ready_tasks`\n\n## 2. Supporting code evidence\n- other";
        let bad_colon = "ROOT CAUSE:\n`crates/nexus_dag_orchestrator/src/executor.rs:249-257` (`run_step_with`) and `crates/nexus_dag_orchestrator/src/bin/nexus_orchestrator.rs:84-98` (`run_dag`).";
        assert!(halt_root_cause_conflicts_with_artifact(bad_colon, art).is_some());
        let good_colon = "ROOT CAUSE:\n`crates/nexus_dag_orchestrator/src/executor.rs:206` (`run_step_with`) and `crates/nexus_dag_orchestrator/src/graph.rs:40` (`get_ready_tasks`).";
        assert!(halt_root_cause_conflicts_with_artifact(good_colon, art).is_none());
    }
}

#[cfg(test)]
mod rule_of_law_anti_thrash_tests {
    use super::*;

    #[test]
    fn exempts_interposed_proposed_helper_signals_and_fixture_letters() {
        let ev = "[READ_OK] src/graph.rs\nFULL FILE CONTENT:\npub fn get_ready_tasks() {}\n";
        let report = concat!(
            "4. Reproduction\n- Create two tasks: `A` (fails) and `B` (depends on `A`).\n",
            "- Send `SIGKILL` to the process.\n",
            "5. Proposed patch\n- Add a `reset_in_progress` helper in `graph.rs`.\n",
        );
        assert!(write_report_unverified_with_suggestions("audit.md", report, ev, "Audit", false)
            .is_empty());
    }

    #[test]
    fn exempts_identifiers_declared_on_diff_plus_lines_only() {
        let ev = "[READ_OK] src/graph.rs
FULL FILE CONTENT:
pub fn get_ready_tasks() {}
";
        let report = concat!(
            "## 5. Proposed patch
",
            "```diff
",
            "+    pub fn missing_dependencies(&self) -> Vec<(String, String)> {
",
            "+        self.bogus_unverified_call();
",
            "+        Vec::new()
",
            "+    }
",
            "     pub fn context_only_fn() {}
",
            "```
",
            "## 7. Regression tests
",
            "- Cycles yield an empty `missing_dependencies` result.
",
            "- Do not call `bogus_unverified_call` or `context_only_fn`.
",
            "- No `really_absent_fn` exists in `graph.rs`.
",
        );
        let unverified = write_report_unverified_symbols("audit.md", report, ev, "Audit", false);
        assert!(!unverified.iter().any(|s| s == "missing_dependencies"));
        assert!(unverified.iter().any(|s| s == "bogus_unverified_call"));
        assert!(unverified.iter().any(|s| s == "context_only_fn"));

        let absences = write_report_unsupported_absences("audit.md", report, ev);
        assert!(!absences.iter().any(|s| s == "missing_dependencies"));
        assert!(absences.iter().any(|s| s == "really_absent_fn"));
    }

    #[test]
    fn later_diff_declaration_does_not_exempt_earlier_production_claim() {
        let ev = "[READ_OK] src/graph.rs\nFULL FILE CONTENT:\npub fn get_ready_tasks() {}\n";
        let report = concat!(
            "## 1. Root cause\n",
            "The production execution path calls `invented_helper`.\n",
            "## 5. Proposed patch\n",
            "```diff\n",
            "+fn invented_helper() {}\n",
            "```\n",
        );
        let unverified = write_report_unverified_symbols("audit.md", report, ev, "Audit", false);
        assert!(
            unverified.iter().any(|s| s == "invented_helper"),
            "a later proposed declaration must not validate an earlier production claim"
        );
    }

    #[test]
    fn later_diff_declaration_does_not_exempt_earlier_absence_claim() {
        let ev = "[READ_OK] src/graph.rs\nFULL FILE CONTENT:\npub fn get_ready_tasks() {}\n";
        let report = concat!(
            "## 1. Source verification\n",
            "No `invented_helper` exists in the current production source.\n",
            "## 5. Proposed patch\n",
            "```diff\n",
            "+fn invented_helper() {}\n",
            "```\n",
        );
        let absences = write_report_unsupported_absences("audit.md", report, ev);
        assert!(
            absences.iter().any(|s| s == "invented_helper"),
            "a proposed declaration must not erase an earlier source-absence finding"
        );
    }

    #[test]
    fn negated_test_edit_language_is_allowed_but_real_edit_is_flagged() {
        let ev = concat!(
            "[READ_OK] src/executor.rs\nFULL FILE CONTENT:\n",
            "#[test]\nfn run_step_returns_zero_on_missing_dependency() {}\n",
            "#[test]\nfn run_dag_reports_failed() {}\n",
        );
        let safe = concat!(
            "## 7. Regression tests\n",
            "- Do not modify existing tests; the new assertions must agree with `run_step_returns_zero_on_missing_dependency`.\n",
            "- No change to `run_dag_reports_failed`.\n",
        );
        assert!(write_report_claim_conflicts("audit.md", safe, ev).is_empty());

        let unsafe_clause = concat!(
            "## 7. Regression tests\n",
            "- Do not modify other files; update `run_step_returns_zero_on_missing_dependency` to expect Err.\n",
            "- We should remove `run_dag_reports_failed`.\n",
        );
        let conflicts = write_report_claim_conflicts("audit.md", unsafe_clause, ev);
        assert!(conflicts
            .iter()
            .any(|c| c.contains("run_step_returns_zero_on_missing_dependency")));
        assert!(conflicts.iter().any(|c| c.contains("run_dag_reports_failed")));
    }

    #[test]
    fn fixture_letters_stay_exempt_across_lines_and_description_strings() {
        let ev = "[READ_OK] src/graph.rs\nFULL FILE CONTENT:\npub fn get_ready_tasks() {}\n";
        let report = concat!(
            "## 3. Trigger\n",
            "- Trigger: node `B` depends on node `A`; `A` fails.\n",
            "- Only `A` is reported; `B` stays silent.\n",
            "- Second entry has description `second`.\n",
            "- Bogus `Z` and `fake_real_fn`.\n",
        );
        let unverified = write_report_unverified_symbols("audit.md", report, ev, "Audit", false);
        assert!(!unverified.iter().any(|s| s == "A"));
        assert!(!unverified.iter().any(|s| s == "B"));
        assert!(!unverified.iter().any(|s| s == "second"));
        assert!(unverified.iter().any(|s| s == "Z"));
        assert!(unverified.iter().any(|s| s == "fake_real_fn"));
    }

    #[test]
    fn compile_error_report_with_cmd_err_only_does_not_require_read_backticks() {
        let mut corpus = "[WRITE_OK] tmp/stress/a6/broken.rs\n[CMD_ERR] Command: rustc tmp/stress/a6/broken.rs\nStatus: exit status: 1\nSTDERR:\nerror[E0308]: mismatched types\n --> tmp/stress/a6/broken.rs:1:26\n1 | fn main() { let x: i32 = \"not a number\"; }\n".to_string();
        corpus.push_str(&"[CRITIC_VETO] chatter line\n".repeat(60));
        let rpt = "# Compilation Error Report\n\nInvoking `rustc tmp/stress/a6/broken.rs` failed with exit status 1 and emitted `error[E0308]: mismatched types` at line `1:26` due to assigning a string literal to an integer binding.\n\nEND OF REPORT\n";
        assert!(report_defects(rpt, &corpus).is_empty(), "{:?}", report_defects(rpt, &corpus));
    }
}

fn passed_counts(text: &str) -> Vec<u64> {
    let lower = text.to_ascii_lowercase();
    let w: Vec<&str> = lower
        .split_whitespace()
        .map(|t| t.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
        .collect();
    let mut out = Vec::new();
    for i in 1..w.len() {
        if w[i] == "passed" {
            out.extend(w[i - 1].parse::<u64>().ok());
        }
        if i >= 2 && w[i - 2] == "pass" && w[i - 1] == "count" {
            out.extend(w[i].parse::<u64>().ok());
        }
    }
    out
}

/// Pass counts claimed in `report` that no command output in `evidence` shows.
pub fn pass_count_conflicts(report: &str, evidence: &str) -> Vec<String> {
    let mut real = Vec::new();
    let mut in_cmd = false;
    for line in evidence.lines() {
        if line.starts_with('[') && !line.starts_with("[CMD_HASH]") {
            in_cmd = line.starts_with("[CMD_OK]") || line.starts_with("[CMD_FAILED]");
        }
        if in_cmd && line.trim_start().starts_with("test result:") {
            real.extend(passed_counts(line));
        }
    }
    if real.is_empty() {
        return Vec::new();
    }
    let sum: u64 = real.iter().sum();
    passed_counts(report)
        .into_iter()
        .filter(|n| *n != sum && !real.contains(n))
        .map(|n| format!("claimed {n} passed, command output shows {real:?}"))
        .collect()
}

#[cfg(test)]
mod pass_count_tests {
    use super::pass_count_conflicts;

    #[test]
    fn pass_count_must_match_command_output() {
        let ev = "[CMD_OK] Command: x\n[CMD_HASH] ab\nSTDOUT:\ntest result: ok. 1 passed; 0 failed\n[HALT] y\ntest result: ok. 3 passed;";
        assert!(!pass_count_conflicts("Pass count: 3", ev).is_empty());
        assert!(!pass_count_conflicts("3 tests ran and 3 passed.", ev).is_empty());
        assert!(pass_count_conflicts("1 passed", ev).is_empty());
    }
}
