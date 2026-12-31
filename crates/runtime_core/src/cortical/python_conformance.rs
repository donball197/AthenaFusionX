// Extracted from cortical_loop.rs; function and test bodies preserved.

mod reference_impl;
pub(crate) use reference_impl::python_test_reference_defects;
mod tautology;
pub(crate) use tautology::python_test_tautology_defects;
mod coverage_floor;
pub(crate) use coverage_floor::cov_count_real_tests;
use coverage_floor::{cov_requirement_scope, python_test_coverage_defects};

/// True when `path` is a Python test module (`test_*.py` or `*_test.py`).
pub(crate) fn is_python_test_file(path: &str) -> bool {
    let p = std::path::Path::new(path);
    if p.extension().and_then(|e| e.to_str()) != Some("py") {
        return false;
    }
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    name.starts_with("test_") || name.ends_with("_test.py")
}

fn inline_def_is_non_stub(line: &str) -> bool {
    let mut depth = 0i32;
    let mut seen_paren = line.starts_with("class ");
    for (i, ch) in line.char_indices() {
        match ch {
            '(' => {
                depth += 1;
                seen_paren = true;
            }
            ')' if depth > 0 => depth -= 1,
            ':' if depth == 0 && seen_paren => {
                let b = line[i + 1..].split('#').next().unwrap_or("").trim();
                return !b.is_empty()
                    && b != "pass"
                    && b != "..."
                    && !b.starts_with("raise NotImplementedError")
                    && !b.starts_with("\"\"\"")
                    && !b.starts_with("'''");
            }
            _ => {}
        }
    }
    false
}

/// Deterministic stub/completeness check for a written Python file, independent
/// of objective phrasing: rejects tiny files (except `__init__.py`), pure
/// import/TODO/`__main__` skeletons, and `test_*.py`/`*_test.py` modules with
/// zero non-stub `def test_*` functions/methods.
/// True when the objective asks for a standalone `python3` / plain-`assert`
/// verification script rather than a `pytest` `def test_*` suite.
pub(crate) fn allows_plain_assert_python_script(objective: &str) -> bool {
    let scope = cov_requirement_scope(objective);
    let obj_l = scope.to_ascii_lowercase();
    let forbids_pytest = obj_l.contains("without pytest")
        || obj_l.contains("no pytest")
        || obj_l.contains("not use pytest")
        || obj_l.contains("don't use pytest")
        || obj_l.contains("do not use pytest")
        || obj_l.contains("instead of pytest")
        || obj_l.contains("rather than pytest");
    let mentions_plain_assert = obj_l.contains("plain assert")
        || obj_l.contains("plain `assert`")
        || obj_l.contains("plain-assert");
    let has_pytest_positive = obj_l.contains("pytest") && !forbids_pytest;
    if has_pytest_positive {
        return false;
    }
    forbids_pytest || mentions_plain_assert || obj_l.contains("python3 ")
}

#[cfg(test)]
pub(crate) fn python_deliverable_stub_defects(path: &str, content: &str) -> Vec<String> {
    python_deliverable_stub_defects_inner(None, path, content)
}

pub(crate) fn python_deliverable_stub_defects_for_objective(
    objective: &str,
    path: &str,
    content: &str,
) -> Vec<String> {
    python_deliverable_stub_defects_inner(Some(objective), path, content)
}

fn python_deliverable_stub_defects_inner(
    objective: Option<&str>,
    path: &str,
    content: &str,
) -> Vec<String> {
    let mut defects = Vec::new();
    let file_name = std::path::Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or("");
    if file_name == "__init__.py" {
        return defects;
    }

    if check_python_stub_body_defects(path, content, &mut defects) {
        return defects;
    }

    if has_bad_python_init_import(content) {
        defects.push(
            "invalid Python import (`from __init__ import` / `import __init__`); import directly from the real package module (e.g. `from pkg.module import ...`)".to_string(),
        );
    }

    if is_python_test_file(path) {
        check_python_test_stub_defects(objective, path, content, &mut defects);
    }

    defects
}

