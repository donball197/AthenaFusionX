// Extracted from cortical_loop.rs; function and test bodies preserved.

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
            "Python deliverable is too short ({} bytes); likely a stub",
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
fn mask_python_strings_and_comments(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    let mut q: Option<char> = None;
    while let Some(c) = chars.next() {
        if let Some(qc) = q {
            if c == '\\' {
                chars.next();
            } else if c == qc {
                q = None;
                out.push('"');
            }
            continue;
        }
        if c == '#' {
            break;
        }
        if c == '"' || c == '\'' {
            q = Some(c);
            out.push('"');
        } else {
            out.push(c);
        }
    }
    out
}

fn scan_python_ternary_and_or_true_defects(content: &str, defects: &mut Vec<String>) {
    let mut in_doc: Option<&str> = None;
    let mut in_assert = false;
    let mut paren: i32 = 0;
    for (idx, raw) in content.lines().enumerate() {
        let tr = raw.trim();
        if let Some(d) = in_doc {
            if tr.contains(d) {
                in_doc = None;
            }
            continue;
        }
        if tr.is_empty() || tr.starts_with('#') {
            continue;
        }
        let mut opened = false;
        for d in ["\"\"\"", "'''"] {
            if let Some(p) = tr.find(d) {
                if !tr[p + 3..].contains(d) {
                    in_doc = Some(d);
                    opened = true;
                }
                break;
            }
        }
        if opened {
            continue;
        }
        let masked = mask_python_strings_and_comments(raw);
        let mt = masked.trim();
        if mt.is_empty() {
            continue;
        }
        let norm_sp: String =
            mt.replace(['(', ')'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
        let wrapped = format!(" {} ", norm_sp);
        if wrapped.contains(" if False else ") || wrapped.contains(" if True else ") {
            defects.push(format!("line {} contains dead ternary `if False/True else`", idx + 1));
        }
        let is_assert_line =
            mt == "assert" || mt.starts_with("assert ") || mt.starts_with("assert(");
        if is_assert_line {
            in_assert = true;
            paren = 0;
        }
        if in_assert {
            let norm = format!(" {} ", mt);
            if norm.contains(" or True ")
                || norm.contains(" or True)")
                || norm.contains(" or True,")
                || norm.contains(" or True:")
                || norm.contains(" True or ")
                || mt.ends_with(" or True")
            {
                defects
                    .push(format!("line {} contains tautological `or True` in assertion", idx + 1));
            }
            paren += mt.matches('(').count() as i32 + mt.matches('[').count() as i32
                - mt.matches(')').count() as i32
                - mt.matches(']').count() as i32;
            if paren <= 0 {
                in_assert = false;
                paren = 0;
            }
        }
    }
}

fn scan_python_shape0_only_defects(content: &str, defects: &mut Vec<String>) {
    let lines: Vec<&str> = content.lines().collect();
    let mut i = 0usize;
    while i < lines.len() {
        let tr = lines[i].trim_start();
        if !(tr.starts_with("def test_") || tr.starts_with("async def test_")) {
            i += 1;
            continue;
        }
        let ind = lines[i].len() - tr.len();
        let mut end = i + 1;
        while end < lines.len() {
            let ltr = lines[end].trim_start();
            let lind = lines[end].len() - ltr.len();
            if !ltr.is_empty()
                && !ltr.starts_with('#')
                && lind <= ind
                && (ltr.starts_with("def ")
                    || ltr.starts_with("async def ")
                    || ltr.starts_with("class "))
            {
                break;
            }
            end += 1;
        }
        let bm: Vec<(usize, String)> =
            (i..end).map(|li| (li, mask_python_strings_and_comments(lines[li]))).collect();
        let bc: String = bm
            .iter()
            .map(|(_, m)| m.chars().filter(|c| !c.is_whitespace()).collect::<String>())
            .collect();
        for (li, m) in &bm {
            let t = m.trim();
            if !(t.starts_with("assert ") || t.starts_with("assert(")) {
                continue;
            }
            let body = t.strip_prefix("assert").unwrap_or("").trim_start();
            if let Some(pos) = body.find(".shape[0]") {
                let after = body[pos + 9..].trim_start();
                if !after.starts_with("==") {
                    continue;
                }
                let base: String = body[..pos]
                    .chars()
                    .rev()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                let base = base.trim_start_matches('.');
                if base.is_empty() {
                    continue;
                }
                let full = bc.contains(&format!("{base}.shape=="))
                    || bc.contains(&format!("{base}.shape)=="))
                    || bc.contains(&format!("{base}.shape[1]"))
                    || bc.contains(&format!("{base}.shape[2]"));
                if !full {
                    defects.push(format!("line {} checks only `{base}.shape[0] ==`", li + 1));
                }
            }
        }
        i = end;
    }
}

pub(crate) fn python_test_tautology_defects(path: &str, content: &str) -> Vec<String> {
    let mut defects = Vec::new();
    if !is_python_test_file(path) {
        return defects;
    }
    scan_python_ternary_and_or_true_defects(content, &mut defects);
    scan_python_shape0_only_defects(content, &mut defects);
    defects
}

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

fn cov_requirement_scope(objective: &str) -> String {
    let before_lineage = objective.split("\nLINEAGE CONTEXT:").next().unwrap_or(objective);
    let local = before_lineage
        .split("\nASSIGNED ROLE:")
        .next()
        .unwrap_or(before_lineage)
        .split("\nMANDATORY NODE SUCCESS CRITERIA:")
        .next()
        .unwrap_or(before_lineage);
    let mut out = local.to_string();
    if let Some(pos) = before_lineage.find("\nROOT DIRECTIVE CONTEXT:") {
        let tail = &before_lineage[pos + "\nROOT DIRECTIVE CONTEXT:".len()..];
        let trimmed = tail.trim();
        if !trimmed.is_empty() && !out.contains(trimmed) {
            out.push('\n');
            out.push_str(trimmed);
        }
    }
    out
}

fn cov_is_camel_symbol(w: &str) -> bool {
    if w.len() < 4 || !w.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
        return false;
    }
    // A required symbol must be an identifier, not a call or assignment.
    if !w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    if !w.chars().any(|c| c.is_ascii_lowercase()) {
        return false;
    }
    if w.chars().filter(|c| c.is_ascii_uppercase()).count() < 2 {
        return false;
    }
    if w.ends_with("Error") || w.ends_with("Exception") || w.ends_with("Warning") {
        return false;
    }
    !matches!(
        w,
        "PyTorch"
            | "NumPy"
            | "SciPy"
            | "TensorFlow"
            | "JavaScript"
            | "TypeScript"
            | "Markdown"
            | "GitHub"
            | "HuggingFace"
            | "CodeAnalyzer"
            | "TaskGraph"
            | "DataFrame"
            | "TensorBoard"
            | "OrderedDict"
            | "DefaultDict"
            | "SimpleNamespace"
            | "Tensor"
            | "Module"
            | "Optional"
            | "Callable"
            | "Sequence"
            | "Protocol"
            | "Literal"
            | "TypeVar"
            | "Generic"
    )
}

fn cov_has_word(hay: &str, word: &str) -> bool {
    let hb = hay.as_bytes();
    let mut from = 0usize;
    while let Some(off) = hay[from..].find(word) {
        let s = from + off;
        let e = s + word.len();
        let l_ok = s == 0 || !(hb[s - 1].is_ascii_alphanumeric() || hb[s - 1] == b'_');
        let r_ok = e >= hb.len() || !(hb[e].is_ascii_alphanumeric() || hb[e] == b'_');
        if l_ok && r_ok {
            return true;
        }
        from = e;
    }
    false
}

fn cov_split_top_level_clauses(spec: &str) -> usize {
    let mut count = 0usize;
    let mut depth = 0i32;
    let mut has_tok = false;
    for ch in spec.chars() {
        match ch {
            '(' | '[' => {
                depth += 1;
                has_tok = true;
            }
            ')' | ']' => {
                depth = (depth - 1).max(0);
                has_tok = true;
            }
            ',' | ';' if depth == 0 => {
                if has_tok {
                    count += 1;
                    has_tok = false;
                }
            }
            c if !c.is_whitespace() => {
                has_tok = true;
            }
            _ => {}
        }
    }
    if has_tok {
        count += 1;
    }
    count
}

fn cov_extract_parens_clauses(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            let start = i + 1;
            let mut depth = 1i32;
            let mut j = start;
            while j < bytes.len() && depth > 0 {
                if bytes[j] == b'(' {
                    depth += 1;
                } else if bytes[j] == b')' {
                    depth -= 1;
                }
                j += 1;
            }
            if depth == 0 {
                let inner = &line[start..j - 1];
                if !inner.trim().is_empty() && inner.contains(',') {
                    return Some(inner);
                }
            }
        }
        i += 1;
    }
    None
}

