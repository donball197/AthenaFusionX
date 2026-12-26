use super::*;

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
