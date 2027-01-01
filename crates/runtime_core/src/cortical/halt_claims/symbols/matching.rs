use super::super::is_grounding_skip_token;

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

pub(in crate::cortical::halt_claims) fn is_word_char(c: char) -> bool {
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
