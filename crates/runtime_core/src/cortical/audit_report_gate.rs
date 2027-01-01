//! Deterministic checks on audit-report claims before the report is written.

/// Returns the reason to reject `report`, or None.
pub(crate) fn check(report: &str, evidence: &str) -> Option<String> {
    if report.trim_start().starts_with('{') {
        return Some("Report is a JSON object. Write Markdown; halt is a separate action.".into());
    }

    let stripped_ev = crate::evidence_ledger::strip_read_bodies_for_markers(evidence);
    let search_records = collect_search_records(&stripped_ev);
    let cmd_lines: Vec<&str> = stripped_ev
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            t.starts_with("[CMD_OK]")
                || t.starts_with("[ACTION FAILED]")
                || t.starts_with("[CMD_ERR]")
        })
        .collect();
    let read_paths = collect_read_paths(evidence);
    let searched = !search_records.is_empty();
    let lines: Vec<&str> = report.lines().collect();

    for (idx, line) in lines.iter().enumerate() {
        let low = line.to_ascii_lowercase();
        if let Some(reason) = check_search_line(line, &low, searched, &search_records, &read_paths) {
            return Some(reason);
        }

        let tokens: Vec<&str> = line
            .split(|c: char| !(c.is_ascii_alphanumeric() || "_./:-".contains(c)))
            .collect();
        for token in &tokens {
            let Some(end) = token.find(".rs") else { continue };
            let path = &token[..end + 3];
            let Some((resolved_path, body)) = resolve_rs_body(path, evidence) else {
                continue;
            };
            let len = body.lines().count();
            if let Some(n) = token[end + 3..].strip_prefix(':').and_then(leading_number) {
                if n == 0 || n > len {
                    return Some(format!(
                        "{resolved_path}:{n} is out of bounds (file has {len} lines)."
                    ));
                }
            }
            // "(L1-Ln)" claims the whole file, so n must match its length.
            let claimed = line
                .split_once(path)
                .and_then(|(_, rest)| rest.split(".rs").next())
                .and_then(|rest| rest.split_once("L1-L"))
                .and_then(|(_, n)| leading_number(n));
            if let Some(n) = claimed {
                if n.abs_diff(len) > 1 {
                    return Some(format!("{resolved_path} cited as L1-L{n} but has {len} lines."));
                }
            }
        }

        if let Some(pos) = low.find("demonstrated by") {
            let claim = &low[pos + "demonstrated by".len()..];
            if claim.contains("test") || claim.contains("existing test/log") {
                let start = idx.saturating_sub(6);
                let mut block_lines = Vec::new();
                for &prev in lines[start..=idx].iter().rev() {
                    if prev.trim_start().starts_with('#') && !block_lines.is_empty() {
                        break;
                    }
                    block_lines.push(prev);
                }
                let found = block_lines.iter().any(|bl| {
                    let bl_tokens: Vec<&str> = bl
                        .split(|c: char| !(c.is_ascii_alphanumeric() || "_./:-".contains(c)))
                        .collect();
                    bl.split('`').skip(1).step_by(2).any(|name| {
                        !name.is_empty()
                            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                            && test_exists(name, &bl_tokens, evidence)
                    })
                });
                let has_cmd_log = claim.contains("log")
                    && !cmd_lines.is_empty()
                    && block_lines.iter().any(|bl| {
                        bl.contains("[CMD_OK]")
                            || bl.contains("[ACTION FAILED]")
                            || bl.contains("[CMD_ERR]")
                            || bl.split('`').skip(1).step_by(2).any(|bt| {
                                !bt.is_empty()
                                    && bt != "CMD_OK"
                                    && cmd_lines.iter().any(|cl| cl.contains(bt))
                            })
                    });
                if !found && !has_cmd_log {
                    return Some("'Demonstrated by test' must name an existing test function in backticks, else write 'source-traced only'.".into());
                }
            }
        }
    }
    None
}

fn collect_search_records(evidence: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in evidence.lines() {
        let t = line.trim_start();
        if !(t.starts_with("[SEARCH_CODE_OK]") || t.starts_with("[SEARCH_CHECKED_OK]")) {
            continue;
        }
        let path = t
            .split_once("Path:")
            .map(|(_, rest)| rest.split('|').next().unwrap_or("").trim())
            .unwrap_or("")
            .to_string();
        let query = t
            .split_once("Query:")
            .map(|(_, rest)| rest.trim().trim_matches('\'').trim_matches('"'))
            .unwrap_or("")
            .to_string();
        out.push((path, query));
    }
    out
}