fn cov_explicit_test_floor(req_lower: &str) -> usize {
    let toks: Vec<&str> = req_lower.split_whitespace().collect();
    let mut floor = 0usize;
    let adjectives = [
        "unit",
        "pytest",
        "focused",
        "independent",
        "passing",
        "separate",
        "distinct",
        "comprehensive",
        "minimal",
        "small",
        "tiny",
        "granular",
        "or",
        "more",
        "plus",
        "real",
        "valid",
    ];
    for (idx, raw) in toks.iter().enumerate() {
        let t = raw.trim_matches(|c: char| matches!(c, ',' | '.' | ':' | ';'));
        let (num_opt, op_add, has_op) = if let Some(s) = t.strip_suffix('+') {
            (s.parse::<usize>().ok(), 0usize, true)
        } else if let Some(s) = t.strip_prefix(">=") {
            (s.parse::<usize>().ok(), 0usize, true)
        } else if let Some(s) = t.strip_prefix('>') {
            (s.parse::<usize>().ok(), 1usize, true)
        } else {
            (t.parse::<usize>().ok(), 0usize, false)
        };
        let Some(n) = num_opt else { continue };
        if !(2..=500).contains(&n) {
            continue;
        }
        let mut found_test = false;
        for step in 1..=3 {
            let Some(nt) = toks.get(idx + step) else { break };
            let w = nt.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            if w == "test" || w == "tests" || w == "testcases" {
                found_test = true;
                break;
            }
            if !adjectives.contains(&w) {
                break;
            }
        }
        if !found_test {
            continue;
        }
        let p1 = toks
            .get(idx.wrapping_sub(1))
            .map(|s| s.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
            .unwrap_or("");
        let p2 = toks
            .get(idx.wrapping_sub(2))
            .map(|s| s.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
            .unwrap_or("");
        let add = if has_op {
            Some(op_add)
        } else if p1 == "over"
            || (p2 == "more" && p1 == "than")
            || p1 == "above"
            || p1 == "exceeding"
        {
            Some(1)
        } else if (p2 == "at" && p1 == "least")
            || (p2 == "minimum" && p1 == "of")
            || p1 == "minimum"
            || p1 == "min"
            || matches!(
                p1,
                "write"
                    | "create"
                    | "include"
                    | "have"
                    | "contain"
                    | "with"
                    | "of"
                    | "generate"
                    | "add"
                    | "implement"
                    | "cover"
            )
            || toks.get(idx + 1).is_some_and(|w| *w == "+")
        {
            Some(0)
        } else {
            None
        };
        if let Some(delta) = add {
            floor = floor.max(n + delta);
        }
    }
    floor
}

pub(crate) fn cov_count_real_tests(content: &str) -> usize {
    let lines: Vec<&str> = content.lines().collect();
    let mut count = 0usize;
    let mut i = 0usize;
    while i < lines.len() {
        let raw = lines[i];
        let ts = raw.trim_start();
        if ts.starts_with("def test_") || ts.starts_with("async def test_") {
            let def_indent = raw.len() - ts.len();
            let mut sig_end = i;
            let mut depth: i32 = ts.matches('(').count() as i32 - ts.matches(')').count() as i32;
            while depth > 0 && sig_end + 1 < lines.len() {
                sig_end += 1;
                let s = lines[sig_end];
                depth += s.matches('(').count() as i32 - s.matches(')').count() as i32;
            }
            let sig_line = lines[sig_end];
            if let Some(col) = sig_line.rfind(':') {
                let after = sig_line[col + 1..].trim();
                let code = after.split('#').next().unwrap_or("").trim();
                if !code.is_empty() {
                    if code != "pass"
                        && code != "..."
                        && !code.starts_with("raise NotImplementedError")
                    {
                        count += 1;
                    }
                    i = sig_end + 1;
                    continue;
                }
            }
            let mut j = sig_end + 1;
            let mut in_doc: Option<&str> = None;
            let mut has_stmt = false;
            while j < lines.len() {
                let b = lines[j];
                let bt = b.trim();
                if bt.is_empty() {
                    j += 1;
                    continue;
                }
                if in_doc.is_none() && (b.len() - b.trim_start().len()) <= def_indent {
                    break;
                }
                if let Some(d) = in_doc {
                    if bt.contains(d) {
                        in_doc = None;
                    }
                    j += 1;
                    continue;
                }
                if bt.starts_with('#') {
                    j += 1;
                    continue;
                }
                let d3 = "\"\"\"";
                let s3 = concat!("'", "''");
                let opened = [d3, s3].into_iter().find(|d| bt.starts_with(d));
                if let Some(d) = opened {
                    if !bt[3..].contains(d) {
                        in_doc = Some(d);
                    }
                    j += 1;
                    continue;
                }
                let code = bt.split('#').next().unwrap_or("").trim();
                if !code.is_empty()
                    && code != "pass"
                    && code != "..."
                    && !code.starts_with("raise NotImplementedError")
                    && !code.starts_with("pytest.skip")
                {
                    has_stmt = true;
                    break;
                }
                j += 1;
            }
            if has_stmt {
                count += 1;
            }
            i = sig_end + 1;
        } else {
            i += 1;
        }
    }
    count
}

fn cov_is_std_or_framework_mod(mod_name: &str) -> bool {
    matches!(
        mod_name,
        "__future__"
            | "pytest"
            | "unittest"
            | "torch"
            | "numpy"
            | "math"
            | "typing"
            | "dataclasses"
            | "pathlib"
            | "json"
            | "os"
            | "sys"
            | "re"
            | "functools"
            | "itertools"
            | "collections"
            | "copy"
            | "warnings"
            | "contextlib"
            | "io"
            | "tempfile"
            | "shutil"
            | "inspect"
            | "time"
            | "random"
    )
}

struct ParsedTestImports {
    imported_project_syms: Vec<String>,
    body_code: String,
}

fn push_python_import_names(s: &str, list: &mut Vec<String>) {
    let s = s.split('#').next().unwrap_or(s);
    for part in s.split(',') {
        let bound = part
            .split(" as ")
            .last()
            .unwrap_or("")
            .trim()
            .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        let ok = bound.len() >= 3
            && bound.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && (cov_is_camel_symbol(bound) || bound.contains('_'));
        if ok && !list.iter().any(|x| x == bound) {
            list.push(bound.to_string());
        }
    }
}

fn parse_python_test_imports_and_body(content: &str) -> ParsedTestImports {
    let mut imported_project_syms: Vec<String> = Vec::new();
    let mut body_code = String::new();
    let mut in_import = false;
    let mut import_is_std = false;

    for line in content.lines() {
        let code_line = line.split('#').next().unwrap_or("");
        let trim_code = code_line.trim();
        if in_import {
            if !import_is_std {
                push_python_import_names(
                    &trim_code.replace(['(', ')'], ""),
                    &mut imported_project_syms,
                );
            }
            if trim_code.contains(')') {
                in_import = false;
            }
            continue;
        }
        let is_top = !line.starts_with(' ') && !line.starts_with('\t');
        if is_top && trim_code.starts_with("from ") {
            let rest = trim_code.strip_prefix("from ").unwrap_or("");
            let mod_root =
                rest.split_whitespace().next().unwrap_or("").split('.').next().unwrap_or("");
            import_is_std = cov_is_std_or_framework_mod(mod_root);
            if let Some((_, rhs)) = rest.split_once(" import ") {
                if !import_is_std {
                    let clean = rhs.replace(['(', ')'], "");
                    push_python_import_names(&clean, &mut imported_project_syms);
                }
                if rhs.contains('(') && !rhs.contains(')') {
                    in_import = true;
                }
            }
            continue;
        }
        if is_top && trim_code.starts_with("import ") {
            continue;
        }
        if !trim_code.is_empty() {
            body_code.push_str(trim_code);
            body_code.push('\n');
        }
    }

    ParsedTestImports { imported_project_syms, body_code }
}

struct ParsedScopeTargets {
    spec_symbols: Vec<String>,
    snake_targets: Vec<String>,
    bullet_count: usize,
    clause_total: usize,
}

fn is_snake_target(tok: &str, path_stem: &str) -> bool {
    tok.len() >= 4
        && tok.contains('_')
        && !tok.starts_with("test_")
        && tok != path_stem
        && !TOOL_NAMES.contains(&tok)
        && tok.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn parse_coverage_scope_targets(scope: &str, path: &str) -> ParsedScopeTargets {
    let path_stem = std::path::Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let mut spec_symbols: Vec<String> = Vec::new();
    let mut snake_targets: Vec<String> = Vec::new();
    let mut bullet_count = 0usize;
    let mut clause_total = 0usize;

    for raw in scope.lines() {
        let t = raw.trim();
        let after_bullet = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| {
            let d = t.find(". ")?;
            let h = &t[..d];
            let ok = !h.is_empty() && h.len() <= 3 && h.chars().all(|c| c.is_ascii_digit());
            ok.then(|| &t[d + 2..])
        });
        if let Some(rest) = after_bullet {
            let head =
                rest.split('(').next().unwrap_or(rest).split(':').next().unwrap_or(rest).trim();
            let sym_head = head
                .split(" \u{2014} ")
                .next()
                .unwrap_or(head)
                .split(" -- ")
                .next()
                .unwrap_or(head);
            for chunk in sym_head.split_whitespace() {
                if [".py", ".rs", ".md", ".ts", ".js"].iter().any(|e| chunk.contains(e)) {
                    continue;
                }
                for part in chunk.split(['/', ',']) {
                    let tok = part.trim_matches(|c: char| {
                        matches!(c, '`' | ':' | ',' | ';' | '"' | '\'' | '*')
                    });
                    if cov_is_camel_symbol(tok) && !spec_symbols.iter().any(|x| x == tok) {
                        spec_symbols.push(tok.to_string());
                    } else if is_snake_target(tok, path_stem)
                        && !snake_targets.iter().any(|x| x == tok)
                    {
                        snake_targets.push(tok.to_string());
                    }
                }
            }
            if let Some(inner) = cov_extract_parens_clauses(rest) {
                let c = cov_split_top_level_clauses(inner);
                if c >= 2 {
                    bullet_count += 1;
                    clause_total += c;
                }
            } else if let Some((_, rhs)) = rest.split_once(':') {
                if rhs.contains(',') {
                    let c = cov_split_top_level_clauses(rhs);
                    if c >= 2 {
                        bullet_count += 1;
                        clause_total += c;
                    }
                }
            }
        } else if t.contains(',') && !t.starts_with('#') {
            let mut lc: Vec<String> = Vec::new();
            let mut ls: Vec<String> = Vec::new();
            for part in t.split([',', ';']) {
                for chunk in part.split_whitespace() {
                    if [".py", ".rs", ".md", ".ts", ".js"].iter().any(|e| chunk.contains(e))
                        || chunk.contains('/')
                    {
                        continue;
                    }
                    let tok = chunk.trim_matches(|c: char| {
                        matches!(c, '`' | ':' | ',' | ';' | '"' | '\'' | '*' | '(' | ')' | '.')
                    });
                    if cov_is_camel_symbol(tok) && !lc.iter().any(|x| x == tok) {
                        lc.push(tok.to_string());
                    } else if is_snake_target(tok, path_stem) && !ls.iter().any(|x| x == tok) {
                        ls.push(tok.to_string());
                    }
                }
            }
            if lc.len() + ls.len() >= 3 {
                for sym in lc {
                    if !spec_symbols.iter().any(|x| x == &sym) {
                        spec_symbols.push(sym);
                    }
                }
                for tok in ls {
                    if !snake_targets.iter().any(|x| x == &tok) {
                        snake_targets.push(tok);
                    }
                }
            }
        }

        let mut from = 0usize;
        while let Some(off) = t[from..].find('`') {
            let s = from + off + 1;
            if let Some(end_off) = t[s..].find('`') {
                let inner = &t[s..s + end_off];
                if cov_is_camel_symbol(inner) && !spec_symbols.iter().any(|x| x == inner) {
                    spec_symbols.push(inner.to_string());
                } else if is_snake_target(inner, path_stem)
                    && !snake_targets.iter().any(|x| x == inner)
                {
                    snake_targets.push(inner.to_string());
                }
                from = s + end_off + 1;
            } else {
                break;
            }
        }
    }

    ParsedScopeTargets { spec_symbols, snake_targets, bullet_count, clause_total }
}

fn cov_named_test_function_names(scope: &str, path: &str) -> Vec<String> {
    let path_stem =
        std::path::Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let bytes = scope.as_bytes();
    let mut names: Vec<String> = Vec::new();
    let mut i = 0usize;

    while i + 5 <= bytes.len() {
        if &bytes[i..i + 5] != b"test_" {
            i += 1;
            continue;
        }

        let start = i;
        i += 5;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }

        let name = &scope[start..i];
        // Ignore wildcard notation such as `test_*` and the test file name.
        let rest = &scope[i..];
        let is_path_part = rest.starts_with(".py") || rest.starts_with('/');
        if name.len() > 5
            && !is_path_part
            && name != path_stem
            && !names.iter().any(|existing| existing == name)
        {
            names.push(name.to_string());
        }
    }

    names
}

fn cov_named_test_function_count(scope: &str, path: &str) -> usize {
    cov_named_test_function_names(scope, path).len()
}

// Extract module-level pytest test functions. Nested functions are not
// collected as independent pytest tests.
fn cov_declared_test_function_names(content: &str) -> Vec<String> {
    let mut names = Vec::new();

    for raw in content.lines() {
        let trimmed = raw.trim_start();

        if raw.len() != trimmed.len() {
            continue;
        }

        let signature = trimmed
            .strip_prefix("async def ")
            .or_else(|| trimmed.strip_prefix("def "));

        let Some(signature) = signature else {
            continue;
        };

        let name: String = signature
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();

        if name.starts_with("test_")
            && name.len() > 5
            && signature[name.len()..].trim_start().starts_with('(')
            && !names.iter().any(|existing| existing == &name)
        {
            names.push(name);
        }
    }

    names
}

// Exact-suite intent must come from the original objective, not the
// reduced scope used for extracting required function names.
fn cov_requires_exact_test_suite(objective: &str) -> bool {
    let mut exact = false;
    for line in objective.to_ascii_lowercase().lines() {
        let about_suite = ["tests", "test function", "test suite", "additional test"]
            .iter()
            .any(|p| line.contains(p));
        if !about_suite {
            continue;
        }
        if line.contains("at least") || line.contains("minimum of") {
            return false;
        }
        exact |= ["exactly", "no additional test", "only these test", "exact test suite"]
            .iter()
            .any(|p| line.contains(p));
    }
    exact
}

fn required_test_floor(
    scope_l: &str,
    path: &str,
    bullet_count: usize,
    clause_total: usize,
    target_count: usize,
) -> usize {
    let explicit_floor = cov_explicit_test_floor(scope_l);
    let enumerated_floor = if bullet_count >= 4 && clause_total >= 12 {
        let strict_per_behavior = scope_l.contains("one test per")
            || scope_l.contains("separate test")
            || scope_l.contains("per behavior")
            || scope_l.contains("every branch");
        if strict_per_behavior {
            (clause_total * 3) / 4
        } else {
            clause_total / 2
        }
    } else {
        0
    };
    let is_unit_suite = scope_l.contains("unit test")
        || scope_l.contains("test suite")
        || scope_l.contains("comprehensive test");
    let wants_minimal =
        scope_l.contains("smoke") || scope_l.contains("minimal") || scope_l.contains("quick check");
    let symbol_floor = if explicit_floor == 0
        && enumerated_floor == 0
        && is_unit_suite
        && !wants_minimal
        && target_count >= 6
    {
        (target_count * 5).min(75)
    } else {
        0
    };
    let named_test_floor = cov_named_test_function_count(scope_l, path);

    // An explicitly enumerated set of test functions defines the requested
    // suite size. Do not inflate it using inferred clause/symbol heuristics.
    // A separate numeric minimum remains authoritative.
    if named_test_floor > 0 {
        return explicit_floor.max(named_test_floor);
    }

    explicit_floor.max(enumerated_floor).max(symbol_floor)
}

pub(crate) fn python_test_coverage_defects(
    objective: &str,
    path: &str,
    content: &str,
) -> Vec<String> {
    let mut defects = Vec::new();
    if !is_python_test_file(path) {
        return defects;
    }
    let scope = cov_requirement_scope(objective);
    let scope_l = scope.to_ascii_lowercase();
    if scope_l.contains("failing test") || scope_l.contains("xfail") {
        return defects;
    }

    let parsed = parse_python_test_imports_and_body(content);
    let dead_imports: Vec<String> = parsed
        .imported_project_syms
        .into_iter()
        .filter(|sym| !cov_has_word(&parsed.body_code, sym))
        .collect();
    if !dead_imports.is_empty() {
        defects.push(format!(
            concat!(
                "imported project symbol(s) never exercised in any test or ",
                "helper: {}; write unit tests exercising each one"
            ),
            dead_imports.join(", ")
        ));
    }

    let targets = parse_coverage_scope_targets(&scope, path);
    let target_count = targets.spec_symbols.len()
        + targets
            .snake_targets
            .iter()
            .filter(|st| !targets.spec_symbols.iter().any(|x| x == *st))
            .count();
    let missing_spec: Vec<String> = targets
        .spec_symbols
        .into_iter()
        .filter(|sym| !cov_has_word(&parsed.body_code, sym))
        .collect();
    if !missing_spec.is_empty() {
        defects.push(format!(
            concat!(
                "required symbol(s) named in the specification are never ",
                "exercised in tests: {}"
            ),
            missing_spec.join(", ")
        ));
    }

    let required_floor = required_test_floor(
        &scope_l,
        path,
        targets.bullet_count,
        targets.clause_total,
        target_count,
    );
    let required_test_names = cov_named_test_function_names(&scope_l, path);
    if !required_test_names.is_empty() {
        let actual_test_names = cov_declared_test_function_names(content);

        for required in &required_test_names {
            if !actual_test_names.iter().any(|actual| actual == required) {
                defects.push(format!(
                    "required pytest function `{}` is missing from the generated test file",
                    required
                ));
            }
        }

        if cov_requires_exact_test_suite(objective) {
            for actual in &actual_test_names {
                if !required_test_names.iter().any(|required| required == actual) {
                    defects.push(format!(
                        "unexpected pytest function `{}`: the specification requires an exact test suite",
                        actual
                    ));
                }
            }
        }
    }

    let skip_pytest_floor =
        allows_plain_assert_python_script(objective) && !content.contains("def test_");
    if required_floor > 0 && !skip_pytest_floor {
        let actual = cov_count_real_tests(content);
        if actual < required_floor {
            defects.push(format!(
                concat!(
                    "only {} real `def test_*` function(s) written, but ",
                    "the specification requires at least {}; write ",
                    "focused tests for every behavior, invariant, ",
                    "edge case, and error branch (one per `def test_*`)"
                ),
                actual, required_floor
            ));
        }
    }

    defects
}

struct ParsedReferenceHelpers {
    ref_names: Vec<String>,
    ref_bodies: Vec<(String, String)>,
    trivial_refs: Vec<String>,
}

fn extract_def_signature_and_body(
    lines: &[&str],
    idx: usize,
    rest: &str,
    def_indent: usize,
) -> (Vec<String>, Vec<String>, usize) {
    let mut sig_end = idx;
    let mut pdepth: i32 = rest.matches('(').count() as i32 - rest.matches(')').count() as i32;
    let mut sig_buf = rest.to_string();
    while pdepth > 0 && sig_end + 1 < lines.len() {
        sig_end += 1;
        let sl = lines[sig_end];
        sig_buf.push(' ');
        sig_buf.push_str(sl.trim());
        pdepth += sl.matches('(').count() as i32 - sl.matches(')').count() as i32;
    }
    let params: Vec<String> = sig_buf
        .split('(')
        .nth(1)
        .and_then(|s| s.split(')').next())
        .unwrap_or("")
        .split(',')
        .filter_map(|p| {
            let p = p
                .split('=')
                .next()
                .unwrap_or("")
                .split(':')
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches('*')
                .trim();
            if p.is_empty() || p == "self" || p == "cls" {
                None
            } else {
                Some(p.to_string())
            }
        })
        .collect();

    let mut body_lines: Vec<String> = Vec::new();
    if let Some(inline) = sig_buf.find('(').and_then(|o| {
        let mut depth = 0usize;
        for (off, ch) in sig_buf[o..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let ap = &sig_buf[o + off + 1..];
                        let (_, t) = ap.split_once(':')?;
                        let ts = t.trim();
                        let ok = !ts.is_empty() && !ts.starts_with('#');
                        return ok.then(|| ts.to_string());
                    }
                }
                _ => {}
            }
        }
        None
    }) {
        body_lines.push(inline);
    }

    let mut in_docstring: Option<&str> = None;
    let mut k = sig_end + 1;
    while k < lines.len() {
        let b = lines[k];
        let bt = b.trim();
        if !bt.is_empty() && (b.len() - b.trim_start().len()) <= def_indent {
            break;
        }
        if let Some(q) = in_docstring {
            if bt.contains(q) {
                in_docstring = None;
            }
            k += 1;
            continue;
        }
        if bt.starts_with("\"\"\"") || bt.starts_with("'''") {
            let q = if bt.starts_with("\"\"\"") { "\"\"\"" } else { "'''" };
            let rest_doc = &bt[3..];
            if !rest_doc.contains(q) {
                in_docstring = Some(q);
            }
            k += 1;
            continue;
        }
        if !bt.is_empty() && !bt.starts_with('#') {
            body_lines.push(bt.to_string());
        }
        k += 1;
    }

    (params, body_lines, k)
}