fn check_python_stub_body_defects(path: &str, content: &str, defects: &mut Vec<String>) -> bool {
    let trimmed = content.trim();
    let is_short = trimmed.len() < 40;
    let mut has_def_or_class = false;
    let mut has_non_stub_stmt = false;
    let mut has_real_def_body = false;
    let mut has_todo_comment = false;
    let mut in_import_parens: i32 = 0;

    for line in content.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if t.starts_with('#') {
            let low = t.to_ascii_lowercase();
            if low.contains("todo") || low.contains("fixme") {
                has_todo_comment = true;
            }
            continue;
        }
        if t.starts_with("def ") || t.starts_with("async def ") || t.starts_with("class ") {
            has_def_or_class = true;
            has_non_stub_stmt = true;
            if inline_def_is_non_stub(t) {
                has_real_def_body = true;
            }
            continue;
        }
        if in_import_parens > 0 {
            let opens = t.matches('(').count() as i32;
            let closes = t.matches(')').count() as i32;
            in_import_parens = (in_import_parens + opens - closes).max(0);
            continue;
        }
        if t.starts_with("import ") || t.starts_with("from ") {
            let opens = t.matches('(').count() as i32;
            let closes = t.matches(')').count() as i32;
            in_import_parens = (opens - closes).max(0);
            continue;
        }
        if t == "pass"
            || t == "..."
            || t.starts_with("raise NotImplementedError")
            || t.starts_with("if __name__")
            || t == "pytest.main()"
            || t == "unittest.main()"
            || t == "main()"
        {
            continue;
        }
        has_non_stub_stmt = true;
        if has_def_or_class {
            has_real_def_body = true;
        }
    }

    if is_short && (is_python_test_file(path) || !has_real_def_body || has_todo_comment) {
        defects.push(format!(
            "Python deliverable looks like a stub or placeholder ({} bytes). Comments, docstrings and padding do not fix this; write the real implementation.",
            trimmed.len()
        ));
        return true;
    }

    if !has_def_or_class && !has_non_stub_stmt {
        defects.push(
            "Python deliverable contains only imports, placeholders, or __main__ boilerplate without real implementation".to_string(),
        );
    } else if !has_def_or_class && has_todo_comment {
        defects.push(
            "Python deliverable contains TODO/FIXME placeholders without function or class definitions".to_string(),
        );
    }
    false
}

fn has_bad_python_init_import(content: &str) -> bool {
    let mut in_doc: Option<&str> = None;
    for line in content.lines() {
        let t = line.trim();
        if let Some(delim) = in_doc {
            if t.contains(delim) {
                in_doc = None;
            }
            continue;
        }
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        for delim in ["\x22\x22\x22", "'''"] {
            if let Some(idx) = t.find(delim) {
                let after = &t[idx + delim.len()..];
                if !after.contains(delim) {
                    in_doc = Some(delim);
                }
                break;
            }
        }
        if in_doc.is_some() {
            continue;
        }
        if t.starts_with("from __init__ import ")
            || t.starts_with("from __init__ import\t")
            || t == "import __init__"
            || t.starts_with("import __init__ ")
            || t.starts_with("import __init__,")
            || t.starts_with("import __init__.")
            || t.starts_with("import __init__;")
        {
            return true;
        }
    }
    false
}

fn check_python_test_stub_defects(
    objective: Option<&str>,
    path: &str,
    content: &str,
    defects: &mut Vec<String>,
) {
    let lines: Vec<&str> = content.lines().collect();
    let mut test_fn_count = 0usize;
    let mut real_test_body_count = 0usize;
    let mut i = 0usize;

    while i < lines.len() {
        let ts = lines[i].trim_start();
        if ts.starts_with("def test_") || ts.starts_with("async def test_") {
            test_fn_count += 1;
            let (next_i, is_real) = python_test_def_has_real_body(&lines, i);
            if is_real {
                real_test_body_count += 1;
            }
            i = next_i;
        } else {
            i += 1;
        }
    }

    defects.extend(python_test_tautology_defects(path, content));

    if test_fn_count == 0 {
        let allows_plain = objective.is_some_and(allows_plain_assert_python_script);
        let has_plain_assert_entry = content.lines().any(|l| {
            let ts = l.trim_start();
            (ts.starts_with("assert ") && ts != "assert True")
                || (!l.starts_with(' ')
                    && !l.starts_with('\t')
                    && ts.starts_with("test_")
                    && ts.contains('('))
        });
        if !(allows_plain && has_plain_assert_entry) {
            defects.push(if allows_plain {
                "Python test script defines zero `def test_*` functions and zero `assert` checks".to_string()
            } else {
                "Python test file defines zero `def test_*` functions/methods (pytest would collect 0 items)".to_string()
            });
        }
    } else if real_test_body_count == 0 {
        defects.push(
            "all `def test_*` functions in Python test file are empty/pass/NotImplementedError stubs".to_string(),
        );
    }
}