fn collect_read_paths(evidence: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in evidence.lines() {
        let t = line.trim_start();
        let cand = if let Some(rest) = t.strip_prefix("[READ_OK]") {
            rest.trim()
        } else if let Some(rest) = t.strip_prefix("[READ_CHUNK_OK] File:") {
            rest.split('|').next().unwrap_or("").trim()
        } else if let Some(rest) = t.strip_prefix("[READ_FUNCTION_OK]") {
            rest.split(':').next().unwrap_or("").trim()
        } else {
            continue;
        };
        if !cand.is_empty() && !out.iter().any(|p| p == cand) {
            out.push(cand.to_string());
        }
    }
    out
}

fn clean_search_claim_token(tok: &str) -> &str {
    let mut t = tok.trim_matches(|c: char| {
        !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '*' | '?'))
    });
    loop {
        let prev = t;
        t = t.trim_start_matches("**").trim_end_matches("**");
        if t.starts_with('*') && !t.starts_with("*.") && !t.starts_with("*/") {
            t = &t[1..];
        }
        if t.ends_with('*') && !t.ends_with("/*") && !t.ends_with(".*") {
            t = &t[..t.len() - 1];
        }
        t = t.trim_matches(|c: char| {
            !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '*' | '?'))
        });
        if t == prev {
            break;
        }
    }
    t
}

fn path_matches(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim_end_matches('/'), b.trim_end_matches('/'));
    !a.is_empty()
        && !b.is_empty()
        && (a == b || a.ends_with(&format!("/{b}")) || b.ends_with(&format!("/{a}")))
}

fn clean_val(s: &str) -> String {
    clean_search_claim_token(s.trim()).trim_matches(|c| c == '\'' || c == '"').to_string()
}

fn check_search_line(
    line: &str,
    low: &str,
    searched: bool,
    records: &[(String, String)],
    read_paths: &[String],
) -> Option<String> {
    let trimmed = low
        .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '*' | '+' | '`'))
        .trim_start();
    let negated = low.contains("not searched")
        || low.contains("unsearched")
        || low.contains("no search")
        || low.contains("not run")
        || trimmed.starts_with("search: none")
        || trimmed.starts_with("search: n/a");
    if negated {
        return None;
    }
    let is_heading = low.trim_start().starts_with('#');
    let is_inv = !is_heading
        && (trimmed.starts_with("search:")
            || trimmed.starts_with("**search:")
            || (low.contains("path:") && low.contains("query:")));
    if is_inv {
        if !searched {
            return Some(
                "Report says 'searched' but no search ran. Run the search or state NOT SEARCHED."
                    .into(),
            );
        }
        if let Some(unmatched) = unmatched_inventory_claim(line, low, records) {
            return Some(format!(
                "Report claims '{unmatched}' was searched, but no matching [SEARCH_CODE_OK]/[SEARCH_CHECKED_OK] exists in evidence."
            ));
        }
        return None;
    }
    if !low.contains("searched") {
        return None;
    }
    let reads = if searched { read_paths } else { &[] };
    let unmatched = unmatched_search_claim(line, records, reads);
    if !searched && (unmatched.is_some() || (!is_heading && unmatched_search_targets_only(line))) {
        return Some(
            "Report says 'searched' but no search ran. Run the search or state NOT SEARCHED."
                .into(),
        );
    }
    unmatched.map(|u| {
        format!(
            "Report claims '{u}' was searched, but no matching [SEARCH_CODE_OK]/[SEARCH_CHECKED_OK] exists in evidence."
        )
    })
}

