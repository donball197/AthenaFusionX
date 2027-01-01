use super::types::SemanticDefect;

fn strip_double_quoted_strings(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_str = false;
    let mut escaped = false;
    for ch in line.chars() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
                out.push('"');
            } else {
                out.push(' ');
            }
        } else {
            if ch == '"' {
                in_str = true;
            }
            out.push(ch);
        }
    }
    out
}

fn contains_word_call(code_part: &str, ident: &str) -> bool {
    let mut search_from = 0usize;
    while let Some(rel_idx) = code_part[search_from..].find(ident) {
        let abs = search_from + rel_idx;
        let prev_ok = abs == 0
            || !code_part[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let after = &code_part[abs + ident.len()..];
        let trimmed = after.trim_start();
        if prev_ok && trimmed.starts_with('!') {
            let after_bang = trimmed[1..].trim_start();
            if after_bang.starts_with('(') {
                return true;
            }
        }
        search_from = abs + ident.len();
    }
    false
}

/// Scans a Rust source file for unfinished stub macros (`todo!`,
/// `unimplemented!`) and explicit future-stub comments outside `#[cfg(test)]`.
pub fn scan_rust_semantic_defects(rel_path: &str, src: &str) -> Vec<SemanticDefect> {
    let mut defects = Vec::new();
    let mut pending_cfg_test = false;
    let mut in_test_mod = false;
    let mut test_brace_depth: i32 = 0;

    for (idx, raw_line) in src.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        let cleaned = strip_double_quoted_strings(raw_line);

        if !in_test_mod && trimmed.starts_with("#[cfg(test)]") {
            pending_cfg_test = true;
            continue;
        }
        if pending_cfg_test {
            let opens = cleaned.matches('{').count() as i32;
            let closes = cleaned.matches('}').count() as i32;
            if opens > 0 {
                in_test_mod = true;
                pending_cfg_test = false;
                test_brace_depth = opens - closes;
                if test_brace_depth <= 0 {
                    in_test_mod = false;
                }
            } else if trimmed.ends_with(';') {
                pending_cfg_test = false;
            }
            continue;
        }
        if in_test_mod {
            let opens = cleaned.matches('{').count() as i32;
            let closes = cleaned.matches('}').count() as i32;
            test_brace_depth += opens - closes;
            if test_brace_depth <= 0 {
                in_test_mod = false;
                test_brace_depth = 0;
            }
            continue;
        }

        let (code_part, comment_part) = match cleaned.find("//") {
            Some(pos) => (&cleaned[..pos], &cleaned[pos + 2..]),
            None => (cleaned.as_str(), ""),
        };

        if contains_word_call(code_part, "todo") {
            defects.push(SemanticDefect {
                path: rel_path.to_string(),
                line: line_no,
                kind: "todo_macro".into(),
                snippet: trimmed.chars().take(120).collect(),
            });
        } else if contains_word_call(code_part, "unimplemented") {
            defects.push(SemanticDefect {
                path: rel_path.to_string(),
                line: line_no,
                kind: "unimplemented_macro".into(),
                snippet: trimmed.chars().take(120).collect(),
            });
        } else {
            let cl = comment_part.to_ascii_lowercase();
            if cl.contains("future implementation")
                || cl.contains("placeholder implementation")
                || cl.contains("not yet implemented")
            {
                defects.push(SemanticDefect {
                    path: rel_path.to_string(),
                    line: line_no,
                    kind: "stub_comment".into(),
                    snippet: trimmed.chars().take(120).collect(),
                });
            }
        }
    }

    defects
}