fn python_test_def_has_real_body(lines: &[&str], def_idx: usize) -> (usize, bool) {
    let raw = lines[def_idx];
    let ts = raw.trim_start();
    let def_indent = raw.len() - ts.len();

    // Advance past multi-line signature if needed.
    let mut sig_end = def_idx;
    let mut paren_depth: i32 = ts.matches('(').count() as i32 - ts.matches(')').count() as i32;
    while paren_depth > 0 && sig_end + 1 < lines.len() {
        sig_end += 1;
        let s = lines[sig_end];
        paren_depth += s.matches('(').count() as i32 - s.matches(')').count() as i32;
    }

    // Check inline single-line body (`def test_x(): ...`)
    let sig_line = lines[sig_end];
    if let Some(colon_idx) = sig_line.rfind(':') {
        let after = sig_line[colon_idx + 1..].trim();
        let after_code = after.split('#').next().unwrap_or("").trim();
        if !after_code.is_empty() {
            let is_real = after_code != "pass"
                && after_code != "..."
                && !after_code.starts_with("raise NotImplementedError")
                && !after_code.starts_with("pytest.skip");
            return (sig_end + 1, is_real);
        }
    }

    // Multi-line body scan.
    let mut j = sig_end + 1;
    let mut in_docstring: Option<&str> = None;
    let mut has_real_stmt = false;
    while j < lines.len() {
        let b_raw = lines[j];
        let b_trim = b_raw.trim();
        if b_trim.is_empty() {
            j += 1;
            continue;
        }
        let indent = b_raw.len() - b_raw.trim_start().len();
        if in_docstring.is_none() && indent <= def_indent {
            break;
        }
        if let Some(delim) = in_docstring {
            if b_trim.contains(delim) {
                in_docstring = None;
            }
            j += 1;
            continue;
        }
        if b_trim.starts_with('#') {
            j += 1;
            continue;
        }
        for delim in ["\x22\x22\x22", "'''"] {
            if let Some(rest) = b_trim.strip_prefix(delim) {
                if !rest.contains(delim) {
                    in_docstring = Some(delim);
                }
                break;
            }
        }
        if in_docstring.is_some()
            || ((b_trim.starts_with("\x22\x22\x22")
                && b_trim.ends_with("\x22\x22\x22")
                && b_trim.len() >= 6)
                || (b_trim.starts_with("'''") && b_trim.ends_with("'''") && b_trim.len() >= 6))
        {
            j += 1;
            continue;
        }
        let code_part = b_trim.split('#').next().unwrap_or("").trim();
        if !code_part.is_empty()
            && code_part != "pass"
            && code_part != "..."
            && !code_part.starts_with("raise NotImplementedError")
            && !code_part.starts_with("pytest.skip")
        {
            has_real_stmt = true;
            break;
        }
        j += 1;
    }
    (sig_end + 1, has_real_stmt)
}

/// Deterministic conformance checks for a written Python file. Requirements are
/// derived from the objective text:
///   * `name()`                     -> file must define `def name(`
///   * snake_case identifiers       -> must appear in the file
///   * `import ONLY a, b and c`     -> only those top-level modules may be imported
///   * `under|at most N lines`      -> line cap (all lines counted)
///
/// Returns human-readable defects; empty means conformant.
pub(crate) fn python_conformance_defects(
    objective: &str,
    path: &str,
    content: &str,
) -> Vec<String> {
    let mut defects: Vec<String> = Vec::new();
    let obj_lower = objective.to_ascii_lowercase();

    let required_fns = extract_required_python_fns(objective);
    check_required_python_fns(&required_fns, content, &mut defects);
    check_required_snake_case_identifiers(objective, path, &required_fns, content, &mut defects);
    check_import_only_allowlist(objective, &obj_lower, content, &mut defects);
    check_python_line_cap(objective, content, &mut defects);

    defects.extend(python_test_coverage_defects(objective, path, content));
    defects
}

