//! Python def/decorator inspection and enclosing failing test extraction.

fn find_python_def_block(lines: &[&str], def_idx: usize) -> usize {
    let def_indent = lines[def_idx].len() - lines[def_idx].trim_start().len();
    let mut end_idx = def_idx + 1;
    while end_idx < lines.len() {
        let l = lines[end_idx];
        let trimmed = l.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            let indent = l.len() - l.trim_start().len();
            if indent <= def_indent
                && (trimmed.starts_with("def ")
                    || trimmed.starts_with("async def ")
                    || trimmed.starts_with("class ")
                    || trimmed.starts_with('@'))
            {
                break;
            }
        }
        end_idx += 1;
    }
    while end_idx > def_idx + 1 && lines[end_idx - 1].trim().is_empty() {
        end_idx -= 1;
    }
    end_idx
}

fn python_decorator_start(lines: &[&str], def_idx: usize) -> usize {
    let def_indent = lines[def_idx].len() - lines[def_idx].trim_start().len();
    let mut start = def_idx;
    while start > 0 {
        let prev = lines[start - 1];
        let tr = prev.trim();
        let indent = prev.len() - prev.trim_start().len();
        if tr.starts_with('@') && indent == def_indent {
            start -= 1;
            continue;
        }
        if tr.ends_with(')') || tr.ends_with(']') || tr.ends_with('}') {
            let floor = start.saturating_sub(60);
            let mut matched_at = None;
            for cand in (floor..start).rev() {
                let cl = lines[cand];
                let c_ind = cl.len() - cl.trim_start().len();
                let c_tr = cl.trim();
                if c_ind <= def_indent
                    && (c_tr.starts_with("def ")
                        || c_tr.starts_with("async def ")
                        || c_tr.starts_with("class "))
                {
                    break;
                }
                if c_tr.starts_with('@') && c_ind == def_indent {
                    let mut depth = 0i32;
                    let mut saw_open = false;
                    for line in &lines[cand..start] {
                        for ch in line.chars() {
                            match ch {
                                '(' | '[' | '{' => {
                                    depth += 1;
                                    saw_open = true;
                                }
                                ')' | ']' | '}' => depth -= 1,
                                _ => {}
                            }
                        }
                    }
                    if saw_open && depth == 0 {
                        matched_at = Some(cand);
                    }
                    break;
                }
            }
            if let Some(cand) = matched_at {
                start = cand;
                continue;
            }
        }
        break;
    }
    start
}

pub(super) fn format_range_with_header_and_hit(
    lines: &[&str],
    def_idx: usize,
    end_idx: usize,
    hit_line_1based: Option<usize>,
) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let start = python_decorator_start(lines, def_idx);
    let span = end_idx.saturating_sub(start);
    if span <= 48 {
        for (idx, line) in lines.iter().enumerate().take(end_idx).skip(start) {
            let mark = if hit_line_1based == Some(idx + 1) { ">" } else { " " };
            out.push((idx + 1, format!("{}{:4} | {}", mark, idx + 1, line)));
        }
        return out;
    }
    let hit0 =
        hit_line_1based.and_then(|ln| ln.checked_sub(1)).filter(|&i| i >= start && i < end_idx);
    let head_end = (def_idx + 14).min(end_idx);
    for (idx, line) in lines.iter().enumerate().take(head_end).skip(start) {
        let mark = if hit_line_1based == Some(idx + 1) { ">" } else { " " };
        out.push((idx + 1, format!("{}{:4} | {}", mark, idx + 1, line)));
    }
    if let Some(h0) = hit0 {
        if h0 >= head_end {
            let tail_start = h0.saturating_sub(12).max(head_end);
            let tail_end = (h0 + 10).min(end_idx);
            if tail_start > head_end {
                out.push((0, "  ... | (omitted setup lines)".to_string()));
            }
            for (idx, line) in lines.iter().enumerate().take(tail_end).skip(tail_start) {
                let mark = if idx == h0 { ">" } else { " " };
                out.push((idx + 1, format!("{}{:4} | {}", mark, idx + 1, line)));
            }
        }
    }
    out
}

