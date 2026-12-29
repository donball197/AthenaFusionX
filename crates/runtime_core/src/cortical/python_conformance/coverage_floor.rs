use super::{allows_plain_assert_python_script, is_python_test_file, TOOL_NAMES};

pub(super) fn cov_requirement_scope(objective: &str) -> String {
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

#[cfg(test)]
mod test_coverage_floor_tests {
    use super::super::python_conformance_defects;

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
        let d = super::super::python_test_tautology_defects("tests/test_t.py", bad);
        assert_eq!(d.len(), 2, "{d:?}");
        let ok = concat!(
            "def test_ok():\n",
            "    assert val is True\n",
            "    assert msg == \"a or True\"\n",
        );
        assert!(super::super::python_test_tautology_defects("tests/test_t.py", ok).is_empty());
    }

    #[test]
    fn detects_dead_ternary_and_partial_shape0_only() {
        let bad = concat!(
            "def test_a():\n",
            "    x = fn(1) if False else fn(2)\n",
            "    assert out.shape[0] == 1\n",
        );
        let d = super::super::python_test_tautology_defects("tests/test_t.py", bad);
        assert_eq!(d.len(), 2, "{d:?}");
        let ok = concat!(
            "def test_ok():\n",
            "    assert msg == \"if False else\"\n",
            "    assert out.shape == (1, 4)\n",
            "    assert out.shape[0] == 1\n",
        );
        assert!(super::super::python_test_tautology_defects("tests/test_t.py", ok).is_empty());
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