fn extract_required_python_fns(objective: &str) -> Vec<String> {
    let mut required_fns = Vec::new();
    let mut from = 0usize;
    while let Some(off) = objective[from..].find("()") {
        let end = from + off;
        let ident_rev: String = objective[..end]
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let name: String = ident_rev.chars().rev().collect();
        let starts_ok = name.chars().next().map(|c| !c.is_ascii_digit()).unwrap_or(false);
        let start = end - name.len();
        let before = &objective[..start];
        let is_attr_call = before.ends_with('.');
        let defining = before.split_whitespace().rev().take(3).any(|w| {
            let w = w.trim_matches(|c: char| !c.is_ascii_alphanumeric()).to_ascii_lowercase();
            w == "def" || w == "function" || w == "method" || w.starts_with("defin")
        });
        if starts_ok && !is_attr_call && defining && !required_fns.contains(&name) {
            required_fns.push(name);
        }
        from = end + 2;
    }
    required_fns
}

fn check_required_python_fns(required_fns: &[String], content: &str, defects: &mut Vec<String>) {
    for name in required_fns {
        let def_prefix = format!("def {}(", name);
        let async_prefix = format!("async def {}(", name);
        let defined = content.lines().any(|l| {
            let t = l.trim_start();
            t.starts_with(&def_prefix) || t.starts_with(&async_prefix)
        });
        if !defined {
            if content.contains(&def_prefix) {
                defects.push(format!(
                    "`def {}(` appears mid-line (for example after a `;`), which is invalid Python: a def must start its own line. The file has only {} line(s); put each statement on its own line with real line breaks",
                    name,
                    content.lines().count()
                ));
            } else {
                defects.push(format!("missing `def {}(...)` required by the objective", name));
            }
        }
    }
}

fn cov_identifier_requirement_scope(objective: &str) -> String {
    cov_requirement_scope(objective)
        .split_inclusive('\n')
        .map(|line| {
            if line.trim_start().starts_with("Test ") {
                line.to_string()
            } else {
                cov_mask_fact_equality_lhs(line)
            }
        })
        .collect()
}

/// Blank `name` in `name == <number>`: a stated value, not a required identifier.
fn cov_mask_fact_equality_lhs(line: &str) -> String {
    let mut bytes = line.as_bytes().to_vec();
    let mut i = 0usize;
    while i < bytes.len() {
        if !(bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
        if !line[start..i].contains('_') {
            continue;
        }
        let numeric = line[i..]
            .trim_start()
            .strip_prefix("==")
            .map(|rhs| rhs.trim_start().trim_start_matches('-'))
            .is_some_and(|rhs| rhs.starts_with(|c: char| c.is_ascii_digit()));
        if numeric {
            bytes[start..i].fill(b' ');
        }
    }
    String::from_utf8(bytes).expect("only ASCII bytes were replaced")
}

fn check_required_snake_case_identifiers(
    objective: &str,
    path: &str,
    required_fns: &[String],
    content: &str,
    defects: &mut Vec<String>,
) {
    let path_stem =
        std::path::Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
    let path_segments: Vec<String> = std::path::Path::new(path)
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(os) => os.to_str().map(|s| s.to_string()),
            _ => None,
        })
        .collect();
    const FILE_EXTS: &[&str] = &[
        ".py", ".rs", ".md", ".txt", ".json", ".toml", ".yaml", ".yml", ".sh", ".ts", ".js",
        ".cfg", ".ini", ".lock",
    ];
    let ident_scope = cov_identifier_requirement_scope(objective);
    let bytes = ident_scope.as_bytes();
    let mut tok_positions: Vec<(String, bool)> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let end = i;
            let tok = ident_scope[start..end].trim_matches('_');
            if tok.len() < 3 || !tok.contains('_') {
                continue;
            }
            if tok.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') {
                continue;
            }
            if tok == path_stem
                || path_segments.iter().any(|seg| seg == tok || seg.starts_with(&format!("{tok}.")))
                || required_fns.iter().any(|f| f == tok)
                || TOOL_NAMES.contains(&tok)
            {
                continue;
            }
            let after = &ident_scope[end..];
            let followed_by_ext = FILE_EXTS.iter().any(|ext| {
                after.starts_with(ext)
                    && after[ext.len()..]
                        .chars()
                        .next()
                        .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
            });
            let preceded_by_slash = start > 0 && bytes[start - 1] == b'/';
            let followed_by_slash = end < bytes.len() && bytes[end] == b'/';
            let followed_by_paren = after.trim_start().starts_with('(');
            let is_path_ref =
                followed_by_ext || followed_by_slash || (preceded_by_slash && !followed_by_paren);
            if let Some((_, has_non_path)) = tok_positions.iter_mut().find(|(t, _)| t == tok) {
                if !is_path_ref {
                    *has_non_path = true;
                }
            } else {
                tok_positions.push((tok.to_string(), !is_path_ref));
            }
        } else {
            i += 1;
        }
    }
    for (tok, has_non_path) in tok_positions {
        if has_non_path && !content.contains(tok.as_str()) {
            defects.push(format!("missing identifier `{}` named in the objective", tok));
        }
    }
}

