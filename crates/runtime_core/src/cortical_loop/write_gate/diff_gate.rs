//! Unified diff fence validation and @@ hunk header count normalization.

struct DiffScanSummary {
    has_diff_hunk: bool,
    has_noop_diff: bool,
    diff_parse_err: Option<String>,
    unclosed_diff_fence: bool,
    has_unified_hdr: bool,
    has_raw_minus: bool,
    has_raw_plus: bool,
}

fn parse_unified_hunk_header(line: &str) -> Option<(usize, usize)> {
    // W-01: parse strict unified-diff structure inside closed ```diff fences.
    let rest = line.strip_prefix("@@ ")?;
    let end = rest.find(" @@")?;
    let range_part = rest[..end].trim();
    let mut parts = range_part.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    if parts.next().is_some() {
        return None;
    }
    let parse_range = |r: &str| -> Option<usize> {
        let mut it = r.split(',');
        let _start: usize = it.next()?.parse().ok()?;
        let count: usize = match it.next() {
            Some(c) => c.parse().ok()?,
            None => 1,
        };
        if it.next().is_some() {
            return None;
        }
        Some(count)
    };
    Some((parse_range(old_part)?, parse_range(new_part)?))
}

/// Returns Ok(is_structural_noop) or Err(reason).
fn validate_fenced_unified_diff(lines: &[&str]) -> Result<bool, String> {
    let mut idx = 0usize;
    let mut saw_minus_hdr = false;
    let mut saw_plus_hdr = false;
    let mut saw_hunk = false;
    let mut minus_lines: Vec<&str> = Vec::new();
    let mut plus_lines: Vec<&str> = Vec::new();

    while idx < lines.len() {
        let line = lines[idx];
        if line.starts_with("diff --git ") || line.starts_with("index ") {
            idx += 1;
            continue;
        }
        if line.starts_with("--- ") {
            saw_minus_hdr = true;
            saw_plus_hdr = false;
            idx += 1;
            continue;
        }
        if line.starts_with("+++ ") {
            if !saw_minus_hdr {
                return Err("+++ header without preceding --- header".to_string());
            }
            saw_plus_hdr = true;
            idx += 1;
            continue;
        }
        if line.starts_with("@@ ") {
            if !(saw_minus_hdr && saw_plus_hdr) {
                return Err("hunk header missing ---/+++ file headers".to_string());
            }
            let (old_expected, new_expected) = parse_unified_hunk_header(line)
                .ok_or_else(|| format!("malformed @@ hunk header: {line}"))?;
            saw_hunk = true;
            idx += 1;
            let (old_seen, new_seen, next_idx) =
                consume_hunk_body(lines, idx, &mut minus_lines, &mut plus_lines)?;
            idx = next_idx;
            if old_seen != old_expected || new_seen != new_expected {
                return Err(format!(
                    "hunk line counts do not match @@ header ({line}: saw old={old_seen}, new={new_seen}; expected old={old_expected}, new={new_expected})"
                ));
            }
            continue;
        }
        let sample: String = line.chars().take(80).collect();
        return Err(format!("non-unified-diff content inside ```diff block: {sample:?}"));
    }

    if !(saw_minus_hdr && saw_plus_hdr && saw_hunk) {
        return Err(format!(
            "missing unified ---/+++ headers or @@ hunk (---={saw_minus_hdr}, +++={saw_plus_hdr}, @@={saw_hunk})"
        ));
    }
    if minus_lines.is_empty() && plus_lines.is_empty() {
        return Err("hunk contains no changed lines".to_string());
    }
    // W-02: exact raw line equality is a structural heuristic only,
    // NOT a proof of semantic equivalence.
    let is_structural_noop = !minus_lines.is_empty() && minus_lines == plus_lines;
    Ok(is_structural_noop)
}

fn consume_hunk_body<'a>(
    lines: &[&'a str],
    mut idx: usize,
    minus_lines: &mut Vec<&'a str>,
    plus_lines: &mut Vec<&'a str>,
) -> Result<(usize, usize, usize), String> {
    let mut old_seen = 0usize;
    let mut new_seen = 0usize;
    while idx < lines.len() {
        let hline = lines[idx];
        if hline.starts_with("@@ ") || hline.starts_with("--- ") || hline.starts_with("diff --git ")
        {
            break;
        }
        if hline == r"\ No newline at end of file" {
            idx += 1;
            continue;
        }
        if let Some(rest) = hline.strip_prefix('-') {
            old_seen += 1;
            minus_lines.push(rest);
        } else if let Some(rest) = hline.strip_prefix('+') {
            new_seen += 1;
            plus_lines.push(rest);
        } else if hline.starts_with(' ') {
            old_seen += 1;
            new_seen += 1;
        } else {
            let sample: String = hline.chars().take(80).collect();
            return Err(format!("invalid non-diff line inside unified hunk: {sample:?}"));
        }
        idx += 1;
    }
    Ok((old_seen, new_seen, idx))
}

