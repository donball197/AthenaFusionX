//! Traceback path resolution, import/export hints, and context enrichment.

use super::python_ast::{extract_enclosing_failing_tests, collect_python_call_and_fixture_names, extract_python_defs_by_name};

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

pub(super) fn extract_traceback_source_slices(details: &str, test_path: &str) -> Vec<String> {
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

pub(crate) fn enrich_conformance_slice_with_context(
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

pub(super) fn extract_import_export_hints(details: &str, test_path: &str) -> Vec<String> {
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