fn check_import_only_allowlist(
    objective: &str,
    obj_lower: &str,
    content: &str,
    defects: &mut Vec<String>,
) {
    let Some(pos) = obj_lower.find("import only") else {
        return;
    };
    let after = &objective[pos + "import only".len()..];
    let sentence = after.split(". ").next().unwrap_or(after).trim().trim_end_matches('.');
    let mut allowed: Vec<String> = Vec::new();
    'items: for item in sentence.split(',') {
        let words: Vec<&str> = item.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        let mut i = if words[0].eq_ignore_ascii_case("and") { 1 } else { 0 };
        let mut batch: Vec<String> = Vec::new();
        let mut conforming = true;
        while i < words.len() {
            let w = words[i];
            if !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            {
                batch.push(w.split('.').next().unwrap_or(w).to_string());
                i += 1;
                if i < words.len() {
                    if words[i].eq_ignore_ascii_case("and") {
                        i += 1;
                    } else {
                        conforming = false;
                        break;
                    }
                }
            } else {
                conforming = false;
                break;
            }
        }
        if !conforming || batch.is_empty() {
            break 'items;
        }
        allowed.extend(batch);
    }
    if allowed.is_empty() {
        return;
    }
    let mut bad: Vec<String> = Vec::new();
    for line in content.lines() {
        let t = line.trim_start();
        let mut modules: Vec<String> = Vec::new();
        if let Some(rest) = t.strip_prefix("import ") {
            for part in rest.split(';').next().unwrap_or("").split(',') {
                let m = part.split_whitespace().next().unwrap_or("");
                modules.push(m.split('.').next().unwrap_or("").to_string());
            }
        } else if let Some(rest) = t.strip_prefix("from ") {
            let m = rest.split_whitespace().next().unwrap_or("");
            if !m.starts_with('.') {
                modules.push(m.split('.').next().unwrap_or("").to_string());
            }
        }
        for m in modules {
            if !m.is_empty() && m != "__future__" && !allowed.contains(&m) && !bad.contains(&m) {
                bad.push(m);
            }
        }
    }
    if !bad.is_empty() {
        defects.push(format!("imports not allowed by the objective: {}", bad.join(", ")));
    }
}

