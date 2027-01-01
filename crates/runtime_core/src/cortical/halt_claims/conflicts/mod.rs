mod pass_counts;
#[cfg(test)]
mod tests;

pub use pass_counts::pass_count_conflicts;

use super::*;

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
                            && (t.starts_with(crate::evidence_markers::tag::READ_OK)
                                || t.starts_with(crate::evidence_markers::tag::WRITE_OK)
                                || t.starts_with(crate::evidence_markers::tag::CMD_OK)
                                || t.starts_with(crate::evidence_markers::tag::SEARCH_PREFIX)
                                || t.starts_with(crate::evidence_markers::tag::PROPOSITION)
                                || t.starts_with(crate::evidence_markers::tag::HALT_PREFIX)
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

fn extract_read_source_norm(evidence: &str) -> String {
    let mut out = Vec::new();
    let mut in_read = false;
    for line in evidence.lines() {
        let t = line.trim_start();
        if t.starts_with(crate::evidence_markers::tag::READ_OK)
            || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
            || t.starts_with(crate::evidence_markers::tag::READ_FUNCTION_OK)
        {
            in_read = true;
            continue;
        }
        if t.starts_with('[')
            && t.find(']').is_some_and(|i| {
                i >= 3
                    && t[1..i].chars().all(|c| {
                        c.is_ascii_uppercase()
                            || c.is_ascii_digit()
                            || matches!(c, '_' | ' ' | '-' | ':')
                    })
            })
        {
            in_read = false;
            continue;
        }
        if in_read {
            if t == "FULL FILE CONTENT:"
                || t.starts_with("DIRECTORY LISTING:")
                || t.starts_with("ENTRIES:")
            {
                continue;
            }
            let stripped = t
                .split_once(" | ")
                .filter(|(num, _)| {
                    !num.is_empty() && num.trim().chars().all(|c| c.is_ascii_digit())
                })
                .map(|(_, rest)| rest)
                .unwrap_or(line);
            out.push(stripped);
        }
    }
    out.join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Quoted function signatures in `report` that are not substrings of READ_* source.
pub fn quoted_signature_conflicts(report: &str, evidence: &str) -> Vec<String> {
    let norm_read = extract_read_source_norm(evidence);
    if norm_read.is_empty() {
        return Vec::new();
    }
    let rustc_err_split = format!("{} Command: rustc ", crate::evidence_markers::tag::CMD_ERR);
    let norm_err = evidence
        .split(&rustc_err_split)
        .skip(1)
        .filter(|b| !b.lines().next().unwrap_or("").contains(['>', '|', ';', '&']))
        .flat_map(|b| {
            b.lines().take_while(|l| {
                !l.starts_with('[') || l.starts_with(crate::evidence_markers::tag::ACTION_FAILED)
            })
        })
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ");
    const SIG_PREFIXES: &[&str] = &[
        "fn ",
        "pub fn ",
        "pub(crate) fn ",
        "async fn ",
        "pub async fn ",
        "def ",
        "async def ",
        "function ",
        "export function ",
        "export async function ",
        "func ",
    ];
    let mut out = Vec::new();
    for span in report.split('`').skip(1).step_by(2) {
        let s = span.trim();
        if s.len() > 160 || s.contains("...") || !s.contains('(') || !s.contains(')') {
            continue;
        }
        if !SIG_PREFIXES.iter().any(|p| s.starts_with(p)) {
            continue;
        }
        let header = s.split('{').next().unwrap_or(s).trim();
        let header = if header.starts_with("def ") || header.starts_with("async def ") {
            if let Some(rp) = header.find(')') {
                match header[rp..].find(':') {
                    Some(colon) => header[..=rp + colon].trim(),
                    None => header,
                }
            } else {
                header
            }
        } else {
            header
        };
        let norm_sig = header.split_whitespace().collect::<Vec<_>>().join(" ");
        if norm_sig.len() >= 8 && !norm_read.contains(&norm_sig) && !norm_err.contains(&norm_sig) {
            let msg = format!("quoted signature `{}` does not match any READ_OK source text", s);
            if !out.contains(&msg) {
                out.push(msg);
            }
        }
    }
    out
}

fn extract_defect_claim_section(content: &str) -> String {
    let mut headings: Vec<(usize, String)> = Vec::new();
    let (mut offset, mut in_fence) = (0usize, false);
    for line in content.split_inclusive('\n') {
        let t = line.trim();
        if t.starts_with("```") {
            in_fence = !in_fence;
        } else if !in_fence {
            let after_h = t.trim_start_matches('#').trim_start();
            let mut ch = after_h.chars();
            if ch.next().is_some_and(|c| c.is_ascii_digit())
                && (ch.as_str().starts_with('.') || ch.as_str().starts_with(')'))
            {
                headings.push((offset, after_h.to_ascii_lowercase()));
            }
        }
        offset += line.len();
    }
    if let Some((i, (start, _))) = headings.iter().enumerate().find(|(_, (_, h))| {
        h.contains("root cause")
            || h.contains("root-cause")
            || h.contains("defect")
            || h.contains("bug")
    }) {
        let end = headings.get(i + 1).map_or(content.len(), |(e, _)| *e);
        return content[*start..end].to_string();
    }
    let root_end =
        content.find("\n2.").or_else(|| content.find("\n## 2")).or_else(|| content.find("\n2)"));
    root_end.map_or_else(|| content.chars().take(1500).collect(), |e| content[..e].to_string())
}

pub fn write_report_claim_conflicts(path: &str, content: &str, evidence: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if !is_report_artifact(path) {
        return out;
    }
    out.extend(quoted_signature_conflicts(content, evidence));
    out.extend(pass_count_conflicts(content, evidence));

    // (a) test contradiction: scope to explicit defect/root-cause section when present.
    let root: String = extract_defect_claim_section(content);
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

    let defect_idents =
        if root.contains("NO_DEFECT") { Vec::new() } else { claim_ticked_idents(&root) };
    for ident in defect_idents {
        let call = format!("{}(", ident);
        let hits: Vec<_> = tests
            .iter()
            .filter(|(name, body)| name.contains(&ident) || body.contains(&call))
            .collect();
        if hits.iter().any(|(name, _)| content.contains(name.as_str())) {
            continue;
        }
        if let Some((name, _)) = hits.first() {
            let msg = format!(
                "root-cause symbol `{}` is exercised by existing test `{}` which the report does not cite",
                ident, name
            );
            if !out.contains(&msg) {
                out.push(msg);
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
