//! Conformance failure slicing, traceback extraction, and repair guidance helpers.

fn sanitize_single_line(s: &str, max_chars: usize) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ").replace(']', ")");
    collapsed.chars().take(max_chars).collect()
}

pub(super) fn summarize_conf_reason(details: &str) -> String {
    let mut failed_test: Option<String> = None;
    let mut assertion_or_err: Option<String> = None;
    let mut extra_detail: Option<String> = None;
    let mut tb_loc: Option<String> = None;
    let mut saw_header_block = false;

    for raw in details.lines() {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if t.len() > 6 && t.starts_with("___") && t.ends_with("___") {
            if saw_header_block {
                break;
            }
            saw_header_block = true;
            if failed_test.is_none() {
                failed_test = Some(format!("FAILED {}", t.trim_matches('_').trim()));
            }
            continue;
        }
        if t.starts_with("===") && (t.contains("short test summary") || assertion_or_err.is_some())
        {
            break;
        }
        if failed_test.is_some() && assertion_or_err.is_some() && t.starts_with("FAILED ") {
            break;
        }
        if failed_test.is_none() {
            if let Some(fpos) = t.find("FAILED ") {
                failed_test = Some(t[fpos..].to_string());
            }
        }
        if assertion_or_err.is_none()
            && (t.starts_with("E   ")
                || t.contains("AssertionError")
                || t.contains("ValueError:")
                || t.contains("TypeError:")
                || t.contains("AttributeError:")
                || t.contains("ImportError:")
                || t.contains("NameError:")
                || t.contains("RuntimeError:"))
        {
            assertion_or_err = Some(t.to_string());
        } else if assertion_or_err.is_some() && extra_detail.is_none() {
            if let Some(rest) = t.strip_prefix("E   ") {
                let r = rest.trim();
                if r.starts_with("Greatest absolute difference:")
                    || r.starts_with("Mismatched elements:")
                    || r.starts_with("Actual message:")
                    || r.starts_with("+  where ")
                    || r.starts_with("+ where ")
                {
                    extra_detail = Some(r.to_string());
                }
            }
        }
        if let Some(pos) = t.find(".py:") {
            let start =
                t[..pos].rfind(|c: char| c.is_whitespace() || c == '"').map(|i| i + 1).unwrap_or(0);
            let after = &t[pos + 4..];
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                tb_loc = Some(format!("{}:{}", &t[start..pos + 3], digits));
            }
        }
    }

    let mut parts: Vec<String> = Vec::new();
    if let Some(ft) = failed_test {
        parts.push(ft);
    }
    if let Some(ae) = assertion_or_err {
        if let Some(ed) = extra_detail {
            parts.push(format!("{} ({})", ae, ed));
        } else {
            parts.push(ae);
        }
    }
    if let Some(loc) = tb_loc {
        parts.push(format!("at {}", loc));
    }
    if !parts.is_empty() {
        return sanitize_single_line(&parts.join(" | "), 240);
    }
    let fallback = details.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or(details);
    sanitize_single_line(fallback, 240)
}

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