fn check_python_line_cap(objective: &str, content: &str, defects: &mut Vec<String>) {
    let words: Vec<String> = objective
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric()).to_ascii_lowercase())
        .collect();
    let mut max_lines: Option<usize> = None;
    for (idx, w) in words.iter().enumerate() {
        if w != "lines" || idx == 0 {
            continue;
        }
        let Ok(n) = words[idx - 1].parse::<usize>() else { continue };
        let prev = if idx >= 2 { words[idx - 2].as_str() } else { "" };
        let prev2 = if idx >= 3 { words[idx - 3].as_str() } else { "" };
        let limit = if matches!(
            (prev2, prev),
            (_, "under") | (_, "below") | ("fewer", "than") | ("less", "than")
        ) {
            Some(n.saturating_sub(1))
        } else if matches!((prev2, prev), ("at", "most") | ("up", "to"))
            || (prev2 == "more" && prev == "than" && idx >= 4 && words[idx - 4] == "no")
        {
            Some(n)
        } else {
            None
        };
        if let Some(l) = limit {
            max_lines = Some(max_lines.map_or(l, |m| m.min(l)));
        }
    }
    if let Some(limit) = max_lines {
        let n_lines = content.lines().count();
        if n_lines > limit {
            defects.push(format!("{} lines exceeds the objective's limit of {}", n_lines, limit));
        }
    }
}

/// `ast.parse` the file with python3 (no bytecode side effects). Returns None when the file
/// parses, or when python3 is unavailable (the check is skipped, never blocking).
pub(crate) async fn python_syntax_error(path: &str) -> Option<String> {
    let out = tokio::process::Command::new("python3")
        .args([
            "-c",
            "import ast,sys; ast.parse(open(sys.argv[1], encoding='utf-8').read(), sys.argv[1])",
            path,
        ])
        .output()
        .await
        .ok()?;
    if out.status.success() {
        None
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> =
            stderr.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
        let start = tail.len().saturating_sub(3);
        let msg = tail[start..].join(" | ");
        Some(if msg.is_empty() { "syntax error".to_string() } else { msg })
    }
}

/// Action/tool names. The objective names these as instructions ("use the
/// write_file tool"), not as identifiers the produced file must contain.
pub(super) const TOOL_NAMES: &[&str] = &[
    "atomic_patch",
    "calculate_entropy",
    "delegate_task",
    "diff_patch",
    "execute_command",
    "export_report",
    "fetch_ui_snapshot",
    "git_rollback",
    "halt",
    "lazarus_snapshot",
    "patch_file",
    "patch_function",
    "read_file",
    "read_file_chunk",
    "read_function",
    "replace_lines",
    "run_tests",
    "scrape_url",
    "search_code",
    "search_memory",
    "spawn_subagent",
    "synthesize_report",
    "vmo_create",
    "write_file",
];

#[cfg(test)]
mod conformance_tests {
    use super::python_conformance_defects;

    const OBJ: &str = "Write a Python script exactly named 'sys_monitor.py' in the current directory. The script must import ONLY json, sys, and psutil, define a function get_metrics() returning a dict with cpu_percent and memory_percent, print it as JSON, and remain under 20 lines.";

    #[test]
    fn rejects_import_only_stub() {
        let d = python_conformance_defects(OBJ, "sys_monitor.py", "import json, sys, psutil");
        assert!(d.iter().any(|x| x.contains("get_metrics")), "{d:?}");
        assert!(d.iter().any(|x| x.contains("cpu_percent")), "{d:?}");
        assert!(d.iter().any(|x| x.contains("memory_percent")), "{d:?}");
    }

    #[test]
    fn accepts_conforming_script() {
        let src = "import json\nimport sys\nimport psutil\n\ndef get_metrics():\n    return {\"cpu_percent\": psutil.cpu_percent(), \"memory_percent\": psutil.virtual_memory().percent}\n\nif __name__ == \"__main__\":\n    json.dump(get_metrics(), sys.stdout)\n";
        let d = python_conformance_defects(OBJ, "sys_monitor.py", src);
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn rejects_forbidden_import_and_long_file() {
        let src = format!("import os\n{}", "x = 1\n".repeat(24));
        let d = python_conformance_defects(OBJ, "sys_monitor.py", &src);
        assert!(d.iter().any(|x| x.contains("imports not allowed")), "{d:?}");
        assert!(d.iter().any(|x| x.contains("exceeds")), "{d:?}");
    }
}

#[cfg(test)]
mod conformance_regression_tests {
    use super::python_conformance_defects;