fn scan_diff_fences(content: &str) -> DiffScanSummary {
    let mut in_fence = false;
    let mut fence_is_diff = false;
    let mut fence_lines: Vec<&str> = Vec::new();
    let mut summary = DiffScanSummary {
        has_diff_hunk: false,
        has_noop_diff: false,
        diff_parse_err: None,
        unclosed_diff_fence: false,
        has_unified_hdr: false,
        has_raw_minus: false,
        has_raw_plus: false,
    };

    for line in content.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("```") {
            if !in_fence {
                in_fence = true;
                fence_is_diff = rest.trim().to_ascii_lowercase().starts_with("diff");
                fence_lines.clear();
            } else {
                if fence_is_diff {
                    match validate_fenced_unified_diff(&fence_lines) {
                        Ok(true) => summary.has_noop_diff = true,
                        Ok(false) => summary.has_diff_hunk = true,
                        Err(msg) => {
                            if summary.diff_parse_err.is_none() {
                                summary.diff_parse_err = Some(msg);
                            }
                        }
                    }
                }
                in_fence = false;
                fence_is_diff = false;
                fence_lines.clear();
            }
            continue;
        }
        if in_fence {
            if fence_is_diff {
                fence_lines.push(line);
            }
        } else {
            if t.starts_with("@@ ") {
                summary.has_unified_hdr = true;
            }
            if line.starts_with('-') && !line.starts_with("---") && !line.starts_with("- ") {
                summary.has_raw_minus = true;
            }
            if line.starts_with('+') && !line.starts_with("+++") && !line.starts_with("+ ") {
                summary.has_raw_plus = true;
            }
        }
    }
    if in_fence && fence_is_diff {
        summary.unclosed_diff_fence = true;
    }
    summary
}

pub(super) fn check_minimal_diff_requirement(
    objective: &str,
    content: &str,
    defects: &mut Vec<String>,
) {
    let diff_req_lower =
        objective.split("\nLINEAGE CONTEXT:").next().unwrap_or(objective).to_ascii_lowercase();
    if content.contains("NO_DEFECT")
        || !(diff_req_lower.contains("exact minimal diff")
            || diff_req_lower.contains("minimal diff")
            || diff_req_lower.contains("proposed patch design"))
    {
        return;
    }

    let summary = scan_diff_fences(content);
    if summary.has_noop_diff && !summary.has_diff_hunk {
        defects.push(
            "proposed diff matches the structural no-op heuristic (removed lines equal added lines; heuristic only, not a proof of semantic equivalence); provide a genuine minimal fix or report `NO_DEFECT`"
                .to_string(),
        );
    } else if !summary.has_diff_hunk && summary.unclosed_diff_fence {
        defects.push(
            "objective requests an exact minimal diff, but ```diff fence is unclosed; close the fenced block with a real diff hunk or report `NO_DEFECT`"
                .to_string(),
        );
    } else if !summary.has_diff_hunk
        && summary.has_unified_hdr
        && (summary.has_raw_minus || summary.has_raw_plus)
    {
        defects.push(
            "proposed diff must be wrapped in a fenced ```diff code block with a real diff hunk (not bare `-`/`+` lines)"
                .to_string(),
        );
    } else if !summary.has_diff_hunk {
        if let Some(reason) = summary.diff_parse_err {
            defects.push(format!(
                "objective requests an exact minimal diff, but ```diff block has no real diff hunk ({reason}); provide a valid unified diff or report `NO_DEFECT`"
            ));
        } else {
            defects.push(
                "objective requests an exact minimal diff, but report contains no real diff hunk (closed ```diff block with ---/+++ headers and valid @@ hunk); provide the diff or report `NO_DEFECT`"
                    .to_string(),
            );
        }
    }
}