fn unmatched_inventory_claim(line: &str, low: &str, records: &[(String, String)]) -> Option<String> {
    let mut pairs: Vec<(Option<String>, String)> = Vec::new();
    if let (Some(pi), Some(qi)) = (low.find("path:"), low.find("query:")) {
        let p_end = line[pi..].find('|').map(|o| pi + o).unwrap_or(qi.max(pi + 5));
        let dp = clean_val(line.get(pi + 5..p_end).unwrap_or(""));
        let dir = (!dp.is_empty() && dp != ".").then_some(dp);
        let q_raw = line[qi + 6..].split('|').next().unwrap_or("");
        let q = clean_val(q_raw.split(" (").next().unwrap_or(q_raw));
        if !q.is_empty() {
            pairs.push((dir, q));
        }
    } else if let Some(si) = low.find("search:") {
        let body = line[si + 7..].trim();
        let body = body.split(" (").next().unwrap_or(body).trim();
        let body_low = body.to_ascii_lowercase();
        let (q_part, dir) = match body_low.rfind(" in ") {
            Some(pos) => {
                let rhs = clean_val(&body[pos + 4..]);
                let d = (!rhs.is_empty() && rhs != ".").then_some(rhs);
                (body[..pos].trim(), d)
            }
            None => (body, None),
        };
        for seg in q_part.split(',') {
            let tok = clean_val(seg.trim().strip_prefix("and ").unwrap_or(seg));
            if !tok.is_empty() && !matches!(tok.to_ascii_lowercase().as_str(), "none" | "n/a") {
                pairs.push((dir.clone(), tok));
            }
        }
    }
    let bad: Vec<String> = pairs
        .into_iter()
        .filter(|(dir, q)| {
            let ql = q.to_ascii_lowercase();
            !records.iter().any(|(rp, rq)| {
                let rql = rq.to_ascii_lowercase();
                let q_ok = (!rql.is_empty() && (rql == ql || rql.contains(&ql)))
                    || (dir.is_none() && path_matches(rp, q));
                let d_ok = dir.as_deref().is_none_or(|d| path_matches(rp, d));
                q_ok && d_ok
            })
        })
        .map(|(_, q)| q)
        .collect();
    (!bad.is_empty()).then(|| bad.join(", "))
}

fn unmatched_search_targets_only(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    !low.contains("read in full")
}

fn unmatched_search_claim(
    line: &str,
    records: &[(String, String)],
    read_paths: &[String],
) -> Option<String> {
    let mut claims: Vec<String> = Vec::new();
    for tok in line.split_whitespace() {
        let t = clean_search_claim_token(tok);
        let low = t.to_ascii_lowercase();
        if t.is_empty()
            || matches!(
                low.as_str(),
                "searched" | "search" | "only" | "search_code" | "search_checked"
                    | "search_code_ok" | "search_checked_ok" | "read_file"
            )
        {
            continue;
        }
        let looks_like_target = t.contains('/')
            || t.contains('*')
            || t.contains('?')
            || t.ends_with(".rs")
            || t.ends_with(".md")
            || t.ends_with(".toml");
        if looks_like_target && !t.trim_end_matches('/').is_empty() {
            claims.push(t.to_string());
        }
    }
    if claims.is_empty() {
        return None;
    }
    let unmatched: Vec<&str> = claims
        .iter()
        .map(String::as_str)
        .filter(|claim| {
            let norm_claim = claim.trim_end_matches('/');
            let matched_search = records.iter().any(|(path, query)| {
                let norm_path = path.trim_end_matches('/');
                (!norm_path.is_empty()
                    && (norm_path == norm_claim
                        || norm_path.ends_with(&format!("/{norm_claim}"))
                        || norm_claim.ends_with(&format!("/{norm_path}"))))
                    || (!query.is_empty() && (query == norm_claim || query.contains(norm_claim)))
            });
            let matched_read = read_paths.iter().any(|path| {
                let rp = path.trim_end_matches('/');
                rp == norm_claim
                    || rp.ends_with(&format!("/{norm_claim}"))
                    || norm_claim.ends_with(&format!("/{rp}"))
            });
            !norm_claim.is_empty() && !matched_search && !matched_read
        })
        .collect();
    if unmatched.is_empty() {
        None
    } else {
        Some(unmatched.join(", "))
    }
}

fn resolve_rs_body(path: &str, evidence: &str) -> Option<(String, String)> {
    if let Ok(body) = std::fs::read_to_string(path) {
        return Some((path.to_string(), body));
    }
    if path.contains('/') {
        return None;
    }
    let suffix = format!("/{path}");
    for line in evidence.lines() {
        let t = line.trim_start();
        let cand = if let Some(rest) = t.strip_prefix("[READ_OK]") {
            rest.trim()
        } else if let Some(rest) = t.strip_prefix("[READ_CHUNK_OK] File:") {
            rest.split('|').next().unwrap_or("").trim()
        } else if let Some(rest) = t.strip_prefix("[READ_FUNCTION_OK]") {
            rest.split(':').next().unwrap_or("").trim()
        } else {
            continue;
        };
        if cand == path || cand.ends_with(&suffix) {
            if let Ok(body) = std::fs::read_to_string(cand) {
                return Some((cand.to_string(), body));
            }
        }
    }
    None
}

fn leading_number(s: &str) -> Option<usize> {
    let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn body_has_test_fn(body: &str, name: &str) -> bool {
    let needle = format!("fn {name}(");
    let lines: Vec<&str> = body.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        if !line.contains(&needle) {
            continue;
        }
        let start = idx.saturating_sub(3);
        if lines[start..=idx]
            .iter()
            .any(|l| l.contains("#[test]") || l.contains("#[tokio::test]"))
        {
            return true;
        }
    }
    false
}