    #[test]
    fn tool_names_in_the_objective_are_not_required_identifiers() {
        let objective = "Use the write_file tool to create auth.py containing the token discovered from secret.json in the format:\ndef get_token():\n    return \"ATHENA_777_OMEGA\"";
        let content = "def get_token():\n    return \"ATHENA_777_OMEGA\"\n";
        let defects = python_conformance_defects(objective, "auth.py", content);
        assert!(defects.is_empty(), "unexpected defects: {:?}", defects);
    }

    #[test]
    fn real_snake_case_identifiers_are_still_required() {
        let objective = "Create calc.py that must use the name total_sum";
        let defects = python_conformance_defects(objective, "calc.py", "x = 1\n");
        assert!(defects.iter().any(|d| d.contains("total_sum")), "defects: {:?}", defects);
    }

    #[test]
    fn stated_values_are_not_required_identifiers() {
        let objective = "It gives visual_token_count == 4 and inserted_token_count == 6.\nModelConfig(max_sequence_length=64).\nTest 1: assert inserted_token_count == 6 and call prepare_input_ids().";
        let mut missing = Vec::new();
        super::check_required_snake_case_identifiers(
            objective,
            "test.py",
            &[],
            "def test_one():\n    pass\n",
            &mut missing,
        );
        for name in ["max_sequence_length", "inserted_token_count", "prepare_input_ids"] {
            assert!(missing.iter().any(|d| d.contains(name)), "{name}: {missing:?}");
        }
        assert!(!missing.iter().any(|d| d.contains("visual_token_count")), "{missing:?}");
    }

    #[test]
    fn attribute_calls_in_objective_are_not_required_definitions() {
        let obj = "Write a file named \"sys_monitor_v2.py\" containing EXACTLY this code:\nimport json\nimport os\ndef get_metrics():\n    return {\"load_avg\": os.getloadavg()}\nprint(json.dumps(get_metrics()))";
        let src = "import json\nimport os\ndef get_metrics():\n    return {\"load_avg\": os.getloadavg()}\nprint(json.dumps(get_metrics()))\n";
        let d = python_conformance_defects(obj, "sys_monitor_v2.py", src);
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn stub_is_still_rejected_for_the_exact_code_objective() {
        let obj = "Write a file named \"sys_monitor_v2.py\" containing EXACTLY this code:\nimport json\nimport os\ndef get_metrics():\n    return {\"load_avg\": os.getloadavg()}\nprint(json.dumps(get_metrics()))";
        let d = python_conformance_defects(
            obj,
            "sys_monitor_v2.py",
            "import json import os def get_metrics(): return {",
        );
        assert!(d.iter().any(|x| x.contains("get_metrics")), "{d:?}");
    }
}

#[cfg(test)]
mod midline_def_tests {
    use super::python_conformance_defects;

    const OBJ: &str = "Define a function get_metrics() returning a dict.";

    #[test]
    fn midline_def_gets_a_specific_message() {
        let d = python_conformance_defects(
            OBJ,
            "m.py",
            "import json, os; def get_metrics(): return {}",
        );
        assert!(d.iter().any(|m| m.contains("mid-line")), "{:?}", d);
        assert!(!d.iter().any(|m| m.contains("missing `def")), "{:?}", d);
    }

    #[test]
    fn truly_missing_def_keeps_the_old_message() {
        let d = python_conformance_defects(OBJ, "m.py", "import json, os");
        assert!(d.iter().any(|m| m.contains("missing `def get_metrics")), "{:?}", d);
    }

    #[test]
    fn proper_multiline_def_is_accepted() {
        let src = "import json, os\n\ndef get_metrics():\n    return {'load_avg': os.getloadavg()}\n\nprint(json.dumps(get_metrics()))\n";
        let d = python_conformance_defects(OBJ, "m.py", src);
        assert!(!d.iter().any(|m| m.contains("def get_metrics")), "{:?}", d);
    }
}

#[cfg(test)]
mod filename_exclusion_tests {
    use super::python_conformance_defects;

