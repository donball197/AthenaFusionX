//! Whitespace-Tolerant, AST-Safe Diff Engine for AthenaFusionX.
use anyhow::{anyhow, Result};

pub struct DiffEngine;

fn leading_ws(line: &str) -> &str {
    let bytes = line
        .char_indices()
        .find(|(_, c)| !matches!(c, ' ' | '\t'))
        .map(|(i, _)| i)
        .unwrap_or(line.len());
    &line[..bytes]
}

fn adjust_replace_indent(source_slice: &[&str], search_slice: &[&str], replace: &str) -> String {
    let src_indent =
        source_slice.iter().find(|l| !l.trim().is_empty()).map(|l| leading_ws(l)).unwrap_or("");
    let srch_indent =
        search_slice.iter().find(|l| !l.trim().is_empty()).map(|l| leading_ws(l)).unwrap_or("");
    let repl_indent = replace.lines().find(|l| !l.trim().is_empty()).map(leading_ws).unwrap_or("");
    if src_indent == srch_indent || repl_indent != srch_indent {
        return replace.to_string();
    }
    let all_prefixed =
        replace.lines().filter(|l| !l.trim().is_empty()).all(|l| l.starts_with(srch_indent));
    if !all_prefixed {
        return replace.to_string();
    }
    let adjusted: Vec<String> = replace
        .split('\n')
        .map(|l| {
            if l.trim().is_empty() {
                String::new()
            } else {
                format!("{}{}", src_indent, &l[srch_indent.len()..])
            }
        })
        .collect();
    adjusted.join("\n")
}

fn splice_lines(
    source_lines: &[&str],
    start: usize,
    end: usize,
    adjusted_repl: &str,
    trailing_nl: bool,
    use_crlf: bool,
) -> String {
    let mut out_lines: Vec<&str> = Vec::with_capacity(source_lines.len() + 8);
    out_lines.extend_from_slice(&source_lines[..start]);
    if !adjusted_repl.is_empty() {
        let repl_body = adjusted_repl.strip_suffix('\n').unwrap_or(adjusted_repl);
        out_lines.extend(repl_body.split('\n'));
    }
    out_lines.extend_from_slice(&source_lines[end..]);
    let mut res = out_lines.join("\n");
    if trailing_nl && !res.ends_with('\n') {
        res.push('\n');
    }
    if use_crlf {
        res.replace('\n', "\r\n")
    } else {
        res
    }
}

impl DiffEngine {
    pub fn apply_allowing_noop(
        source: &str,
        search: &str,
        replace: &str,
    ) -> Result<(String, bool)> {
        let patched = Self::apply_inner(source, search, replace)?;
        let changed = patched != source;
        Ok((patched, changed))
    }

    pub fn apply(source: &str, search: &str, replace: &str) -> Result<String> {
        let patched = Self::apply_inner(source, search, replace)?;
        if patched == source {
            return Err(anyhow!(
                "No-op diff_patch: replacement is identical to existing file content; edit the actual failing lines instead."
            ));
        }
        Ok(patched)
    }