fn test_exists(name: &str, tokens: &[&str], evidence: &str) -> bool {
    body_has_test_fn(evidence, name)
        || tokens.iter().any(|t| {
            t.find(".rs").is_some_and(|end| {
                resolve_rs_body(&t[..end + 3], evidence)
                    .is_some_and(|(_, b)| body_has_test_fn(&b, name))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::check;

    #[test]
    fn rejects_search_claim_without_matching_search() {
        assert!(check("- Searched: mission_*.md", "[READ_OK] a.rs\n").is_some());
        assert!(
            check(
                "- mission_*.md / test_evidence/ - Searched only.",
                "[SEARCH_CODE_OK] Path: /repo/crates/runtime_core/src | Query: 'mission_completion_authorized'\n"
            )
            .is_some()
        );
        assert!(
            check(
                "- Searched: mission_*.md",
                "[SEARCH_CODE_OK] Path: . | Query: 'mission_*.md'\n"
            )
            .is_none()
        );
        assert!(check("- tests: NOT SEARCHED", "").is_none());
        assert!(
            check(
                "### 1. Files Inspected (Read in Full vs. Searched)\n- **Searched, artifacts):**\n- `crates/runtime_core/src/orchestrator_v2/planner/tests.rs` (searched)\n",
                "[READ_OK] crates/runtime_core/src/orchestrator_v2/planner/tests.rs\n[SEARCH_CODE_OK] Path: . | Query: 'x'\n"
            )
            .is_none()
        );
    }

    #[test]
    fn rejects_unnamed_test_claim_and_accepts_block_test() {
        assert!(check("(Demonstrated by unit tests in `x.rs`).", "").is_some());
        assert!(check("- Label: demonstrated by existing test/log.", "").is_some());
        assert!(check("Demonstrated by test `prod_fn`.", "pub(crate) fn prod_fn() {}").is_some());
        assert!(check("Demonstrated by test `real_one`.", "#[test]\nfn real_one() {}").is_none());
        let block = "- Evidence: `real_one` test\n- Label: demonstrated by existing test/log.";
        assert!(check(block, "#[test]\nfn real_one() {}").is_none());
        let read_ev = "[READ_OK] crates/runtime_core/src/a.rs\nFULL FILE CONTENT:\nlet m = \"[CMD_OK]\";\n";
        let prose_log = "- `a.rs` bypasses CMD_OK check.\n- Label: demonstrated by existing test/log.";
        assert!(check(prose_log, read_ev).is_some());
        let real_cmd = "[CMD_OK] Command: cargo test\n";
        assert!(check("- Evidence: [CMD_OK] `cargo test`\n- Label: demonstrated by existing test/log.", real_cmd).is_none());
    }

    #[test]
    fn rejects_fabricated_search_inventory_lines() {
        let ev = "[READ_OK] crates/runtime_core/src/cortical/audit_report_gate.rs\n";
        assert!(check("- Search: audit_report_gate in crates/runtime_core/src (Match: crates/runtime_core/src/cortical/audit_report_gate.rs)", ev).is_some());
        assert!(check("- Path: `crates/runtime_core/src` | Query: `audit_report_gate`", ev).is_some());
        assert!(check("- `crates/runtime_core/src/cortical/audit_report_gate.rs` (searched)", ev).is_some());
        let s_ev = "[SEARCH_CODE_OK] Path: crates/runtime_core/src | Query: 'other_fn'\n";
        assert!(check("- Search: audit_report_gate in crates/runtime_core/src", s_ev).is_some());
        let ok_ev = "[SEARCH_CODE_OK] Path: crates/runtime_core/src | Query: 'audit_report_gate'\n";
        assert!(check("- Search: audit_report_gate in crates/runtime_core/src", ok_ev).is_none());
    }

    #[test]
    fn rejects_json_and_worded_ranges() {
        assert!(check("{\n  \"halt\": true\n}", "").is_some());
        assert!(check("- src/lib.rs (read in full, L1-L999999)", "").is_some());
    }

    #[test]
    fn rejects_bad_line_ranges_including_short_names() {
        assert!(check("`src/lib.rs:999999`", "").is_some());
        assert!(check("`src/lib.rs` (L1-L999999)", "").is_some());
        assert!(check("`lib.rs:999999`", "[READ_OK] src/lib.rs\n").is_some());
    }
}
