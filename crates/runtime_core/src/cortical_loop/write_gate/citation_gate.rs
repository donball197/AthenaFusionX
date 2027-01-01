//! File:line citation proximity verification and inspected-source coverage checks.

use super::is_num_sec_heading;

fn extract_line_file_citations_with_spans(line: &str) -> Vec<(String, usize, usize, usize)> {
    const EXTS: &[&str] = &[".rs", ".py", ".ts", ".tsx", ".js", ".go", ".c", ".cpp", ".h", ".toml"];
    let mut out = Vec::new();
    let b = line.as_bytes();
    for (i, &ch) in b.iter().enumerate() {
        if ch == b':' && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
            let mut e = i + 1;
            while e < b.len() && b[e].is_ascii_digit() {
                e += 1;
            }
            if let Ok(lno) = line[i + 1..e].parse::<usize>() {
                let mut s = i;
                while s > 0
                    && (b[s - 1].is_ascii_alphanumeric()
                        || matches!(b[s - 1], b'_' | b'-' | b'/' | b'.'))
                {
                    s -= 1;
                }
                let path = &line[s..i];
                if EXTS.iter().any(|ext| path.ends_with(ext)) {
                    out.push((path.to_string(), lno, s, e));
                }
            }
        } else if ch == b'L'
            && b.get(i + 1).is_some_and(u8::is_ascii_digit)
            && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
        {
            let mut e = i + 1;
            while e < b.len() && b[e].is_ascii_digit() {
                e += 1;
            }
            if let Ok(lno) = line[i + 1..e].parse::<usize>() {
                let mut p_end = i;
                while p_end > 0 && matches!(b[p_end - 1], b' ' | b'`' | b'(') {
                    p_end -= 1;
                }
                let mut s = p_end;
                while s > 0
                    && (b[s - 1].is_ascii_alphanumeric()
                        || matches!(b[s - 1], b'_' | b'-' | b'/' | b'.'))
                {
                    s -= 1;
                }
                let path = &line[s..p_end];
                if p_end < i && EXTS.iter().any(|ext| path.ends_with(ext)) {
                    out.push((path.to_string(), lno, s, e));
                }
            }
        }
    }
    out
}

fn line_backtick_idents(line: &str, path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let parts: Vec<&str> = line.split('`').collect();
    for seg in parts.iter().skip(1).step_by(2) {
        let trimmed = seg.trim();
        if trimmed.is_empty() || trimmed.contains(' ') || trimmed.contains('/') || trimmed == path {
            continue;
        }
        let leaf = trimmed
            .rsplit("::")
            .next()
            .unwrap_or(trimmed)
            .rsplit('.')
            .next()
            .unwrap_or(trimmed)
            .trim_end_matches("()");
        if leaf.len() >= 6 && leaf.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            out.push(leaf.to_string());
        }
    }
    out
}