/// Recompute `@@ -a,b +c,d @@` counts from the hunk body inside ```diff fences,
/// and turn empty lines inside a hunk into context lines.
pub(crate) fn normalize_diff_hunk_headers(md: &str) -> String {
    let lines: Vec<&str> = md.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let (mut in_diff, mut in_hunk, mut i) = (false, false, 0usize);
    while i < lines.len() {
        let l = lines[i];
        if !in_diff {
            in_diff = l.trim_start().starts_with("```diff");
            out.push(l.to_string());
            i += 1;
            continue;
        }
        if l.trim_start().starts_with("```") {
            in_diff = false;
            in_hunk = false;
            out.push(l.to_string());
            i += 1;
            continue;
        }
        if l.starts_with("--- ") || l.starts_with("diff --git ") {
            in_hunk = false;
        }
        if let Some(rest) = l.strip_prefix("@@ ") {
            if let Some(end) = rest.find(" @@") {
                let tail = &rest[end + 3..];
                let mut p = rest[..end].split_whitespace();
                let start = |s: Option<&str>, c: char| -> Option<usize> {
                    s?.strip_prefix(c)?.split(',').next()?.parse().ok()
                };
                if let (Some(os), Some(ns)) = (start(p.next(), '-'), start(p.next(), '+')) {
                    let (mut o, mut n, mut j) = (0usize, 0usize, i + 1);
                    while j < lines.len() {
                        let h = lines[j];
                        if h.starts_with("@@ ")
                            || h.starts_with("--- ")
                            || h.starts_with("diff --git ")
                            || h.trim_start().starts_with("```")
                        {
                            break;
                        }
                        match h.chars().next() {
                            Some('+') => n += 1,
                            Some('-') => o += 1,
                            Some(' ') | None => {
                                o += 1;
                                n += 1;
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                    out.push(format!("@@ -{},{} +{},{} @@{}", os, o, ns, n, tail));
                    in_hunk = true;
                    i += 1;
                    continue;
                }
            }
        }
        if in_hunk && l.is_empty() {
            out.push(" ".to_string());
        } else {
            out.push(l.to_string());
        }
        i += 1;
    }
    let mut s = out.join("\n");
    if md.ends_with('\n') {
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod unified_diff_gate_tests {
    use super::super::deliverable_contract_defects;

    const OBJ: &str = "Write audit.md with proposed patch.\n\nROOT DIRECTIVE CONTEXT:\n5. Proposed patch location and exact minimal diff design.\nLINEAGE CONTEXT:\nnone";

    #[test]
    fn accepts_valid_unified_diff_with_context() {
        let report = "1. Root\n`x`\n5. Proposed patch\n```diff\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -10,3 +10,3 @@ fn f()\n let a = 1;\n-let b = 2;\n+let b = 3;\n let c = 4;\n```\n";
        let defs = deliverable_contract_defects(OBJ, report);
        assert!(defs.is_empty(), "{defs:?}");
    }

    #[test]
    fn rejects_prose_bullets_inside_diff_fence() {
        let report =
            "1. Root\n`x`\n5. Proposed patch\n```diff\n- remove old bug\n+ add new fix\n```\n";
        let defs = deliverable_contract_defects(OBJ, report);
        assert!(defs.iter().any(|d| d.contains("real diff hunk")), "{defs:?}");
    }

    #[test]
    fn rejects_headerless_diff_fence() {
        let report = "1. Root\n`x`\n5. Proposed patch\n```diff\n-old();\n+new();\n```\n";
        let defs = deliverable_contract_defects(OBJ, report);
        assert!(defs.iter().any(|d| d.contains("real diff hunk")), "{defs:?}");
    }

    #[test]
    fn rejects_mismatched_hunk_line_counts() {
        let report = "1. Root\n`x`\n5. Proposed patch\n```diff\n--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,1 @@\n-old();\n+new();\n```\n";
        let defs = deliverable_contract_defects(OBJ, report);
        assert!(defs.iter().any(|d| d.contains("line counts")), "{defs:?}");
    }

    #[test]
    fn rejects_empty_and_unclosed_diff_fence() {
        let empty = "1. Root\n`x`\n5. Proposed patch\n```diff\n```\n";
        let d1 = deliverable_contract_defects(OBJ, empty);
        assert!(d1.iter().any(|d| d.contains("real diff hunk")), "{d1:?}");

        let unclosed = "1. Root\n`x`\n5. Proposed patch\n```diff\n--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-a();\n+b();\n";
        let d2 = deliverable_contract_defects(OBJ, unclosed);
        assert!(d2.iter().any(|d| d.contains("unclosed")), "{d2:?}");
    }

    #[test]
    fn flags_structural_noop_with_heuristic_disclaimer() {
        let report = "1. Root\n`x`\n5. Proposed patch\n```diff\n--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-same();\n+same();\n```\n";
        let defs = deliverable_contract_defects(OBJ, report);
        assert!(defs.iter().any(|d| d.contains("structural no-op heuristic")), "{defs:?}");
    }

    #[test]
    fn indentation_change_is_not_flagged_as_structural_noop() {
        let report = "1. Root\n`x`\n5. Proposed patch\n```diff\n--- a/x.py\n+++ b/x.py\n@@ -1,1 +1,1 @@\n-  x()\n+    x()\n```\n";
        let defs = deliverable_contract_defects(OBJ, report);
        assert!(defs.is_empty(), "{defs:?}");
    }
}

#[cfg(test)]
mod normalize_hunk_tests {
    use super::normalize_diff_hunk_headers;

    #[test]
    fn fixes_hunk_counts() {
        let md = "```diff\n--- a/x.rs\n+++ b/x.rs\n@@ -249,3 +249,3 @@\n ctx\n-old\n+new\n ctx2\n ctx3\n```\n";
        assert!(normalize_diff_hunk_headers(md).contains("@@ -249,4 +249,4 @@"));
    }
}