pub(super) fn extract_enclosing_failing_tests(content: &str, details: &str, path: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let basename = std::path::Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or(path);

    let mut test_names: Vec<String> = Vec::new();
    let mut seen_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for raw in details.lines() {
        let t = raw.trim();
        if let Some(rest) = t.strip_prefix("FAILED ") {
            let target = rest.split_whitespace().next().unwrap_or("");
            if let Some((_, fn_part)) = target.rsplit_once("::") {
                let fn_name = fn_part.split('[').next().unwrap_or(fn_part).trim();
                if !fn_name.is_empty() && seen_names.insert(fn_name.to_string()) {
                    test_names.push(fn_name.to_string());
                }
            }
        }
    }

    let mut hit_lines_for_file: Vec<usize> = Vec::new();
    for raw in details.lines() {
        let mut from = 0;
        while let Some(rel) = raw[from..].find(basename) {
            let after = &raw[from + rel + basename.len()..];
            if let Some(rest) = after.strip_prefix(':') {
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(ln) = digits.parse::<usize>() {
                    if ln >= 1 && ln <= lines.len() && !hit_lines_for_file.contains(&ln) {
                        hit_lines_for_file.push(ln);
                    }
                }
            }
            from += rel + basename.len();
        }
    }

    let mut def_blocks: Vec<(usize, usize, Option<usize>)> = Vec::new();
    let mut seen_defs: std::collections::HashSet<usize> = std::collections::HashSet::new();

    for tname in &test_names {
        if def_blocks.len() >= 12 {
            break;
        }
        let pat_sync = format!("def {}(", tname);
        let pat_async = format!("async def {}(", tname);
        if let Some(def_idx) = lines.iter().position(|l| {
            let tr = l.trim_start();
            tr.starts_with(&pat_sync) || tr.starts_with(&pat_async)
        }) {
            if seen_defs.insert(def_idx) {
                let end_idx = find_python_def_block(&lines, def_idx);
                let hit =
                    hit_lines_for_file.iter().copied().find(|&ln| ln > def_idx && ln <= end_idx);
                def_blocks.push((def_idx, end_idx, hit));
            }
        }
    }

    for &ln in &hit_lines_for_file {
        if def_blocks.len() >= 12 {
            break;
        }
        let mut i = ln - 1;
        loop {
            let tr = lines[i].trim_start();
            if tr.starts_with("def ") || tr.starts_with("async def ") {
                if seen_defs.insert(i) {
                    let end_idx = find_python_def_block(&lines, i);
                    def_blocks.push((i, end_idx, Some(ln)));
                }
                break;
            }
            if i == 0 {
                break;
            }
            i -= 1;
        }
    }

    let mut out_lines: Vec<String> = Vec::new();
    let mut emitted_line_nums: std::collections::HashSet<usize> = std::collections::HashSet::new();
    for (def_idx, end_idx, hit) in def_blocks {
        if out_lines.len() >= 320 {
            break;
        }
        for (ln_num, rendered) in format_range_with_header_and_hit(&lines, def_idx, end_idx, hit) {
            if ln_num == 0 || emitted_line_nums.insert(ln_num) {
                out_lines.push(rendered);
            }
        }
    }
    out_lines.join("\n")
}

