//! Deterministic checks on audit-report claims before the report is written.

/// Returns the reason to reject `report`, or None.
pub(crate) fn check(report: &str, evidence: &str) -> Option<String> {
    let searched = evidence.lines().any(|l| {
        l.starts_with("[SEARCH_CODE_OK]") || l.starts_with("[SEARCH_CHECKED_OK]")
    });
    if report.trim_start().starts_with('{') {
        return Some("Report is a JSON object. Write Markdown; halt is a separate action.".into());
    }
    for line in report.lines() {
        let low = line.to_ascii_lowercase();
        if !searched
            && low.contains("searched")
            && !low.contains("not searched")
            && !low.contains("unsearched")
        {
            return Some("Report says 'searched' but no search ran. Run the search or state NOT SEARCHED.".into());
        }

        let tokens: Vec<&str> = line
            .split(|c: char| !(c.is_ascii_alphanumeric() || "_./:-".contains(c)))
            .collect();
        for token in &tokens {
            let Some(end) = token.find(".rs") else { continue };
            let path = &token[..end + 3];
            let Ok(body) = std::fs::read_to_string(path) else { continue };
            let len = body.lines().count();
            if let Some(n) = token[end + 3..].strip_prefix(':').and_then(leading_number) {
                if n > len {
                    return Some(format!("{path}:{n} is past the end of the file ({len} lines)."));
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
                    return Some(format!("{path} cited as L1-L{n} but has {len} lines."));
                }
            }
        }

        if let Some((_, claim)) = low.split_once("demonstrated by") {
            if claim.contains("test") && !claim.starts_with(" existing test/log") {
                let original = &line[line.len() - claim.len()..];
                let found = original.split('`').skip(1).step_by(2).any(|name| {
                    !name.is_empty()
                        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        && test_exists(name, &tokens, evidence)
                });
                if !found {
                    return Some("'Demonstrated by test' must name an existing test function in backticks, else write 'source-traced only'.".into());
                }
            }
        }
    }
    None
}

fn leading_number(s: &str) -> Option<usize> {
    let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn test_exists(name: &str, tokens: &[&str], evidence: &str) -> bool {
    let needle = format!("fn {name}(");
    evidence.contains(&needle)
        || tokens.iter().any(|t| {
            t.find(".rs").is_some_and(|end| {
                std::fs::read_to_string(&t[..end + 3]).is_ok_and(|b| b.contains(&needle))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::check;

    #[test]
    fn rejects_search_claim_without_search() {
        assert!(check("- Searched: mission_*.md", "[READ_OK] a.rs\n").is_some());
        assert!(check("- Searched: mission_*.md", "[SEARCH_CODE_OK] Path: . | Query: x\n").is_none());
        assert!(check("- tests: NOT SEARCHED", "").is_none());
    }

    #[test]
    fn rejects_unnamed_test_claim() {
        assert!(check("(Demonstrated by unit tests in `x.rs`).", "").is_some());
        assert!(check("Demonstrated by test `real_one`.", "fn real_one() {}").is_none());
    }

    #[test]
    fn rejects_json_and_worded_ranges() {
        assert!(check("{\n  \"halt\": true\n}", "").is_some());
        assert!(check("- src/lib.rs (read in full, L1-L999999)", "").is_some());
    }

    #[test]
    fn rejects_bad_line_ranges() {
        // Unit tests run from the crate directory.
        assert!(check("`src/lib.rs:999999`", "").is_some());
        assert!(check("`src/lib.rs` (L1-L999999)", "").is_some());
    }
}
