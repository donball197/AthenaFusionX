use super::tag;
use super::{
    looks_like_workspace_path, parse_cmd_ok_command, starts_with_any, READ_BODY_RESET_TAGS,
};

/// True when evidence records a successful, path/query-bound search.
///
/// Accepts either:
///   [SEARCH_CODE_OK] Path: <path> | Query: '<query>'
///   MATCHES:
///
/// or the executor's exact no-match result:
///   [SEARCH_CODE_OK] Path: <path> | Query: '<query>'
///   No code matches found in specified path.
///
/// The no-match phrase must be the exact standalone executor line inside
/// the marker block, and the block must have no MATCHES: section. A phrase
/// embedded in source output is not absence proof. Line-anchored scanning
/// keeps a marker string inside another block's body from being treated
/// as a real marker.
pub fn search_checked_satisfied(evidence: &str, expected: &str) -> bool {
    let Some((path_part, term_part)) = split_search_checked_expected(expected) else {
        return false;
    };
    let lines = non_read_body_lines(evidence);

    search_code_ok_matches_checked(&lines, &path_part, &term_part)
        || discovery_cmd_satisfies_checked(&lines, &path_part, &term_part)
        || (!path_part.is_empty() && path_not_found_satisfies_checked(&lines, &path_part))
}

fn split_search_checked_expected(expected: &str) -> Option<(String, String)> {
    let expected = expected.trim().to_lowercase();
    let (path_part, term_part) = match expected.split_once(':') {
        Some((p, t)) if looks_like_workspace_path(p.trim()) => {
            let t0 = p.trim().trim_matches('/');
            let path = if t0 == "." { String::new() } else { t0.to_string() };
            (path, t.trim().to_string())
        }
        _ => (String::new(), expected),
    };
    (!term_part.is_empty()).then_some((path_part, term_part))
}

fn non_read_body_lines(evidence: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_read_body = false;
    for line in evidence.lines() {
        let t = line.trim_start();
        if t.starts_with("FULL FILE CONTENT:") || t.starts_with("CONTENT:") {
            in_read_body = true;
            continue;
        }
        if in_read_body {
            if starts_with_any(t, &READ_BODY_RESET_TAGS) {
                in_read_body = false;
            } else {
                continue;
            }
        }
        out.push(line);
    }
    out
}

fn search_code_ok_matches_checked(lines: &[&str], path_part: &str, term_part: &str) -> bool {
    let mut i = 0usize;
    while i < lines.len() {
        let Some(header_body) = lines[i].trim_start().strip_prefix(tag::SEARCH_CODE_OK) else {
            i += 1;
            continue;
        };

        let header = header_body.trim();
        let mut has_matches = false;
        let mut exact_no_match = false;
        let mut j = i + 1;

        while j < lines.len() {
            let next = lines[j].trim_start();
            if next.starts_with('[')
                && !next.starts_with("[MATCHES")
                && !next.starts_with("[FALLBACK")
            {
                break;
            }
            if next.starts_with("MATCHES:") {
                has_matches = true;
            }
            if next.trim() == "No code matches found in specified path." {
                exact_no_match = true;
            }
            j += 1;
        }

        if has_matches || exact_no_match {
            if let Some((path_field, query_field)) = header.split_once("| Query:") {
                if let Some(recorded_path) = path_field.trim().strip_prefix("Path:") {
                    let recorded_path = recorded_path.trim().trim_matches('/').to_lowercase();
                    let recorded_query = query_field
                        .trim()
                        .trim_matches(|c| c == '\'' || c == '"' || c == '`')
                        .to_lowercase();

                    if !recorded_query.is_empty() {
                        let path_ok = path_part.is_empty()
                            || recorded_path == path_part
                            || recorded_path.ends_with(&format!("/{}", path_part));
                        let query_ok = if has_matches {
                            recorded_query.contains(term_part)
                        } else {
                            recorded_query == term_part
                                || recorded_query.split('|').any(|alt| alt.trim() == term_part)
                        };
                        if path_ok && query_ok {
                            return true;
                        }
                    }
                }
            }
        }
        i = j;
    }
    false
}

fn discovery_cmd_satisfies_checked(lines: &[&str], path_part: &str, term_part: &str) -> bool {
    let term_clean = term_part.trim_end_matches('/');
    let looks_like_fs_probe = term_part.contains('*')
        || term_part.contains('?')
        || term_part.ends_with('/')
        || term_clean.contains('.')
        || term_clean.contains('_');
    if !looks_like_fs_probe || term_clean.is_empty() {
        return false;
    }

    let mut idx = 0usize;
    while idx < lines.len() {
        let Some(cmd_raw) = parse_cmd_ok_command(lines[idx].trim_start()) else {
            idx += 1;
            continue;
        };
        let cmd_lower = cmd_raw.trim().to_lowercase();
        let is_discovery = cmd_lower.contains("find ")
            || cmd_lower.starts_with("ls ")
            || cmd_lower.contains(" ls ")
            || cmd_lower.contains("&& ls ")
            || cmd_lower.starts_with("stat ")
            || cmd_lower.contains(" stat ")
            || cmd_lower.starts_with("test ")
            || cmd_lower.contains(" test ")
            || cmd_lower.contains("rg --files");

        let mut status_ok = false;
        let mut body_has_term = false;
        let mut body_truncated = false;
        let mut k = idx + 1;
        while k < lines.len() {
            let nt = lines[k].trim_start();
            if nt.starts_with('[') && !nt.starts_with("[CMD_HASH]") {
                break;
            }
            if nt.contains("Status: exit status: 0") || nt.contains("Status: 0") {
                status_ok = true;
            }
            if nt.to_lowercase().contains(term_clean) {
                body_has_term = true;
            }
            if nt.contains("TRUNCATED") {
                body_truncated = true;
            }
            k += 1;
        }
        let path_ok = path_part.is_empty() || cmd_lower.contains(path_part);
        let cmd_has_term = cmd_lower.contains(term_part) || cmd_lower.contains(term_clean);
        let output_complete = !body_truncated && !command_cannot_prove_absence(&cmd_lower);
        if is_discovery
            && status_ok
            && path_ok
            && (body_has_term || (cmd_has_term && output_complete))
        {
            return true;
        }
        idx = k;
    }
    false
}