fn extract_known_source_paths(objective: &str, content: &str) -> Vec<String> {
    const EXTS: &[&str] = &[".rs", ".py", ".ts", ".tsx", ".js", ".go", ".c", ".cpp", ".h", ".toml"];
    let mut out = Vec::new();
    for src in [objective, content] {
        for tok in src.split_whitespace() {
            let w = tok.trim_matches(|c: char| {
                matches!(c, '`' | '"' | '\'' | ',' | '.' | ';' | ':' | '(' | ')')
            });
            let base = match w.rsplit_once(':') {
                Some((p, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => p,
                _ => w,
            };
            let clean = base.trim_start_matches("./");
            if clean.contains('/')
                && EXTS.iter().any(|e| clean.ends_with(e))
                && !out.iter().any(|x| x == clean)
            {
                out.push(clean.to_string());
            }
        }
    }
    out
}

fn resolve_cited_file_text(cited: &str, known: &[String]) -> Option<(String, String)> {
    if let Ok(text) = std::fs::read_to_string(cited) {
        return Some((cited.to_string(), text));
    }
    let norm = cited.trim_start_matches("./");
    let suffix = format!("/{}", norm);
    let mut matches: Vec<&str> = Vec::new();
    for cand in known {
        let cn = cand.trim_start_matches("./");
        if (cn == norm || cn.ends_with(&suffix))
            && !matches.contains(&cn)
            && std::path::Path::new(cn).is_file()
        {
            matches.push(cn);
        }
    }
    if matches.len() == 1 {
        let resolved = matches[0];
        if let Ok(text) = std::fs::read_to_string(resolved) {
            return Some((resolved.to_string(), text));
        }
    }
    None
}

fn strip_comments_and_strings(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0usize;
    let mut in_str = false;
    let mut esc = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            break;
        }
        if c == '"' {
            in_str = true;
            i += 1;
            continue;
        }
        if c == '\'' {
            if chars.get(i + 1) == Some(&'\\') && chars.get(i + 3) == Some(&'\'') {
                i += 4;
                continue;
            }
            if chars.get(i + 2) == Some(&'\'') {
                i += 3;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn line_inside_symbol_block(
    flines: &[&str],
    sym_line: usize,
    target_line: usize,
    path: &str,
) -> bool {
    if sym_line == 0 || sym_line >= target_line || target_line > flines.len() {
        return false;
    }
    let start_idx = sym_line - 1;
    let target_idx = target_line - 1;
    if path.ends_with(".py") {
        let head = flines[start_idx].trim_start();
        if !(head.starts_with("def ")
            || head.starts_with("async def ")
            || head.starts_with("class "))
        {
            return false;
        }
        let base_indent = flines[start_idx].len() - head.len();
        for line in &flines[start_idx + 1..=target_idx] {
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = line.len() - trimmed.len();
            if indent <= base_indent {
                return false;
            }
        }
        return true;
    }
    let mut depth: i32 = 0;
    let mut seen_open = false;
    let span = &flines[start_idx..=target_idx];
    let last_rel = span.len() - 1;
    for (rel, line) in span.iter().enumerate() {
        if !seen_open && rel > 12 {
            return false;
        }
        let cleaned = strip_comments_and_strings(line);
        for ch in cleaned.chars() {
            match ch {
                '{' => {
                    depth += 1;
                    seen_open = true;
                }
                '}' => depth -= 1,
                _ => {}
            }
        }
        if !seen_open && cleaned.trim().ends_with(';') {
            return false;
        }
        if seen_open && depth <= 0 && rel < last_rel {
            return false;
        }
    }
    seen_open && depth >= 0
}

fn is_defined_pascal_type(flines: &[&str], sym: &str) -> bool {
    let s_pat = format!("struct {sym}");
    let e_pat = format!("enum {sym}");
    let t_pat = format!("trait {sym}");
    flines.iter().any(|l| {
        let t = l.trim_start();
        t.contains(&s_pat) || t.contains(&e_pat) || t.contains(&t_pat)
    })
}

fn is_undeclared_file_stem(flines: &[&str], path: &str, sym: &str) -> bool {
    let is_stem = std::path::Path::new(path).file_stem().and_then(|s| s.to_str()) == Some(sym);
    if !is_stem {
        return false;
    }
    const KWS: &[&str] = &[
        "fn ", "struct ", "enum ", "trait ", "type ", "const ", "static ", "mod ", "def ", "class ",
    ];
    !flines.iter().any(|l| {
        let code = l.split("//").next().unwrap_or(l);
        KWS.iter().any(|kw| {
            let pat = format!("{kw}{sym}");
            code.match_indices(&pat).any(|(pos, _)| {
                let pre_ok = pos == 0 || code[..pos].ends_with(char::is_whitespace);
                let tail = &code[pos + pat.len()..];
                let post_ok = !tail.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                pre_ok && post_ok
            })
        })
    })
}

fn filter_checked_idents(segment: &str, path: &str, flines: &[&str]) -> Vec<(String, Vec<usize>)> {
    let mut in_file = Vec::new();
    for sym in line_backtick_idents(segment, path) {
        if is_undeclared_file_stem(flines, path, &sym) {
            continue;
        }
        let is_pascal =
            sym.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && !sym.contains('_');
        if is_pascal && !is_defined_pascal_type(flines, &sym) {
            continue;
        }
        let hits: Vec<usize> = flines
            .iter()
            .enumerate()
            .filter_map(|(idx, l)| if l.contains(&sym) { Some(idx + 1) } else { None })
            .collect();
        if !hits.is_empty() {
            in_file.push((sym, hits));
        }
    }
    in_file
}

fn check_line_ident_proximity(
    before_cite: &str,
    full_segment: &str,
    path: &str,
    resolved_path: &str,
    lno: usize,
    flines: &[&str],
    defects: &mut Vec<String>,
) {
    // Prefer the symbol immediately preceding `(path:lno)` so later symbols in
    // the same sentence (e.g. `own_evidence`) cannot mask a wrong line number.
    let before_matches = filter_checked_idents(before_cite, path, flines);
    let in_file = if let Some(last) = before_matches.into_iter().last() {
        vec![last]
    } else {
        filter_checked_idents(full_segment, path, flines)
    };
    if in_file.is_empty() {
        return;
    }
    let any_near = in_file.iter().any(|(_, hits)| {
        hits.iter().any(|&h| {
            h.abs_diff(lno) <= 15 || line_inside_symbol_block(flines, h, lno, resolved_path)
        })
    });
    if !any_near {
        let (sym, hits) = &in_file[0];
        let near = hits.iter().min_by_key(|&&h| h.abs_diff(lno)).copied().unwrap_or(hits[0]);
        defects.push(format!(
            concat!(
                "citation `{}:{}` pairs `{}` which is not near ",
                "line {} (nearest in `{}` is line {})"
            ),
            path, lno, sym, lno, resolved_path, near
        ));
    }
}

fn check_explicit_symbol_line_claim(
    raw_line: &str,
    resolved_path: &str,
    flines: &[&str],
    defects: &mut Vec<String>,
) {
    let lower_line = raw_line.to_ascii_lowercase();
    for seg in raw_line.split('`').skip(1).step_by(2) {
        let sym = seg.trim().rsplit("::").next().unwrap_or("").trim_end_matches("()");
        if sym.len() < 6 || !sym.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let pat = format!("`{}` (line ", seg.trim().to_ascii_lowercase());
        if let Some(pos) = lower_line.find(&pat) {
            let digits: String =
                lower_line[pos + pat.len()..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(sym_lno) = digits.parse::<usize>() {
                let sym_hits: Vec<usize> = flines
                    .iter()
                    .enumerate()
                    .filter_map(|(i, l)| l.contains(sym).then_some(i + 1))
                    .collect();
                if sym_hits.is_empty() {
                    defects.push(format!(
                        "citation attributes `{}` (line {}) to `{}` which does not contain `{}`",
                        sym, sym_lno, resolved_path, sym
                    ));
                } else if !sym_hits.iter().any(|&h| {
                    h.abs_diff(sym_lno) <= 25
                        || line_inside_symbol_block(flines, h, sym_lno, resolved_path)
                }) {
                    defects.push(format!(
                        "citation `{}` (line {}) in `{}` does not match line {} (nearest is line {})",
                        sym, sym_lno, resolved_path, sym_lno, sym_hits[0]
                    ));
                }
            }
        }
    }
}

pub(super) fn check_cited_file_lines_on_disk(
    objective: &str,
    content: &str,
    defects: &mut Vec<String>,
) {
    let known = extract_known_source_paths(objective, content);
    for raw_line in content.lines() {
        let line_cites = extract_line_file_citations_with_spans(raw_line);
        let single_file_line = line_cites.len() == 1;
        for (idx, (path, lno, span_start, _span_end)) in line_cites.iter().enumerate() {
            let Some((resolved_path, text)) = resolve_cited_file_text(path, &known) else {
                continue;
            };
            let flines: Vec<&str> = text.lines().collect();
            if *lno == 0 || *lno > flines.len() {
                defects.push(format!(
                    "citation `{}:{}` is out of range ({} lines)",
                    path,
                    lno,
                    flines.len()
                ));
                continue;
            }
            let mut prev_end = if idx == 0 { 0 } else { line_cites[idx - 1].3 };
            while matches!(raw_line.as_bytes().get(prev_end), Some(b'`' | b')')) {
                prev_end += 1;
            }
            let next_start = if idx + 1 < line_cites.len() {
                line_cites[idx + 1].2
            } else {
                raw_line.len()
            };
            let before_cite = &raw_line[prev_end..*span_start];
            let full_segment = &raw_line[prev_end..next_start];
            check_line_ident_proximity(
                before_cite,
                full_segment,
                path,
                &resolved_path,
                *lno,
                &flines,
                defects,
            );
            if single_file_line {
                check_explicit_symbol_line_claim(raw_line, &resolved_path, &flines, defects);
            }
        }
    }
}

fn required_inspected_sources(objective: &str) -> Vec<String> {
    const EXTS: &[&str] = &[".rs", ".py", ".ts", ".tsx", ".js", ".go", ".c", ".cpp", ".h"];
    let root = objective.split("\nROOT DIRECTIVE CONTEXT:").nth(1).unwrap_or("");
    let mut srcs = Vec::new();
    for block in [objective, root] {
        let head = block
            .split("\nMANDATORY NODE SUCCESS CRITERIA:")
            .next()
            .unwrap_or(block)
            .split("\nLINEAGE CONTEXT:")
            .next()
            .unwrap_or(block);
        let mut in_read_list = false;
        for raw in head.lines() {
            let t = raw.trim();
            let tl = t.to_ascii_lowercase();
            if tl.contains("read in full")
                || tl.contains("read completely")
                || tl.contains("read these")
            {
                in_read_list = true;
            } else if in_read_list && t.is_empty() {
                in_read_list = false;
            }
            if !in_read_list {
                continue;
            }
            for tok in t.split_whitespace() {
                let w = tok.trim_matches(|c: char| {
                    matches!(c, '`' | '"' | '\u{27}' | ',' | '.' | ';' | ':' | '-')
                });
                if w.contains('/')
                    && EXTS.iter().any(|e| w.ends_with(e))
                    && !srcs.contains(&w.to_string())
                {
                    srcs.push(w.to_string());
                }
            }
        }
    }
    srcs
}

fn inspected_source_mentioned(p: &str, body_lower: &str) -> bool {
    let full = p.to_ascii_lowercase();
    let base = std::path::Path::new(p)
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if body_lower.contains(&full) || (!base.is_empty() && body_lower.contains(&base)) {
        return true;
    }
    if let Some(stem_orig) = p.strip_suffix(".rs") {
        let dir_prefix = format!("{}/", stem_orig.to_ascii_lowercase());
        if body_lower.contains(&dir_prefix) {
            return true;
        }
        if !std::path::Path::new(p).is_file() && std::path::Path::new(stem_orig).is_dir() {
            if let Some(mod_name) = std::path::Path::new(stem_orig).file_name().and_then(|f| f.to_str()) {
                let seg = format!("{}/", mod_name.to_ascii_lowercase());
                if body_lower.lines().any(|l| l.contains(&seg) && l.contains(".rs")) {
                    return true;
                }
            }
        }
    }
    false
}

pub(super) fn check_inspected_source_coverage(
    objective: &str,
    content: &str,
    sections: &[(usize, String)],
    defects: &mut Vec<String>,
) {
    if sections.len() < 3 || content.trim().is_empty() {
        return;
    }
    let req = required_inspected_sources(objective);
    if req.len() < 3 {
        return;
    }
    let doc_lines: Vec<&str> = content.lines().collect();
    let sec2 = sections
        .get(1)
        .and_then(|(n, l)| doc_lines.iter().position(|line| is_num_sec_heading(line, *n, l)))
        .unwrap_or(0);
    if sec2 == 0 {
        return;
    }
    let body_lower = doc_lines[sec2..].join("\n").to_ascii_lowercase();
    let missing: Vec<String> = req
        .into_iter()
        .filter(|p| !inspected_source_mentioned(p, &body_lower))
        .collect();
    if !missing.is_empty() {
        defects.push(format!(
            "analysis sections omit required inspected file(s): {}",
            missing.join(", ")
        ));
    }
}

#[cfg(test)]
mod rule_of_law_write_gate_tests {
    use super::super::deliverable_contract_defects;
    use super::check_cited_file_lines_on_disk;

    #[test]
    fn catches_wrong_file_test_attribution_on_single_file_line() {
        let tmp = std::env::temp_dir().join("athena_rule_of_law_graph.rs");
        std::fs::write(
            &tmp,
            "fn fail_task() {}
",
        )
        .unwrap();
        let report = format!(
            "- `{}:1`: `fail_task` verified by `stops_when_incomplete_graph_has_no_failed_tasks` (line 141).
",
            tmp.display()
        );
        let mut defs = Vec::new();
        check_cited_file_lines_on_disk("Audit", &report, &mut defs);
        let _ = std::fs::remove_file(&tmp);
        assert!(
            defs.iter().any(|d| d.contains("stops_when_incomplete_graph_has_no_failed_tasks")),
            "{defs:?}"
        );
    }

    #[test]
    fn requires_diff_unless_no_defect() {
        let obj = "Find defect.
5. Proposed patch location and exact minimal diff design.";
        let prose_only = "1. Root
`x`
2. Ev
`x`
3. Trig
`x`
4. Repro
`x`
5. Proposed patch location and exact minimal diff design
Change it later.
";
        let defs = deliverable_contract_defects(obj, prose_only);
        assert!(defs.iter().any(|d| d.contains("minimal diff")), "{defs:?}");

        let no_defect = "1. Root
NO_DEFECT
5. Proposed patch location and exact minimal diff design
No patch needed.
";
        let ok_defs = deliverable_contract_defects(obj, no_defect);
        assert!(!ok_defs.iter().any(|d| d.contains("minimal diff")), "{ok_defs:?}");
    }

    #[test]
    fn directory_module_submodules_satisfy_module_file_requirement() {
        let obj = "Read in full:\n- src/a.rs\n- src/b.rs\n- pkg/planner.rs\n";
        let report = "1. Inspected\n- a.rs\n2. Mechanism\n- src/a.rs:1\n- src/b.rs:1\n- pkg/planner/mod.rs:1\n3. Scenarios\n- `x`\n";
        let defs = deliverable_contract_defects(obj, report);
        assert!(!defs.iter().any(|d| d.contains("planner.rs")), "{defs:?}");
    }

    #[test]
    fn enforces_diff_from_root_directive_and_rejects_markdown_bullets() {
        let obj = "Write audit.md with proposed patch.\n\nROOT DIRECTIVE CONTEXT:\n5. Proposed patch location and exact minimal diff design.\nLINEAGE CONTEXT:\nnone";
        let bullets_only =
            "1. Root\n`x`\n5. Proposed patch\n- Remove old line\n+ Add bullet text\n";
        let defs = deliverable_contract_defects(obj, bullets_only);
        assert!(defs.iter().any(|d| d.contains("real diff hunk")), "{defs:?}");

        let with_diff = "1. Root\n`x`\n5. Proposed patch\n```diff\n--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-old();\n+new();\n```\n";
        let ok = deliverable_contract_defects(obj, with_diff);
        assert!(!ok.iter().any(|d| d.contains("real diff hunk")), "{ok:?}");
    }

    #[test]
    fn proximity_check_ignores_pascal_enum_variants_in_prose() {
        let tmp = std::env::temp_dir().join("athena_rol3_exec.rs");
        std::fs::write(
            &tmp,
            "enum S { Pending, Failed }
"
            .to_string()
                + &"
"
                .repeat(45)
                + "fn err_arm() {}
",
        )
        .unwrap();
        let report = format!(
            "- `{}:47`: returns early leaving siblings `Pending`.
",
            tmp.display()
        );
        let mut defs = Vec::new();
        check_cited_file_lines_on_disk("Audit", &report, &mut defs);
        let _ = std::fs::remove_file(&tmp);
        assert!(defs.is_empty(), "{defs:?}");
    }

    #[test]
    fn catches_multi_file_adjacent_and_pascal_type_citations() {
        let f1 = std::env::temp_dir().join("athena_cite_a.rs");
        let f2 = std::env::temp_dir().join("athena_cite_b.rs");
        let pad = "
".repeat(45);
        std::fs::write(&f1, format!("pub enum CompletionCondition {{ A }}
{pad}fn other_fn() {{}}
")).unwrap();
        std::fs::write(&f2, format!("fn own_evidence() {{}}
{pad}fn mission_completion_authorized() {{}}
")).unwrap();

        let report = format!(
            "- `CompletionCondition` ({}:46)
- `own_evidence` ({}:2) and `mission_completion_authorized` ({}:2)
",
            f1.display(),
            f2.display(),
            f2.display()
        );
        let mut defs = Vec::new();
        check_cited_file_lines_on_disk("Audit", &report, &mut defs);
        let _ = std::fs::remove_file(&f1);
        let _ = std::fs::remove_file(&f2);
        assert!(defs.iter().any(|d| d.contains("CompletionCondition")), "{defs:?}");
        assert!(defs.iter().any(|d| d.contains("mission_completion_authorized")), "{defs:?}");
    }

    #[test]
    fn catches_wrapped_backtick_parity_and_l_line_format() {
        let f = std::env::temp_dir().join("athena_cite_wrap.rs");
        let pad = "
".repeat(45);
        std::fs::write(&f, format!("fn first_fn() {{}}
{pad}fn second_fn() {{}}
")).unwrap();
        let report = format!(
            "- (`first_fn` at `{}:1`), and (`second_fn` at `{}:2`)
- `second_fn` `{}` L2
",
            f.display(),
            f.display(),
            f.display()
        );
        let mut defs = Vec::new();
        check_cited_file_lines_on_disk("Audit", &report, &mut defs);
        let _ = std::fs::remove_file(&f);
        assert!(defs.len() >= 2 && defs.iter().all(|d| d.contains("second_fn")), "{defs:?}");
    }

    #[test]
    fn proximity_check_ignores_undeclared_module_stem_in_test_strings() {
        let f = std::env::temp_dir().join("audit_stem_sample.rs");
        let pad = "\n".repeat(45);
        std::fs::write(&f, format!("pub fn check() {{}}\n{pad}let s = \"audit_stem_sample\";\n")).unwrap();
        let report = format!("- `audit_stem_sample` (`{}:1`)\n", f.display());
        let mut defs = Vec::new();
        check_cited_file_lines_on_disk("Audit", &report, &mut defs);
        let _ = std::fs::remove_file(&f);
        assert!(defs.is_empty(), "{defs:?}");
    }
}