    fn apply_inner(source: &str, search: &str, replace: &str) -> Result<String> {
        let use_crlf = source.contains("\r\n");
        let src_norm = source.replace("\r\n", "\n");
        let srch_norm = search.replace("\r\n", "\n");
        let repl_norm = replace.replace("\r\n", "\n");

        // 1. Exact match first (fastest, reject ambiguous multi-location matches)
        if !srch_norm.is_empty() && src_norm.contains(&srch_norm) {
            let match_count = src_norm.matches(&srch_norm).count();
            if match_count > 1 {
                return Err(anyhow!(
                    "Target search block matched {} locations; include 2-3 surrounding context lines to make it unique.",
                    match_count
                ));
            }
            let res = src_norm.replacen(&srch_norm, &repl_norm, 1);
            return Ok(if use_crlf { res.replace('\n', "\r\n") } else { res });
        }

        // 2a. Line-window whitespace-normalized match preserving interior blank lines
        let mut srch_lines: Vec<&str> = srch_norm.lines().collect();
        while srch_lines.first().is_some_and(|l| l.trim().is_empty()) {
            srch_lines.remove(0);
        }
        while srch_lines.last().is_some_and(|l| l.trim().is_empty()) {
            srch_lines.pop();
        }
        if srch_lines.is_empty() {
            return Err(anyhow!("Search block is empty."));
        }

        let source_lines: Vec<&str> = src_norm.lines().collect();
        let trailing_nl = src_norm.ends_with('\n');

        if srch_lines.len() <= source_lines.len() {
            let window_matches: Vec<usize> = (0..=(source_lines.len() - srch_lines.len()))
                .filter(|&i| {
                    source_lines[i..i + srch_lines.len()]
                        .iter()
                        .zip(&srch_lines)
                        .all(|(s, q)| s.trim() == q.trim())
                })
                .collect();
            if window_matches.len() > 1 {
                return Err(anyhow!(
                    "Target search block matched {} locations (whitespace-normalized); include 2-3 surrounding context lines.",
                    window_matches.len()
                ));
            }
            if let Some(&idx) = window_matches.first() {
                let adj = adjust_replace_indent(
                    &source_lines[idx..idx + srch_lines.len()],
                    &srch_lines,
                    &repl_norm,
                );
                return Ok(splice_lines(
                    &source_lines,
                    idx,
                    idx + srch_lines.len(),
                    &adj,
                    trailing_nl,
                    use_crlf,
                ));
            }
        }

        // 2b. Blank-line-tolerant non-empty subsequence match
        let srch_non_empty: Vec<&str> =
            srch_lines.iter().copied().filter(|l| !l.trim().is_empty()).collect();
        let src_non_empty: Vec<(usize, &str)> = source_lines
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty())
            .collect();
        if !srch_non_empty.is_empty() && srch_non_empty.len() <= src_non_empty.len() {
            let span_matches: Vec<(usize, usize)> = (0..=(src_non_empty.len()
                - srch_non_empty.len()))
                .filter(|&k| {
                    src_non_empty[k..k + srch_non_empty.len()]
                        .iter()
                        .zip(&srch_non_empty)
                        .all(|((_, s), q)| s.trim() == q.trim())
                })
                .map(|k| (src_non_empty[k].0, src_non_empty[k + srch_non_empty.len() - 1].0 + 1))
                .collect();
            if span_matches.len() > 1 {
                return Err(anyhow!(
                    "Target search block matched {} locations; include 2-3 surrounding context lines to make it unique.",
                    span_matches.len()
                ));
            }
            if let Some(&(start, end)) = span_matches.first() {
                let adj = adjust_replace_indent(&source_lines[start..end], &srch_lines, &repl_norm);
                return Ok(splice_lines(&source_lines, start, end, &adj, trailing_nl, use_crlf));
            }
        }

        Err(anyhow!(
            "Target search block not found in source (even after whitespace-normalized scan)."
        ))
    }
}

/// Strip `  37 | ` line-number gutters copied from file views. Only applies
/// when every non-blank line carries one, so ordinary code is never altered.
pub fn strip_view_prefixes(text: &str) -> String {
    fn gutter_len(line: &str) -> Option<usize> {
        let t = line.trim_start();
        let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        let rest = &t[digits..];
        let rest_trim = rest.trim_start_matches(' ');
        if !rest_trim.starts_with('|') {
            return None;
        }
        let consumed = (line.len() - t.len()) + digits + (rest.len() - rest_trim.len()) + 1;
        let extra = if line[consumed..].starts_with(' ') { 1 } else { 0 };
        Some(consumed + extra)
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut non_blank = lines.iter().filter(|l| !l.trim().is_empty()).peekable();
    if non_blank.peek().is_none() || !non_blank.all(|l| gutter_len(l).is_some()) {
        return text.to_string();
    }
    lines
        .iter()
        .map(|l| match gutter_len(l) {
            Some(n) => l[n..].to_string(),
            None => (*l).to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::{strip_view_prefixes, DiffEngine};

    #[test]
    fn strips_view_gutter_only_when_every_line_has_one() {
        let g = "  37 | )\n  38 | \n  39 | def f():";
        assert_eq!(strip_view_prefixes(g), ")\n\ndef f():");
        let plain = "x = 1 | 2\ny = 3";
        assert_eq!(strip_view_prefixes(plain), plain);
        let mixed = "  37 | )\ny = 3";
        assert_eq!(strip_view_prefixes(mixed), mixed);
    }

    #[test]
    fn matches_across_interior_blank_line_with_indent_drift() {
        let src = "def f():\n    if a:\n        x = 1\n\n        y = 2\n    return x + y\n";
        let srch = "if a:\n    x = 1\n\n    y = 2";
        let repl = "if a:\n    x = 10\n\n    y = 20";
        let out = DiffEngine::apply(src, srch, repl).expect("diff should apply");
        assert!(out.contains("        x = 10\n\n        y = 20"));
    }

    #[test]
    fn rejects_ambiguous_multi_location_search() {
        let src = "def a():\n    return 1\ndef b():\n    return 1\n";
        let err = DiffEngine::apply(src, "    return 1", "    return 2").unwrap_err();
        assert!(err.to_string().contains("2 locations"));
    }

    #[test]
    fn rejects_noop_diff() {
        let src = "def a():\n    return 1\n";
        let err = DiffEngine::apply(src, "    return 1", "    return 1").unwrap_err();
        assert!(err.to_string().contains("No-op"));
    }
}