fn is_trivial_ref_helper(params: &[String], body_lines: &[String], body_joined: &str) -> bool {
    let math_body = [
        "torch.manual_seed",
        "torch.cuda.manual_seed",
        "torch.no_grad",
        "torch.inference_mode",
        "torch.enable_grad",
        "torch.set_grad_enabled",
        "torch.device",
        "torch.dtype",
        "torch.float",
        "torch.bfloat16",
        "torch.int",
        "torch.long",
        "torch.bool",
        "torch.Tensor",
        "torch.Size",
        "torch.nn.",
    ]
    .iter()
    .fold(body_joined.to_string(), |acc, b| acc.replace(b, ""));
    let has_math_or_weights = [
        ".weight",
        ".bias",
        "@",
        "torch.",
        "F.",
        "nn.functional.",
        "math.",
        "np.",
        "numpy.",
        "matmul",
        "bmm",
        "einsum",
        "for ",
        "range(",
        "sum(",
        ".rsqrt",
        ".softmax",
        ".silu",
        ".gelu",
        ".sigmoid",
        ".tanh",
        ".mean(",
        ".sum(",
        ".pow(",
        ".sqrt(",
        " + ",
        " - ",
        " * ",
        " / ",
        "_ref",
    ]
    .iter()
    .any(|tok| math_body.contains(tok));
    let calls_param_directly = params.iter().any(|p| {
        body_joined.contains(&format!("{}(", p)) || body_joined.contains(&format!("{}.forward(", p))
    });
    let calls_local_inst = body_lines.iter().any(|l| {
        let Some((lhs, rhs)) = l.split_once('=') else {
            return false;
        };
        let lhs = lhs.trim();
        let rhs = rhs.trim();
        if lhs.is_empty()
            || !lhs.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            || rhs.starts_with('=')
        {
            return false;
        }
        let callee = rhs.split('(').next().unwrap_or("").trim();
        let cls = callee.rsplit('.').next().unwrap_or(callee);
        let is_cls =
            cls.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && rhs.contains('(');
        is_cls
            && (body_joined.contains(&format!("{lhs}("))
                || body_joined.contains(&format!("{lhs}.forward(")))
    });
    (!has_math_or_weights && body_lines.len() <= 5)
        || ((calls_param_directly || calls_local_inst) && !has_math_or_weights)
}