fn path_not_found_satisfies_checked(lines: &[&str], path_part: &str) -> bool {
    lines.iter().any(|line| {
        line.trim_start()
            .strip_prefix("[ACTION FAILED] OS rejected action: PATH_NOT_FOUND:")
            .and_then(|rest| rest.split_once(" does not exist in the workspace"))
            .is_some_and(|(missing_raw, _)| {
                let missing = missing_raw.trim().trim_matches('/').to_lowercase();
                missing == path_part || missing.ends_with(&format!("/{}", path_part))
            })
    })
}

pub fn search_term_satisfied(evidence: &str, expected: &str) -> bool {
    let expected = expected.trim().to_lowercase();
    // Split on the FIRST colon only when the prefix looks like a workspace
    // path. Otherwise keep the whole expectation as a term: a term that
    // contains a colon (e.g. "std::io") would otherwise be misparsed as
    // path "std", term "io" and could never match. When path_part is empty,
    // path binding is intentionally skipped below.
    let (path_part, term_part) = match expected.split_once(':') {
        Some((p, t)) if looks_like_workspace_path(p.trim()) => {
            // Trim BOTH leading and trailing slashes. The planner may emit
            // `bins/:todo!` (trailing slash from mission text "bins/") or
            // `/bins/:todo!` (absolute path form). Evidence records
            // `Path: .../bins` without a trailing slash. trim_end_matches
            // alone is insufficient for the leading-slash form because
            // `format!("/{}", "/bins")` produces "//bins" which never
            // matches a real evidence path.
            (
                {
                    let t0 = p.trim().trim_matches('/');
                    if t0 == "." {
                        String::new()
                    } else {
                        t0.to_string()
                    }
                },
                t.trim().to_string(),
            )
        }
        _ => (String::new(), expected.clone()),
    };

    if term_part.is_empty() {
        return false;
    }

    // Parse markers ONLY from lines that BEGIN with [SEARCH_CODE_OK]
    // (after optional leading whitespace). A [SEARCH_CODE_OK] occurring
    // inside a MATCHES: body -- e.g. as a string literal in a test that
    // exercises this parser, or a doc comment documenting the marker
    // format -- is DATA, not a marker. The previous split-on-substring
    // implementation treated any occurrence as a marker start, so any
    // file whose content contained the literal marker string could spoof
    // a search result for a directory that was never searched. Confirmed
    // live: a `crates` search that matched evidence_markers.rs's own
    // unit tests "satisfied" a `bins:...` criterion because the test
    // source contains a fabricated marker string.
    let lines: Vec<&str> = evidence.lines().collect();
    let mut i = 0usize;
    while i < lines.len() {
        let Some(header_body) = lines[i].trim_start().strip_prefix(tag::SEARCH_CODE_OK) else {
            i += 1;
            continue;
        };
        let header = header_body.trim();

        // Scan forward for MATCHES:. A new marker line ends the block.
        let mut has_matches = false;
        let mut j = i + 1;
        while j < lines.len() {
            let next = lines[j].trim_start();
            if next.starts_with('[')
                && !next.starts_with("[MATCHES")
                && !next.starts_with("[FALLBACK")
            {
                break;
            }
            if next.starts_with("MATCHES:") {
                has_matches = true;
            }
            j += 1;
        }

        if has_matches {
            if let Some((path_field, query_field)) = header.split_once("| Query:") {
                if let Some(recorded_path) = path_field.trim().strip_prefix("Path:") {
                    let recorded_path = recorded_path.trim().trim_matches('/').to_lowercase();
                    let recorded_query = query_field
                        .trim()
                        .trim_matches(|c| c == '\'' || c == '"' || c == '`')
                        .to_lowercase();
                    if !recorded_query.is_empty() {
                        let path_ok = path_part.is_empty()
                            || recorded_path == path_part
                            || recorded_path.ends_with(&format!("/{}", path_part));
                        if path_ok && recorded_query.contains(&term_part) {
                            return true;
                        }
                    }
                }
            }
        }
        i = j;
    }
    false
}

/// Output of this command cannot prove absence of a term: it is windowed
/// (head/tail) or filtered/inverted (grep -v, find -not / !).
pub(crate) fn command_cannot_prove_absence(command: &str) -> bool {
    let c = command.to_lowercase();
    if c.contains(" -not ") || c.contains(" ! ") {
        return true;
    }
    c.split('|').skip(1).any(|seg| {
        let s = seg.trim();
        let windowed =
            s == "head" || s.starts_with("head ") || s == "tail" || s.starts_with("tail ");
        let inverted = (s.starts_with("grep") || s.starts_with("egrep") || s.starts_with("rg"))
            && s.split_whitespace().any(|w| {
                w == "--invert-match"
                    || (w.starts_with('-') && !w.starts_with("--") && w.contains('v'))
            });
        windowed || inverted
    })
}