fn format_range_with_header_and_hit(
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

fn extract_enclosing_failing_tests(content: &str, details: &str, path: &str) -> String {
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

fn collect_python_call_and_fixture_names(text: &str) -> std::collections::BTreeSet<String> {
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

fn extract_python_defs_by_name(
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

fn resolve_traceback_path(raw_path: &str, test_path: &str) -> Option<std::path::PathBuf> {
    let trimmed = raw_path.trim().trim_matches('"');
    if trimmed.is_empty()
        || trimmed.contains(".venv/")
        || trimmed.contains("site-packages")
        || trimmed.starts_with("/usr/")
        || trimmed.starts_with("/lib/")
    {
        return None;
    }
    let p = std::path::Path::new(trimmed);
    if p.is_file() {
        return Some(p.to_path_buf());
    }
    let test_p = std::path::Path::new(test_path);
    let mut dir_opt = test_p.parent();
    while let Some(dir) = dir_opt {
        if dir.as_os_str().is_empty() {
            break;
        }
        let cand = dir.join(p);
        if cand.is_file() {
            return Some(cand);
        }
        dir_opt = dir.parent();
    }
    None
}

fn extract_traceback_source_slices(details: &str, test_path: &str) -> Vec<String> {
    let norm_test = test_path.trim_start_matches("./");
    let mut frames: Vec<(std::path::PathBuf, usize)> = Vec::new();
    let mut seen: std::collections::HashSet<(std::path::PathBuf, usize)> =
        std::collections::HashSet::new();

    for raw in details.lines() {
        let t = raw.trim();
        // Form 1: File "path/to/file.py", line 330, in func
        if let Some(fpos) = t.find("File \"") {
            let after_f = &t[fpos + 6..];
            if let Some(qend) = after_f.find('"') {
                let fpath = &after_f[..qend];
                if let Some(lpos) = after_f[qend..].find("line ") {
                    let digits: String = after_f[qend + lpos + 5..]
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect();
                    if let Ok(ln) = digits.parse::<usize>() {
                        if let Some(resolved) = resolve_traceback_path(fpath, test_path) {
                            let rstr = resolved.to_string_lossy();
                            if rstr.trim_start_matches("./") != norm_test
                                && seen.insert((resolved.clone(), ln))
                            {
                                frames.push((resolved, ln));
                            }
                        }
                    }
                }
            }
        }
        // Form 2: path/to/file.py:330: ValueError
        let mut search_from = 0;
        while let Some(rel) = t[search_from..].find(".py:") {
            let py_end = search_from + rel + 3;
            let start = t[..py_end]
                .rfind(|c: char| c.is_whitespace() || c == '"' || c == '`')
                .map(|i| i + 1)
                .unwrap_or(0);
            let fpath = &t[start..py_end];
            let digits: String =
                t[py_end + 1..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(ln) = digits.parse::<usize>() {
                if let Some(resolved) = resolve_traceback_path(fpath, test_path) {
                    let rstr = resolved.to_string_lossy();
                    if rstr.trim_start_matches("./") != norm_test
                        && seen.insert((resolved.clone(), ln))
                    {
                        frames.push((resolved, ln));
                    }
                }
            }
            search_from = py_end + 1;
        }
        if frames.len() >= 4 {
            break;
        }
    }

    let mut blocks = Vec::new();
    for (resolved, ln) in frames.into_iter().take(4) {
        let Ok(src) = std::fs::read_to_string(&resolved) else {
            continue;
        };
        let lines: Vec<&str> = src.lines().collect();
        if ln == 0 || ln > lines.len() {
            continue;
        }
        let s = ln.saturating_sub(11).max(1);
        let e = (ln + 10).min(lines.len());
        let mut body = Vec::new();
        for idx in s..=e {
            let mark = if idx == ln { ">" } else { " " };
            body.push(format!("{}{:4} | {}", mark, idx, lines[idx - 1]));
        }
        blocks.push(format!(
            "[TRACEBACK_SOURCE] {}:{}\n{}\n[END_TRACEBACK_SOURCE]",
            resolved.to_string_lossy(),
            ln,
            body.join("\n")
        ));
    }
    blocks
}

pub(super) fn enrich_conformance_slice_with_context(
    disk_content: &str,
    details: &str,
    path: &str,
    base_slice: &str,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let multi_test_slice = extract_enclosing_failing_tests(disk_content, details, path);
    let primary_slice =
        if !multi_test_slice.is_empty() { multi_test_slice } else { base_slice.to_string() };
    if path.ends_with(".py") && !primary_slice.contains("   1 | ") {
        let mut header_end = 0usize;
        let all_lines: Vec<&str> = disk_content.lines().collect();
        for (idx, line) in all_lines.iter().take(45).enumerate() {
            let trimmed = line.trim_start();
            if !line.starts_with(' ')
                && !line.starts_with('\t')
                && (trimmed.starts_with("def ")
                    || trimmed.starts_with("async def ")
                    || trimmed.starts_with("class ")
                    || trimmed.starts_with('@'))
            {
                break;
            }
            header_end = idx + 1;
        }
        while header_end > 0 && all_lines[header_end - 1].trim().is_empty() {
            header_end -= 1;
        }
        let has_import = all_lines[..header_end].iter().any(|l| {
            let t = l.trim_start();
            t.starts_with("import ") || t.starts_with("from ")
        });
        if has_import {
            let header_body: Vec<String> = all_lines[..header_end]
                .iter()
                .enumerate()
                .map(|(i, l)| format!("{:4} | {}", i + 1, l))
                .collect();
            parts.push(format!("# Module header & imports:\n{}", header_body.join("\n")));
        }
    }
    if !primary_slice.is_empty() {
        parts.push(primary_slice.clone());
    }

    // Extract referenced helpers/fixtures from the primary slice (and 1-hop dependencies).
    let mut refs = collect_python_call_and_fixture_names(&primary_slice);
    let mut helper_lines = extract_python_defs_by_name(disk_content, &refs, &primary_slice, 200);
    if !helper_lines.is_empty() {
        let hop2 = collect_python_call_and_fixture_names(&helper_lines.join("\n"));
        refs.extend(hop2);
        let extra_shown = format!("{}\n{}", primary_slice, helper_lines.join("\n"));
        let mut hop2_lines = extract_python_defs_by_name(disk_content, &refs, &extra_shown, 100);
        helper_lines.append(&mut hop2_lines);
    }

    // Also inspect sibling/parent conftest.py for unresolved fixture parameters.
    let test_p = std::path::Path::new(path);
    for dir in [test_p.parent(), test_p.parent().and_then(|d| d.parent())].into_iter().flatten() {
        let conftest = dir.join("conftest.py");
        if conftest.is_file() {
            if let Ok(cf_src) = std::fs::read_to_string(&conftest) {
                let shown = format!("{}\n{}", primary_slice, helper_lines.join("\n"));
                let mut cf_lines = extract_python_defs_by_name(&cf_src, &refs, &shown, 40);
                if !cf_lines.is_empty() {
                    helper_lines.push(format!("# from {}", conftest.to_string_lossy()));
                    helper_lines.append(&mut cf_lines);
                }
            }
        }
    }

    if !helper_lines.is_empty() {
        parts.push(format!("# Referenced helpers & fixtures:\n{}", helper_lines.join("\n")));
    }

    let tb_blocks = extract_traceback_source_slices(details, path);
    if !tb_blocks.is_empty() {
        parts.push(tb_blocks.join("\n"));
    }

    let import_hints = extract_import_export_hints(details, path);
    if !import_hints.is_empty() {
        parts.push(import_hints.join("\n"));
    }

    parts.join("\n")
}

fn find_symbol_in_py_dir(dir: &std::path::Path, sym: &str) -> Option<String> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten().take(24) {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if !fname.ends_with(".py") || fname == "__init__.py" || fname.starts_with("test_") {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(&p) else {
            continue;
        };
        let p_def = format!("def {}(", sym);
        let p_cls1 = format!("class {}(", sym);
        let p_cls2 = format!("class {}:", sym);
        let p_eq = format!("{} =", sym);
        if src.lines().any(|l| {
            !l.starts_with(' ')
                && !l.starts_with('\t')
                && (l.starts_with(&p_def)
                    || l.starts_with(&p_cls1)
                    || l.starts_with(&p_cls2)
                    || l.starts_with(&p_eq))
        }) {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

fn extract_import_export_hints(details: &str, test_path: &str) -> Vec<String> {
    let mut hints: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut init_shown: std::collections::HashSet<String> = std::collections::HashSet::new();
    let test_p = std::path::Path::new(test_path);

    for line in details.lines() {
        if hints.len() >= 6 {
            break;
        }
        let t = line.trim();
        if let Some(idx) = t.find("cannot import name '") {
            let after = &t[idx + "cannot import name '".len()..];
            if let Some(q1) = after.find('\'') {
                let sym = &after[..q1];
                if let Some(fpos) = after[q1..].find("from '") {
                    let pkg_part = &after[q1 + fpos + "from '".len()..];
                    if let Some(q2) = pkg_part.find('\'') {
                        let pkg = &pkg_part[..q2];
                        let init_path = pkg_part[q2..]
                            .find('(')
                            .and_then(|op| {
                                let rp = &pkg_part[q2 + op + 1..];
                                rp.find(')').map(|cl| &rp[..cl])
                            })
                            .unwrap_or("");
                        let pkg_dir = if !init_path.is_empty() {
                            std::path::Path::new(init_path).parent().map(|p| p.to_path_buf())
                        } else {
                            test_p
                                .parent()
                                .and_then(|d| d.parent())
                                .map(|r| r.join(pkg.replace('.', "/")))
                        };
                        if let Some(dir) = pkg_dir {
                            if let Some(df) = find_symbol_in_py_dir(&dir, sym) {
                                let stem = std::path::Path::new(&df)
                                    .file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("");
                                let key = format!("{}:{}:{}", pkg, stem, sym);
                                if seen.insert(key) && !stem.is_empty() {
                                    hints.push(format!(
                                        concat!(
                                            "# Export hint: `{}` is in `{}` ",
                                            "(use `from {}.{} import {}`)"
                                        ),
                                        sym, df, pkg, stem, sym
                                    ));
                                }
                            }
                            let init_f = dir.join("__init__.py");
                            let init_key = init_f.to_string_lossy().into_owned();
                            if init_f.is_file() && init_shown.insert(init_key.clone()) {
                                if let Ok(src) = std::fs::read_to_string(&init_f) {
                                    let preview: Vec<&str> = src
                                        .lines()
                                        .filter(|l| {
                                            let lt = l.trim();
                                            !lt.is_empty() && !lt.starts_with('#')
                                        })
                                        .take(25)
                                        .collect();
                                    if !preview.is_empty() {
                                        hints.push(format!(
                                            "# Exports in {}:\n{}",
                                            init_key,
                                            preview.join("\n")
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        } else if let Some(idx) = t.find("NameError: name '") {
            let after = &t[idx + "NameError: name '".len()..];
            if let Some(q1) = after.find('\'') {
                let sym = &after[..q1];
                if let Some(root) = test_p.parent().and_then(|d| d.parent()) {
                    if let Ok(subs) = std::fs::read_dir(root) {
                        for sub in subs.flatten().take(10) {
                            let sd = sub.path();
                            let sname = sd.file_name().and_then(|s| s.to_str()).unwrap_or("");
                            if !sd.is_dir()
                                || sname.starts_with('.')
                                || sname == "tests"
                                || sname == "__pycache__"
                            {
                                continue;
                            }
                            if let Some(df) = find_symbol_in_py_dir(&sd, sym) {
                                let stem = std::path::Path::new(&df)
                                    .file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("");
                                let key = format!("ne:{}:{}", sname, sym);
                                if seen.insert(key) && !stem.is_empty() {
                                    hints.push(format!(
                                        concat!(
                                            "# Missing import hint: `{}` is ",
                                            "in `{}` (`from {}.{} import {}`)"
                                        ),
                                        sym, df, sname, stem, sym
                                    ));
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
    hints
}

pub(super) fn non_python_deliverable_defects(content: &str) -> Vec<String> {
    let mut defects = Vec::new();
    let trimmed = content.trim();
    if trimmed.len() < 8 {
        defects
            .push(format!("source deliverable too short ({} bytes); likely a stub", trimmed.len()));
    }
    let todo_only = trimmed.lines().filter(|l| !l.trim().is_empty()).all(|l| {
        let t = l.trim().to_ascii_lowercase();
        t.starts_with("// todo")
            || t.starts_with("# todo")
            || t.starts_with("/* todo")
            || t == "pass"
            || t.starts_with("unimplemented!")
            || t.starts_with("todo!")
    });
    if todo_only && !trimmed.is_empty() {
        defects.push("source deliverable is only TODO/unimplemented placeholders".into());
    }
    defects
}

pub(super) fn build_write_conformance_repair_guidance(
    failures: &[String],
    joined_failures: &str,
    any_existing_multiline: bool,
) -> String {
    let is_py_test = joined_failures.contains("pytest check failed:")
        || failures.iter().any(|fail| {
            let p = fail.split(':').next().unwrap_or("").trim().trim_matches('`');
            crate::cortical::python_conformance::is_python_test_file(p)
        });
    let ref_rule = if is_py_test {
        " CRITICAL: Reference implementations MUST use the module's actual weights (e.g. module.gate_proj.weight) not torch.randn(). Only torch.manual_seed and module instantiation is allowed for setup."
    } else {
        ""
    };
    if any_existing_multiline && is_py_test {
        format!(
            "The file already exists on disk (see [CONFORMANCE_FILE_SLICE]). Fix the failing test in the setup lines of the enclosing function. Never change a mission-specified assertion to match observed output; only correct assertions the mission does not specify. If a prior edit on the same range was vetoed as duplicate, widen the range or target the setup region. For ImportError: replace the entire import block with only symbols that exist in the module source. For shape errors: read the module source for expected input dimensions. For assertion off-by-one: trace the exact index computation. Do NOT rewrite with `write_file` unless all surgical approaches failed.{}",
            ref_rule
        )
    } else if any_existing_multiline {
        "The file already exists on disk (see [CONFORMANCE_FILE_SLICE]). Fix the reported defect cleanly using surgical `diff_patch`, `replace_lines`, or `patch_function` edits rather than an empty or placeholder rewrite."
            .to_string()
    } else {
        format!(
            "Fix the existing file cleanly using surgical `diff_patch` or `replace_lines` edits (or `write_file` only if a full rewrite is simpler) so every requirement is met.{}",
            ref_rule
        )
    }
}

pub(super) fn extract_numbered_failure_slices(content: &str, details: &str, path: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let total = lines.len();
    let basename = std::path::Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or(path);
    let mut hit_lines: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();

    for raw_line in details.lines() {
        let mut search_from = 0;
        while let Some(rel_idx) = raw_line[search_from..].find(basename) {
            let after = &raw_line[search_from + rel_idx + basename.len()..];
            if let Some(rest) = after.strip_prefix(':') {
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(ln) = digits.parse::<usize>() {
                    if ln >= 1 && ln <= total {
                        hit_lines.insert(ln);
                    }
                }
            }
            search_from += rel_idx + basename.len();
        }
        let mut line_from = 0;
        while let Some(rel) = raw_line[line_from..].find("line ") {
            let pos = line_from + rel + 5;
            let digits: String =
                raw_line[pos..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(ln) = digits.parse::<usize>() {
                if ln >= 1 && ln <= total {
                    hit_lines.insert(ln);
                }
            }
            line_from = pos;
        }
        if hit_lines.len() >= 5 {
            break;
        }
    }

    if hit_lines.is_empty() {
        for seg in details.split('|') {
            let needle = seg.trim();
            if needle.len() < 12
                || needle.starts_with("^^^")
                || needle.contains("SyntaxError:")
                || needle.contains("IndentationError:")
                || needle.contains("pytest check failed:")
            {
                continue;
            }
            for (idx, line) in lines.iter().enumerate() {
                if line.contains(needle) {
                    hit_lines.insert(idx + 1);
                    if hit_lines.len() >= 5 {
                        break;
                    }
                }
            }
            if hit_lines.len() >= 5 {
                break;
            }
        }
    }

    let mut windows: Vec<(usize, usize)> = if hit_lines.is_empty() {
        vec![(1, total.min(35))]
    } else {
        hit_lines
            .into_iter()
            .take(4)
            .map(|ln| (ln.saturating_sub(4).max(1), (ln + 4).min(total)))
            .collect()
    };

    windows.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in windows {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 + 1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }

    let mut out = Vec::new();
    let mut emitted = 0usize;
    for (idx, (s, e)) in merged.iter().enumerate() {
        if idx > 0 {
            out.push("...".to_string());
        }
        for ln in *s..=*e {
            if emitted >= 55 {
                out.push("... [truncated]".to_string());
                return out.join("\n");
            }
            out.push(format!("{:>4} | {}", ln, lines[ln - 1]));
            emitted += 1;
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod conformance_context_enrichment_tests {
    use super::{
        enrich_conformance_slice_with_context, extract_enclosing_failing_tests,
        extract_traceback_source_slices, summarize_conf_reason,
    };

    #[test]
    fn summarize_conf_reason_keeps_assertion_and_location_on_one_line() {
        let details = "tests/test_a.py: FAILED tests/test_a.py::test_fwd
E   ValueError: expected [B, 3, 32, 32]
glm53_flash/vision.py:330: ValueError
";
        let r = summarize_conf_reason(details);
        assert!(!r.contains('\n'));
        assert!(!r.contains(']'));
        assert!(r.contains("test_fwd"));
        assert!(r.contains("ValueError"));
        assert!(r.contains("glm53_flash/vision.py:330"));
    }

    #[test]
    fn summarize_conf_reason_keeps_tensor_diff_detail() {
        let details = concat!(
            "FAILED tests/t.py::test_proj\n",
            "E   AssertionError: Tensor-likes are not close!\n",
            "E   Greatest absolute difference: 0.42 at index (0, 3)\n",
            "tests/t.py:42: AssertionError\n",
        );
        let r = summarize_conf_reason(details);
        assert!(r.contains("0.42 at index (0, 3)"), "got: {r}");
        assert!(r.contains("tests/t.py:42"), "got: {r}");
    }

    #[test]
    fn enclosing_failing_tests_brackets_long_functions_and_multi_failures() {
        let mut src = String::new();
        src.push_str(
            "def _helper_cfg():
    return 16

",
        );
        src.push_str(
            "def test_one():
    cfg = _helper_cfg()
",
        );
        for i in 0..90 {
            src.push_str(&format!(
                "    v_{} = {}
",
                i, i
            ));
        }
        src.push_str(
            "    assert cfg == 999

",
        );
        src.push_str(
            "def test_two():
    assert False
",
        );

        let details = "FAILED tests/test_u.py::test_one - AssertionError
FAILED tests/test_u.py::test_two - AssertionError
tests/test_u.py:96: AssertionError
tests/test_u.py:99: AssertionError
";
        let sliced = extract_enclosing_failing_tests(&src, details, "tests/test_u.py");
        assert!(sliced.contains("def test_one():"), "missing test_one header");
        assert!(sliced.contains("assert cfg == 999"), "missing deep failing assertion");
        assert!(sliced.contains("def test_two():"), "missing second failing test");

        let enriched = enrich_conformance_slice_with_context(&src, details, "tests/test_u.py", "");
        assert!(enriched.contains("def _helper_cfg():"), "missing ordinary helper");
    }

    #[test]
    fn traceback_source_slices_resolves_imported_module_relative_to_test_root() {
        let dir = std::env::temp_dir().join(format!("athena_tb_slice_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("pkg")).unwrap();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(
            dir.join("pkg/vision.py"),
            "line1 = 1
line2 = 2
raise ValueError('bad shape')
line4 = 4
",
        )
        .unwrap();
        std::fs::write(
            dir.join("tests/test_u.py"),
            "def test_x():
    pass
",
        )
        .unwrap();

        let details = "pkg/vision.py:3: ValueError: bad shape
";
        let test_path = dir.join("tests/test_u.py").to_string_lossy().to_string();
        let blocks = extract_traceback_source_slices(details, &test_path);
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].contains("[TRACEBACK_SOURCE]"));
        assert!(blocks[0].contains(">   3 | raise ValueError('bad shape')"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enclosing_failing_tests_includes_multiline_parametrize_decorator() {
        let src = concat!(
            "@pytest.mark.parametrize(\n",
            "    \"x,y\",\n",
            "    [\n",
            "        (1, 2),\n",
            "    ],\n",
            ")\n",
            "def test_param_case(x, y):\n",
            "    assert x == y\n"
        );
        let details = concat!(
            "FAILED tests/test_p.py::test_param_case[1-2]\n",
            "tests/test_p.py:8: AssertionError\n"
        );
        let sliced = extract_enclosing_failing_tests(src, details, "tests/test_p.py");
        assert!(sliced.contains("@pytest.mark.parametrize("), "got: {sliced}");
        assert!(sliced.contains("(1, 2)"), "got: {sliced}");
    }

    #[test]
    fn import_export_hints_locate_submodule_definition() {
        let dir = std::env::temp_dir().join(format!("athena_imp_hint_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("mypkg")).unwrap();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(dir.join("mypkg/__init__.py"), "from .sub import A\n").unwrap();
        std::fs::write(dir.join("mypkg/sub.py"), "class B:\n    pass\n").unwrap();
        let init_p = dir.join("mypkg/__init__.py").to_string_lossy().into_owned();
        let test_p = dir.join("tests/test_x.py").to_string_lossy().into_owned();
        let details = format!("E   ImportError: cannot import name 'B' from 'mypkg' ({init_p})");
        let hints = super::extract_import_export_hints(&details, &test_p);
        let joined = hints.join("\n");
        assert!(joined.contains("from mypkg.sub import B"), "got: {joined}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn conformance_slice_includes_module_import_header_when_present() {
        let mut src = String::from("from __future__ import annotations\nimport torch\n\n");
        for i in 0..10 {
            src.push_str(&format!("def _pad_{}():\n    pass\n\n", i));
        }
        src.push_str("def test_target():\n    assert answer_only_labels is not None\n");
        let details = "FAILED tests/test_u.py::test_target - NameError: name 'answer_only_labels' is not defined\ntests/test_u.py:25: NameError\n";
        let enriched = enrich_conformance_slice_with_context(&src, details, "tests/test_u.py", "");
        assert!(enriched.contains("# Module header & imports:"), "missing import header");
        assert!(enriched.contains("   2 | import torch"), "missing numbered import line");
        assert!(enriched.contains("def test_target():"), "missing failing test");
    }

    #[test]
    fn non_python_stub_check_allows_minimal_rust_and_flags_stubs() {
        assert!(super::non_python_deliverable_defects("fn a() -> i32 { 2 }").is_empty());
        assert!(!super::non_python_deliverable_defects("").is_empty());
        assert!(!super::non_python_deliverable_defects("todo!()").is_empty());
    }

    #[test]
    fn repair_guidance_scopes_torch_rule_to_python_tests_only() {
        let rs_fail = vec!["`pivot_test.rs`: bad".to_string()];
        let rs_msg = super::build_write_conformance_repair_guidance(&rs_fail, &rs_fail[0], false);
        assert!(!rs_msg.contains("gate_proj"));
        assert!(!rs_msg.contains("torch.randn"));
        let py_fail = vec!["`tests/test_u.py`: pytest check failed: err".to_string()];
        let py_msg = super::build_write_conformance_repair_guidance(&py_fail, &py_fail[0], true);
        assert!(py_msg.contains("gate_proj"));
    }
}