fn collect_reference_helpers(lines: &[&str]) -> ParsedReferenceHelpers {
    let mut ref_names: Vec<String> = Vec::new();
    let mut ref_bodies: Vec<(String, String)> = Vec::new();
    let mut trivial_refs: Vec<String> = Vec::new();
    let mut idx = 0usize;

    while idx < lines.len() {
        let raw = lines[idx];
        let ts = raw.trim_start();
        let after = ts.strip_prefix("def ").or_else(|| ts.strip_prefix("async def "));
        if let Some(rest) = after {
            let name = rest.split('(').next().unwrap_or("").trim();
            if name.starts_with("_ref") || name.starts_with("_reference") {
                let def_indent = raw.len() - ts.len();
                let (params, body_lines, next_idx) =
                    extract_def_signature_and_body(lines, idx, rest, def_indent);
                let body_joined = body_lines.join("\n");
                if is_trivial_ref_helper(&params, &body_lines, &body_joined) {
                    if !trivial_refs.iter().any(|n| n == name) {
                        trivial_refs.push(name.to_string());
                    }
                } else if !ref_names.iter().any(|n| n == name) {
                    ref_names.push(name.to_string());
                    ref_bodies.push((name.to_string(), body_joined));
                }
                idx = next_idx;
                continue;
            }
        }
        idx += 1;
    }

    ParsedReferenceHelpers { ref_names, ref_bodies, trivial_refs }
}