pub(super) fn collect_python_call_and_fixture_names(text: &str) -> std::collections::BTreeSet<String> {
    let mut names = std::collections::BTreeSet::new();
    let skip_calls: std::collections::HashSet<&'static str> = [
        "def",
        "if",
        "elif",
        "for",
        "while",
        "with",
        "assert",
        "return",
        "print",
        "len",
        "range",
        "enumerate",
        "zip",
        "isinstance",
        "hasattr",
        "getattr",
        "list",
        "dict",
        "set",
        "tuple",
        "int",
        "float",
        "str",
        "bool",
        "min",
        "max",
        "sum",
        "abs",
        "all",
        "any",
        "sorted",
        "super",
        "type",
        "raises",
        "parametrize",
        "usefixtures",
        "fixture",
        "mark",
        "manual_seed",
        "no_grad",
        "randn",
        "zeros",
        "ones",
        "full",
        "empty",
        "tensor",
        "arange",
        "cat",
        "allclose",
        "equal",
        "cross_entropy",
        "silu",
        "gelu",
        "softmax",
        "layer_norm",
        "conv2d",
        "rsqrt",
    ]
    .into_iter()
    .collect();
    let skip_fixtures: std::collections::HashSet<&'static str> = [
        "self",
        "cls",
        "tmp_path",
        "tmpdir",
        "monkeypatch",
        "capsys",
        "capfd",
        "caplog",
        "request",
        "recwarn",
        "pytestconfig",
    ]
    .into_iter()
    .collect();

    let chars: Vec<char> = text.chars().collect();
    for i in 0..chars.len() {
        if chars[i] == '(' {
            let mut j = i;
            while j > 0 && (chars[j - 1].is_ascii_alphanumeric() || chars[j - 1] == '_') {
                j -= 1;
            }
            if j < i && (j == 0 || chars[j - 1] != '.') {
                let ident: String = chars[j..i].iter().collect();
                if !ident.is_empty()
                    && !ident.starts_with(|c: char| c.is_ascii_digit())
                    && !skip_calls.contains(ident.as_str())
                {
                    names.insert(ident);
                }
            }
        }
    }

    // Collect parameters from `def test_...(...)` signatures (including multiline).
    let lines: Vec<&str> = text.lines().collect();
    let mut idx = 0;
    while idx < lines.len() {
        let tr = lines[idx].trim_start();
        if tr.starts_with("def test_") || tr.starts_with("async def test_") {
            let mut sig = String::new();
            let mut k = idx;
            while k < lines.len() && k < idx + 10 {
                sig.push_str(lines[k]);
                sig.push(' ');
                if lines[k].contains(')') {
                    break;
                }
                k += 1;
            }
            if let (Some(open), Some(close)) = (sig.find('('), sig.find(')')) {
                if close > open + 1 {
                    for param in sig[open + 1..close].split(',') {
                        let pname = param
                            .split(':')
                            .next()
                            .unwrap_or("")
                            .split('=')
                            .next()
                            .unwrap_or("")
                            .trim();
                        if !pname.is_empty()
                            && pname.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                            && !skip_fixtures.contains(pname)
                        {
                            names.insert(pname.to_string());
                        }
                    }
                }
            }
        }
        if let Some(uf_pos) = tr.find("usefixtures(") {
            let rest = &tr[uf_pos + "usefixtures(".len()..];
            let inside = rest.split(')').next().unwrap_or("");
            for tok in inside.split(',') {
                let fname = tok.trim().trim_matches('"').trim_matches('\'');
                if !fname.is_empty() && !skip_fixtures.contains(fname) {
                    names.insert(fname.to_string());
                }
            }
        }
        idx += 1;
    }

    names
}

pub(super) fn extract_python_defs_by_name(
    source: &str,
    names: &std::collections::BTreeSet<String>,
    already_shown_text: &str,
    max_lines: usize,
) -> Vec<String> {
    let lines: Vec<&str> = source.lines().collect();
    let mut out: Vec<String> = Vec::new();
    let mut used = 0usize;
    for name in names {
        if used >= max_lines {
            break;
        }
        let pat_def = format!("def {}(", name);
        let pat_async = format!("async def {}(", name);
        let pat_cls_paren = format!("class {}(", name);
        let pat_cls_colon = format!("class {}:", name);
        if already_shown_text.contains(&pat_def)
            || already_shown_text.contains(&pat_async)
            || already_shown_text.contains(&pat_cls_paren)
            || already_shown_text.contains(&pat_cls_colon)
        {
            continue;
        }
        let Some(def_idx) = lines.iter().position(|l| {
            let tr = l.trim_start();
            (tr.starts_with(&pat_def)
                || tr.starts_with(&pat_async)
                || tr.starts_with(&pat_cls_paren)
                || tr.starts_with(&pat_cls_colon))
                && (l.len() - tr.len()) == 0
        }) else {
            continue;
        };
        let start = python_decorator_start(&lines, def_idx);
        let end_idx = find_python_def_block(&lines, def_idx).min(start + 28);
        for (idx, line) in lines.iter().enumerate().take(end_idx).skip(start) {
            out.push(format!("  {:4} | {}", idx + 1, line));
            used += 1;
        }
    }
    out
}