    #[test]
    fn ignores_reference_python_filenames_in_objective() {
        let obj = "Create glm-5.3-flash-from-scratch/tests/test_vision_unit.py matching the style of glm-5.3-flash-from-scratch/tests/test_model_correctness.py and exercising build_vision_tower.";
        let body = "def build_vision_tower():\n    return True\n";
        let defects = python_conformance_defects(
            obj,
            "glm-5.3-flash-from-scratch/tests/test_vision_unit.py",
            body,
        );
        assert!(defects.is_empty(), "unexpected defects: {:?}", defects);
    }
}

#[cfg(test)]
mod stub_and_test_completeness_tests {
    use super::{is_python_test_file, python_deliverable_stub_defects};

    #[test]
    fn rejects_multiline_import_todo_test_skeleton() {
        let stub = r#"# Unit tests for module components

import torch
import pytest
from pkg.vision import (
    Encoder, Config, Projector
)

# TODO: Implement unit tests for each component listed above

if __name__ == '__main__':
    pytest.main()
"#;
        let d = python_deliverable_stub_defects("pkg/tests/test_vision_unit.py", stub);
        assert!(!d.is_empty(), "expected stub defects, got none");
        assert!(d.iter().any(|m| m.contains("def test_*")), "{d:?}");
    }

    #[test]
    fn rejects_pass_only_test_functions() {
        let stub = "import pytest\n\ndef test_encoder():\n    '''pending'''\n    pass\n\ndef test_projector(): ...\n";
        let d = python_deliverable_stub_defects("tests/test_unit.py", stub);
        assert!(d.iter().any(|m| m.contains("stubs")), "{d:?}");
    }

    #[test]
    fn accepts_real_pytest_suite() {
        let real = "import pytest\n\ndef test_addition():\n    assert 1 + 1 == 2\n";
        let d = python_deliverable_stub_defects("tests/test_math.py", real);
        assert!(d.is_empty(), "unexpected defects: {:?}", d);
    }

    #[test]
    fn allows_plain_assert_script_without_pytest_when_requested() {
        let obj = "Write tests/test_smoke.py as a standalone script using plain assert statements without pytest.";
        let ok_script = "from math_ops import add\n\nassert add(1, 2) == 3\n";
        let empty_script = "from math_ops import add\nprint('loaded')\n";
        assert!(super::python_deliverable_stub_defects_for_objective(
            obj,
            "tests/test_smoke.py",
            ok_script
        )
        .is_empty());
        assert!(!super::python_deliverable_stub_defects_for_objective(
            obj,
            "tests/test_smoke.py",
            empty_script
        )
        .is_empty());
        assert!(
            !super::python_deliverable_stub_defects("tests/test_smoke.py", ok_script).is_empty()
        );
    }

    #[test]
    fn exempts_init_py_and_accepts_short_working_script() {
        assert!(python_deliverable_stub_defects("pkg/__init__.py", "").is_empty());
        assert!(python_deliverable_stub_defects(
            "pkg/cli.py",
            "import json\nprint(json.dumps({'ok': True}))\n"
        )
        .is_empty());
        assert!(is_python_test_file("a/b/test_foo.py"));
        assert!(!is_python_test_file("a/b/foo.py"));
    }

    #[test]
    fn rejects_bare_dunder_init_imports() {
        let bad = "from __init__ import *\nimport pytest\n\ndef test_ok():\n    assert True\n";
        let d = python_deliverable_stub_defects("tests/test_zero_hints_eval.py", bad);
        assert!(d.iter().any(|m| m.contains("__init__")), "{d:?}");

        let ok =
            "from glm53_flash.tokenizer import ByteTokenizer\n\ndef test_ok():\n    assert True\n";
        let d_ok = python_deliverable_stub_defects("tests/test_zero_hints_eval.py", ok);
        assert!(d_ok.is_empty(), "{d_ok:?}");
    }

    #[test]
    fn accepts_compact_real_python_function_under_40_bytes() {
        assert!(python_deliverable_stub_defects("tmp/a1/add.py", "def add(a, b): return a + b",)
            .is_empty());
        assert!(python_deliverable_stub_defects(
            "tmp/a1/add.py",
            "def add(a, b):\n    return a + b",
        )
        .is_empty());
        assert!(!python_deliverable_stub_defects("tmp/a1/add.py", "def f(): pass",).is_empty());
        assert!(!python_deliverable_stub_defects("tests/test_add.py", "def test_a(): assert 1",)
            .is_empty());
    }
}