fn calls_python_ident(hay: &str, ident: &str) -> bool {
    let bytes = hay.as_bytes();
    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    hay.match_indices(ident).any(|(pos, _)| {
        let left_ok = pos == 0 || !is_id(bytes[pos - 1]);
        let end = pos + ident.len();
        let right_ok = end == bytes.len() || !is_id(bytes[end]);
        left_ok && right_ok
    })
}

fn count_test_ref_usage(
    lines: &[&str],
    ref_names: &[String],
    ref_bodies: &[(String, String)],
) -> (usize, Vec<String>) {
    let mut tests_using_ref = 0usize;
    let mut reachable_refs: Vec<String> = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let raw = lines[i];
        let ts = raw.trim_start();
        if ts.starts_with("def test_") || ts.starts_with("async def test_") {
            let def_indent = raw.len() - ts.len();
            let mut body = String::new();
            let mut j = i + 1;
            while j < lines.len() {
                let b = lines[j];
                let bt = b.trim();
                if !bt.is_empty() && (b.len() - b.trim_start().len()) <= def_indent {
                    break;
                }
                body.push_str(b);
                body.push('\n');
                j += 1;
            }
            let mut used = false;
            for r in ref_names {
                if calls_python_ident(&body, r) {
                    used = true;
                    if !reachable_refs.iter().any(|x| x == r) {
                        reachable_refs.push(r.clone());
                    }
                }
            }
            if used {
                tests_using_ref += 1;
            }
            i = j;
        } else {
            i += 1;
        }
    }

    loop {
        let mut changed = false;
        for (caller, rbody) in ref_bodies {
            if !reachable_refs.iter().any(|x| x == caller) {
                continue;
            }
            for r in ref_names {
                if !reachable_refs.iter().any(|x| x == r) && calls_python_ident(rbody, r) {
                    reachable_refs.push(r.clone());
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    (tests_using_ref, reachable_refs)
}

fn find_adhoc_mock_stub_line(lines: &[&str]) -> Option<usize> {
    for (ln_idx, raw_line) in lines.iter().enumerate() {
        let lt = raw_line.trim();
        if lt.starts_with('#') {
            continue;
        }
        if lt.contains("type(")
            && lt.contains("(),")
            && (lt.contains("lambda ") || lt.contains("torch.randn"))
        {
            return Some(ln_idx + 1);
        }
    }
    None
}

/// Deterministic test-methodology check when an objective explicitly requests
/// independent reference implementations (e.g. `_ref_*` helpers using explicit
/// loops/matmul) for Python test files. Rejects missing or dead `_ref_*` helpers
/// so a single ` @ ` or `.zero_()` weight tautology cannot masquerade as
/// numerical verification.
pub(crate) fn python_test_reference_defects(
    objective: &str,
    path: &str,
    content: &str,
) -> Vec<String> {
    let mut defects = Vec::new();
    if !is_python_test_file(path) {
        return defects;
    }
    let obj_l = objective.to_ascii_lowercase();
    if !(obj_l.contains("reference implementation")
        || obj_l.contains("independent reference")
        || obj_l.contains("explicit loops"))
    {
        return defects;
    }

    let lines: Vec<&str> = content.lines().collect();
    let parsed = collect_reference_helpers(&lines);

    if !parsed.trivial_refs.is_empty() {
        defects.push(format!(
            "reference helper(s) {} appear to be trivial pass-through wrappers calling the module under test (`return module(...)`) rather than independent reference math; rewrite `_ref_*` helpers using explicit loops/matmul/indexing over `.weight`/`.bias` parameters",
            parsed.trivial_refs.join(", ")
        ));
        return defects;
    }

    if parsed.ref_names.len() < 2 {
        defects.push(format!(
            "objective requires independent reference implementations (`_ref_*` helpers re-derived with explicit loops/matmul using each module's actual weights), found {}; write genuine `_ref_*` helpers for math-bearing components and avoid `.zero_()` weight tautologies",
            parsed.ref_names.len()
        ));
        return defects;
    }

    let (tests_using_ref, reachable_refs) =
        count_test_ref_usage(&lines, &parsed.ref_names, &parsed.ref_bodies);
    if tests_using_ref < 2 {
        defects.push(format!(
            "found `{}` helper(s) ({}) but only {} `def test_*` function(s) invoke them; cross-check non-zero seeded module outputs against `_ref_*` outputs across math components",
            parsed.ref_names.len(),
            parsed.ref_names.join(", "),
            tests_using_ref
        ));
    }
    let unused_refs: Vec<String> = parsed
        .ref_names
        .iter()
        .filter(|r| !reachable_refs.iter().any(|x| x == *r))
        .cloned()
        .collect();
    if !unused_refs.is_empty() {
        defects.push(format!(
            "reference helper(s) {} are defined but never called by any `def test_*`; invoke them to verify seeded module outputs or remove dead stubs",
            unused_refs.join(", ")
        ));
    }

    if let Some(line_no) = find_adhoc_mock_stub_line(&lines) {
        defects.push(format!(
            "line {} constructs an ad-hoc `type(..., (), ...)` mock stub with `lambda`/`torch.randn`; instantiate the real model class (e.g. `GLM53FlashFromScratch(ModelConfig(...))`) with `.eval()` and `torch.no_grad()` instead",
            line_no
        ));
    }

    defects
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
const TOOL_NAMES: &[&str] = &[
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

#[cfg(test)]
mod reference_implementation_tests {
    use super::python_test_reference_defects;

    const OBJ: &str = "Write pytest unit tests with independent reference implementations (_ref_*) using explicit loops/matmul.";

    #[test]
    fn rejects_trivial_passthrough_ref_helpers() {
        let bad = r#"import pytest

def _ref_attn(hidden_states, module):
    return module(hidden_states)

def _ref_mlp(x, layer):
    return layer.forward(x)

def test_attn():
    assert _ref_attn(None, None) is None

def test_mlp():
    assert _ref_mlp(None, None) is None
"#;
        let d = python_test_reference_defects(OBJ, "tests/test_vision_unit.py", bad);
        assert!(d.iter().any(|m| m.contains("trivial pass-through")), "{d:?}");
    }

    #[test]
    fn accepts_genuine_weight_based_ref_helpers() {
        let good = r#"import torch

def _ref_linear(x, layer):
    out = x @ layer.weight.t()
    if layer.bias is not None:
        out = out + layer.bias
    return out

def _ref_rmsnorm(x, norm):
    rms = torch.rsqrt(x.pow(2).mean(-1, keepdim=True) + norm.eps)
    return x * rms * norm.weight

def test_linear():
    assert _ref_linear is not None

def test_rmsnorm():
    assert _ref_rmsnorm is not None
"#;
        let d = python_test_reference_defects(OBJ, "tests/test_vision_unit.py", good);
        assert!(d.is_empty(), "unexpected defects: {:?}", d);
    }

    #[test]
    fn rejects_multiline_sig_passthrough_ref() {
        let bad = concat!(
            "import torch\n",
            "def _ref_x(\n",
            "    x: torch.Tensor,\n",
            "    layer,\n",
            ") -> torch.Tensor:\n",
            "    return layer(x)\n",
            "def _ref_y(x, m): return m(x)\n",
            "def test_a(): assert _ref_x is not None\n",
            "def test_b(): assert _ref_y is not None\n",
        );
        let d = python_test_reference_defects(OBJ, "tests/test_t.py", bad);
        assert!(d.iter().any(|x| x.contains("trivial pass-through")), "{d:?}");
    }

    #[test]
    fn rejects_seeded_local_class_wrapper_with_no_grad() {
        let bad = concat!(
            "import torch\n",
            "def _ref_linear(x, m):\n",
            "    return x @ m.weight.t()\n",
            "def _ref_vision(cfg, images):\n",
            "    torch.manual_seed(42)\n",
            "    enc = MiniGLMVisionEncoder(cfg, 16)\n",
            "    with torch.no_grad():\n",
            "        return enc(images)\n",
            "def test_a(): assert _ref_linear is not None\n",
            "def test_b(): assert _ref_vision is not None\n",
        );
        let d = python_test_reference_defects(OBJ, "tests/test_v.py", bad);
        assert!(d.iter().any(|x| x.contains("_ref_vision")), "{d:?}");
    }

    #[test]
    fn rejects_unused_ref_helper_when_two_tests_use_others() {
        let bad = concat!(
            "import torch\n",
            "def _ref_a(x, m): return x @ m.weight.t()\n",
            "def _ref_b(x, m): return x + m.bias\n",
            "def _ref_unused(x, m): return x @ m.weight.t()\n",
            "def test_a(): assert _ref_a is not None\n",
            "def test_b(): assert _ref_b is not None\n",
        );
        let d = python_test_reference_defects(OBJ, "tests/test_v.py", bad);
        assert!(d.iter().any(|x| x.contains("_ref_unused") && x.contains("never called")), "{d:?}");
    }
}

#[cfg(test)]
mod test_coverage_floor_tests {
    use super::python_conformance_defects;

    #[test]
    fn rejects_dead_imports_and_shallow_test_count() {
        let obj = concat!(
            "Write tests/test_vision_unit.py with over 20 unit tests ",
            "with one test per behavior:\n",
            "- AlphaConfig (defaults, custom, validate error, repr)\n",
            "- BetaLayer (shape, math, dtype)\n",
            "- GammaHead (causal, grad, error)\n",
            "- DeltaBlock (forward, residual, norm)\n",
        );
        let shallow = concat!(
            "import pytest\n",
            "from pkg.vision import AlphaConfig, BetaLayer, GammaHead\n\n",
            "def test_alpha():\n",
            "    cfg = AlphaConfig()\n",
            "    assert cfg is not None\n",
        );
        let d = python_conformance_defects(obj, "tests/test_vision_unit.py", shallow);
        assert!(d.iter().any(|x| x.contains("BetaLayer")), "{d:?}");
        assert!(d.iter().any(|x| x.contains("DeltaBlock")), "{d:?}");
        assert!(d.iter().any(|x| x.contains("at least 21")), "{d:?}");
    }

    #[test]
    fn lineage_context_does_not_leak_phantom_test_floors() {
        let obj = concat!(
            "Write tests/test_ok.py verifying BetaModel.\n",
            "ASSIGNED ROLE: CodeAnalyzer\n",
            "LINEAGE CONTEXT:\n",
            "Requires over 99 unit tests and UnknownType in other file.\n",
        );
        let ok = concat!(
            "from pkg import BetaModel\n\n",
            "def test_beta():\n",
            "    assert BetaModel is not None\n",
        );
        let d = python_conformance_defects(obj, "tests/test_ok.py", ok);
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn slash_bullets_and_snake_targets_enforce_symbol_floor() {
        let obj = concat!(
            "Write unit tests in tests/test_v.py for:\n",
            "- AlphaEncoder / AlphaConfig\n",
            "- BetaPatch / DirectBetaPatch\n",
            "- GammaBlock\n",
            "- DeltaProj\n",
            "- helper_fn_a\n",
            "- helper_fn_b\n",
        );
        let code = concat!(
            "from pkg import AlphaEncoder, GammaBlock\n",
            "def test_one():\n",
            "    assert AlphaEncoder is not None and GammaBlock is not None\n",
            "    assert helper_fn_a() and helper_fn_b()\n",
        );
        let d = python_conformance_defects(obj, "tests/test_v.py", code);
        assert!(d.iter().any(|x| x.contains("AlphaConfig")), "{d:?}");
        assert!(d.iter().any(|x| x.contains("DirectBetaPatch")), "{d:?}");
        assert!(d.iter().any(|x| x.contains("at least 40")), "{d:?}");
    }

    #[test]
    fn multiline_docstring_pass_not_counted_as_real_test() {
        let s = concat!(
            "def test_stub():\n",
            "    \"\"\"line 1\n",
            "    line 2\"\"\"\n",
            "    pass\n",
            "def test_real():\n",
            "    assert 1 == 1\n",
        );
        assert_eq!(super::cov_count_real_tests(s), 1);
    }

    #[test]
    fn tautology_detector_catches_or_true_and_allows_strings() {
        let bad = concat!(
            "def test_bad():\n",
            "    assert (x == 1).all() or True\n",
            "def test_flip():\n",
            "    assert True or (x == 2)\n",
        );
        let d = super::python_test_tautology_defects("tests/test_t.py", bad);
        assert_eq!(d.len(), 2, "{d:?}");
        let ok = concat!(
            "def test_ok():\n",
            "    assert val is True\n",
            "    assert msg == \"a or True\"\n",
        );
        assert!(super::python_test_tautology_defects("tests/test_t.py", ok).is_empty());
    }

    #[test]
    fn detects_dead_ternary_and_partial_shape0_only() {
        let bad = concat!(
            "def test_a():\n",
            "    x = fn(1) if False else fn(2)\n",
            "    assert out.shape[0] == 1\n",
        );
        let d = super::python_test_tautology_defects("tests/test_t.py", bad);
        assert_eq!(d.len(), 2, "{d:?}");
        let ok = concat!(
            "def test_ok():\n",
            "    assert msg == \"if False else\"\n",
            "    assert out.shape == (1, 4)\n",
            "    assert out.shape[0] == 1\n",
        );
        assert!(super::python_test_tautology_defects("tests/test_t.py", ok).is_empty());
    }

    #[test]
    fn comma_separated_symbol_list_enforces_symbol_floor() {
        let obj = concat!(
            "Create tests/test_v.py containing independent unit tests ",
            "for: AlphaEncoder, AlphaConfig, BetaEncoder, ",
            "DirectBetaEncoder, GammaEmbed, DeltaMerger, EpsilonBlock, ",
            "ZetaProj, EtaModel, ThetaModel, IotaIds, helper_one, ",
            "and helper_two.",
        );
        let code = concat!(
            "from pkg import AlphaEncoder, AlphaConfig\n",
            "def test_one():\n",
            "    assert AlphaEncoder is not None\n",
            "    assert AlphaConfig is not None\n",
        );
        let d = python_conformance_defects(obj, "tests/test_v.py", code);
        assert!(d.iter().any(|x| x.contains("at least 65")), "{d:?}");
        assert!(d.iter().any(|x| x.contains("helper_two")), "{d:?}");
    }
}


#[cfg(test)]
mod named_test_floor_regression_tests {
    use super::required_test_floor;

    #[test]
    fn explicitly_named_tests_override_inferred_clause_floor() {
        let scope = concat!(
            "Required test functions:\n",
            "- test_prepare_input_ids_layout\n",
            "- test_embed_rejects_batch_mismatch\n",
            "- test_embed_rejects_wrong_placeholder_count\n",
            "- test_vocab_too_small_rejected\n",
            "- test_embed_replaces_only_placeholders\n",
        );

        let floor = required_test_floor(
            &scope.to_ascii_lowercase(),
            "tests/test_vision_embed_errors.py",
            4,
            50,
            20,
        );

        assert_eq!(floor, 5);
    }

    #[test]
    fn inferred_clause_floor_remains_when_tests_are_not_named() {
        let scope = "comprehensive test suite";
        let floor = required_test_floor(scope, "tests/test_example.py", 4, 50, 20);

        assert_eq!(floor, 25);
    }

    #[test]
    fn explicit_numeric_floor_is_preserved_with_named_tests() {
        let scope = concat!(
            "At least 40 tests are required.\n",
            "Required test functions:\n",
            "- test_first_behavior\n",
            "- test_second_behavior\n",
            "- test_third_behavior\n",
            "- test_fourth_behavior\n",
            "- test_fifth_behavior\n",
        );

        let floor = required_test_floor(
            &scope.to_ascii_lowercase(),
            "tests/test_example.py",
            4,
            50,
            20,
        );

        assert_eq!(floor, 40);
    }
}

#[cfg(test)]
mod exact_suite_tests {
    use super::cov_requires_exact_test_suite as exact;

    #[test]
    fn unrelated_phrases_do_not_change_exactness() {
        assert!(exact("Write exactly five pytest test functions.\nvocab_size must be at least 263"));
        assert!(!exact("Test 3: raises \"exactly one placeholder per visual token\""));
        assert!(!exact("Write at least 5 tests, exactly as described."));
    }
}
