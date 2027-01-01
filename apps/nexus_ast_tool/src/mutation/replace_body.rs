use super::types_and_spans::{MutationError, MutationResult, MutationStrategy};
use crate::polyglot::SupportedLanguage;
use crate::polyglot_diff::PolyglotDiffEngine;
use tree_sitter::{Parser, QueryCursor};

pub struct ReplaceFunctionBody;

fn find_rust_function_body(source: &str, symbol: &str) -> MutationResult<(usize, usize)> {
    let language = SupportedLanguage::Rust.tree_sitter_language();

    let mut parser = Parser::new();
    parser.set_language(&language).map_err(|e| {
        MutationError::InvalidPayload(format!("Tree-sitter Rust parser unavailable: {e}"))
    })?;

    let tree = parser.parse(source, None).ok_or_else(|| {
        MutationError::InvalidPayload("Tree-sitter failed to produce a Rust parse tree".into())
    })?;

    if tree.root_node().has_error() {
        return Err(MutationError::InvalidPayload(
            "Source does not parse cleanly with Tree-sitter Rust".into(),
        ));
    }

    let query =
        crate::query_cache::cached(&language, "rust", "(function_item name: (identifier) @name)")
            .map_err(|e| {
            MutationError::InvalidPayload(format!("Tree-sitter Rust function query failed: {e}"))
        })?;

    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(&query, tree.root_node(), source.as_bytes());

    let name_capture =
        query.capture_names().iter().position(|name| *name == "name").ok_or_else(|| {
            MutationError::InvalidPayload(
                "Tree-sitter Rust function query has no name capture".into(),
            )
        })?;

    let mut matches_found = 0usize;
    let mut body_range = None;

    for query_match in &mut matches {
        for capture in query_match.captures {
            if capture.index as usize != name_capture {
                continue;
            }

            let Ok(name) = capture.node.utf8_text(source.as_bytes()) else {
                continue;
            };

            if name != symbol {
                continue;
            }

            let function_node = capture.node.parent().ok_or_else(|| {
                MutationError::InvalidPayload(format!(
                    "Tree-sitter could not resolve function node for `{symbol}`"
                ))
            })?;

            let body = function_node.child_by_field_name("body").ok_or_else(|| {
                MutationError::InvalidPayload(format!(
                    "Rust function `{symbol}` has no Tree-sitter body node"
                ))
            })?;

            matches_found += 1;
            body_range = Some(body.byte_range());
        }
    }

    match matches_found {
        0 => Err(MutationError::SymbolNotFound { symbol: symbol.to_string() }),
        1 => {
            let range = body_range.expect("body range must exist for one match");
            Ok((range.start, range.end))
        }
        _ => Err(MutationError::InvalidPayload(format!(
            "Rust symbol `{symbol}` is ambiguous: \
             Tree-sitter found {matches_found} functions with that name"
        ))),
    }
}

/// If `payload` is a complete Python function (`def name(...):` + body),
/// return only the body lines (dedented). Otherwise return the payload as-is.
/// Mirrors extract_tree_sitter_payload_body for Rust so a full `def` is not
/// re-nested inside the target function.
fn extract_python_payload_body(payload: &str) -> String {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return payload.to_string();
    }
    let language = SupportedLanguage::Python.tree_sitter_language();
    let mut parser = Parser::new();
    if parser.set_language(&language).is_err() {
        return payload.to_string();
    }
    let Some(tree) = parser.parse(trimmed, None) else {
        return payload.to_string();
    };
    if tree.root_node().has_error() {
        return payload.to_string();
    }
    let Ok(query) = crate::query_cache::cached(
        &language,
        "python",
        "(function_definition body: (block) @body)",
    ) else {
        return payload.to_string();
    };
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(&query, tree.root_node(), trimmed.as_bytes());
    let Some(body_node) = matches.next().and_then(|m| m.captures.first()).map(|c| c.node) else {
        return payload.to_string();
    };

    let mut start = body_node.start_byte();
    let end = body_node.end_byte();
    if let Some(nl) = trimmed[..start].rfind('\n') {
        let line_start = nl + 1;
        if trimmed[line_start..start].chars().all(|c| c == ' ' || c == '\t') {
            start = line_start;
        }
    }
    let body_lines: Vec<&str> = trimmed[start..end].lines().collect();
    if body_lines.iter().all(|l| l.trim().is_empty()) {
        return "pass".to_string();
    }
    let min_indent = body_lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.chars().take_while(|c| c.is_whitespace()).count())
        .min()
        .unwrap_or(0);

    body_lines
        .iter()
        .map(|l| {
            if l.trim().is_empty() {
                String::new()
            } else {
                l.chars().skip(min_indent).collect::<String>()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_tree_sitter_payload_body(payload: &str) -> MutationResult<String> {
    if payload.trim().is_empty() {
        return Err(MutationError::InvalidPayload("Payload cannot be empty".into()));
    }

    let language = SupportedLanguage::Rust.tree_sitter_language();

    let mut parser = Parser::new();
    parser.set_language(&language).map_err(|e| {
        MutationError::InvalidPayload(format!("Tree-sitter Rust parser unavailable: {e}"))
    })?;

    // A complete function payload is accepted directly.
    let trimmed = payload.trim();
    let source_for_parse = if trimmed.contains("fn ") {
        trimmed.to_string()
    } else {
        // Statement/body payload: parse it as the body of a synthetic
        // function. This makes Tree-sitter perform the syntax validation.
        format!("fn __nexus_mutation_target() {{\n{}\n}}", trimmed)
    };

    let tree = parser.parse(&source_for_parse, None).ok_or_else(|| {
        MutationError::InvalidPayload("Tree-sitter failed to parse mutation payload".into())
    })?;

    if tree.root_node().has_error() {
        return Err(MutationError::InvalidPayload(
            "Mutation payload does not parse cleanly with Tree-sitter Rust".into(),
        ));
    }

    let query =
        crate::query_cache::cached(&language, "rust", "(function_item body: (block) @body)")
            .map_err(|e| {
                MutationError::InvalidPayload(format!("Tree-sitter Rust payload query failed: {e}"))
            })?;

    let mut cursor = QueryCursor::new();

    let body_node = cursor
        .matches(&query, tree.root_node(), source_for_parse.as_bytes())
        .flat_map(|m| m.captures)
        .find_map(|capture| {
            let capture_name = query.capture_names()[capture.index as usize];

            if capture_name == "body" {
                Some(capture.node)
            } else {
                None
            }
        })
        .ok_or_else(|| {
            MutationError::InvalidPayload(
                "Tree-sitter could not locate a Rust function body in payload".into(),
            )
        })?;

    let start = body_node.start_byte();
    let end = body_node.end_byte();

    if end <= start + 1 {
        return Err(MutationError::InvalidPayload(
            "Mutation payload contains an empty Rust function body".into(),
        ));
    }

    // Tree-sitter has already identified the block boundaries, so there
    // is no string search for the first/last brace.
    let inner_start = start + 1;
    let inner_end = end - 1;

    Ok(source_for_parse[inner_start..inner_end].trim().to_string())
}

fn replace_rust_function_body(
    source: &str,
    body_range: (usize, usize),
    payload_body: &str,
) -> MutationResult<String> {
    let (start, end) = body_range;

    if start >= end
        || end > source.len()
        || !source.is_char_boundary(start)
        || !source.is_char_boundary(end)
    {
        return Err(MutationError::InvalidPayload(
            "Tree-sitter returned an invalid Rust body byte range".into(),
        ));
    }

    let replacement = if payload_body.is_empty() {
        "{\n}".to_string()
    } else {
        let indented_body = payload_body
            .lines()
            .map(|line| if line.is_empty() { String::new() } else { format!("    {line}") })
            .collect::<Vec<_>>()
            .join("\n");

        format!("{{\n{}\n}}", indented_body)
    };

    let mut mutated = String::with_capacity(source.len() + replacement.len());

    mutated.push_str(&source[..start]);
    mutated.push_str(&replacement);
    mutated.push_str(&source[end..]);

    // The final mutation must itself be valid Rust according to the same
    // Tree-sitter parser used to locate the target.
    let language = SupportedLanguage::Rust;

    if !language.parses_cleanly(&mutated) {
        return Err(MutationError::InvalidPayload(
            "Tree-sitter rejected the mutated Rust source".into(),
        ));
    }

    Ok(mutated)
}

fn try_upsert_missing_python_function(source: &str, symbol: &str, payload: &str) -> Option<String> {
    let trimmed = payload.trim();
    if trimmed.is_empty() || !SupportedLanguage::Python.parses_cleanly(source) {
        return None;
    }
    let imports_symbol = source.lines().any(|line| {
        let t = line.trim_start();
        (t.starts_with("import ") || t.starts_with("from "))
            && t.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|tok| tok == symbol)
    });
    if imports_symbol {
        return None;
    }
    let ts_lang = SupportedLanguage::Python.tree_sitter_language();
    let mut parser = Parser::new();
    parser.set_language(&ts_lang).ok()?;
    let tree = parser.parse(trimmed, None)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let mut has_matching_fn = false;
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        let fn_node = if child.kind() == "function_definition" {
            Some(child)
        } else if child.kind() == "decorated_definition" {
            child.child_by_field_name("definition").filter(|d| d.kind() == "function_definition")
        } else {
            None
        };
        if let Some(fnode) = fn_node {
            if fnode.child_by_field_name("name").and_then(|n| n.utf8_text(trimmed.as_bytes()).ok())
                == Some(symbol)
            {
                has_matching_fn = true;
                break;
            }
        }
    }
    if !has_matching_fn {
        return None;
    }

    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let insert_before_idx = if !symbol.starts_with("test_") {
        lines.iter().position(|l| {
            l.starts_with("def test_")
                || l.starts_with("async def test_")
                || l.starts_with("if __name__")
        })
    } else {
        lines.iter().position(|l| l.starts_with("if __name__"))
    };

    let mutated = if let Some(mut idx) = insert_before_idx {
        while idx > 0 && lines[idx - 1].starts_with('@') {
            idx -= 1;
        }
        let byte_pos: usize = lines[..idx].iter().map(|l| l.len()).sum();
        let prefix = &source[..byte_pos];
        let suffix = &source[byte_pos..];
        let sep_before = if prefix.is_empty() || prefix.ends_with("\n\n") {
            ""
        } else if prefix.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        format!("{prefix}{sep_before}{trimmed}\n\n\n{suffix}")
    } else if source.trim().is_empty() {
        format!("{trimmed}\n")
    } else if source.ends_with("\n\n") {
        format!("{source}{trimmed}\n")
    } else if source.ends_with('\n') {
        format!("{source}\n{trimmed}\n")
    } else {
        format!("{source}\n\n{trimmed}\n")
    };

    if SupportedLanguage::Python.parses_cleanly(&mutated) {
        Some(mutated)
    } else {
        None
    }
}

/// When a Python `patch_function` payload is itself a complete function definition
/// (`def <symbol>(...): ...`), replace the target `function_definition` node in full
/// so signature/parameter/return-type edits are applied rather than discarded.
fn try_replace_python_full_function(source: &str, symbol: &str, payload: &str) -> Option<String> {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return None;
    }

    let ts_lang = SupportedLanguage::Python.tree_sitter_language();
    let mut parser = Parser::new();
    parser.set_language(&ts_lang).ok()?;

    // Verify payload parses cleanly as a single top-level Python function (optionally decorated).
    let payload_tree = parser.parse(trimmed, None)?;
    let payload_root = payload_tree.root_node();
    if payload_root.has_error() || payload_root.named_child_count() != 1 {
        return None;
    }
    let payload_child = payload_root.named_child(0)?;
    let (payload_fn_node, payload_has_decorators) = if payload_child.kind() == "function_definition"
    {
        (payload_child, false)
    } else if payload_child.kind() == "decorated_definition" {
        let inner = payload_child
            .child_by_field_name("definition")
            .filter(|d| d.kind() == "function_definition")?;
        (inner, true)
    } else {
        return None;
    };
    let payload_name = payload_fn_node
        .child_by_field_name("name")
        .and_then(|n| n.utf8_text(trimmed.as_bytes()).ok())?;
    if payload_name != symbol {
        return None;
    }

    // Locate the unique matching function in `source`.
    let src_tree = parser.parse(source, None)?;
    let src_root = src_tree.root_node();
    if src_root.has_error() {
        return None;
    }
    let query =
        crate::query_cache::cached(&ts_lang, "python", SupportedLanguage::Python.symbol_query())
            .ok()?;
    let name_idx = query.capture_names().iter().position(|n| *n == "name")?;

    let mut matches_nodes = Vec::new();
    let mut cursor = QueryCursor::new();
    for m in cursor.matches(&query, src_root, source.as_bytes()) {
        let Some(name_cap) = m.captures.iter().find(|c| c.index as usize == name_idx) else {
            continue;
        };
        if name_cap.node.utf8_text(source.as_bytes()).ok() != Some(symbol) {
            continue;
        }
        let Some(fn_node) = name_cap.node.parent().filter(|p| p.kind() == "function_definition")
        else {
            continue;
        };
        let target_node = if payload_has_decorators {
            fn_node.parent().filter(|p| p.kind() == "decorated_definition").unwrap_or(fn_node)
        } else {
            fn_node
        };
        matches_nodes.push(target_node.byte_range());
    }
    if matches_nodes.len() != 1 {
        return None;
    }
    let range = &matches_nodes[0];
    let mut replace_start = range.start;
    let line_start = source[..replace_start].rfind('\n').map_or(0, |nl| nl + 1);
    let target_indent = if source[line_start..replace_start].chars().all(|c| c == ' ' || c == '\t')
    {
        let ind = &source[line_start..replace_start];
        replace_start = line_start;
        ind
    } else {
        ""
    };

    // Re-indent the full definition relative to its first line so both top-level
    // and class-method definitions preserve nesting cleanly.
    let first_non_empty = trimmed.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let base_strip = first_non_empty.chars().take_while(|c| c.is_whitespace()).count();
    let reindented = trimmed
        .lines()
        .map(|line| {
            if line.trim().is_empty() {
                String::new()
            } else {
                let lead = line.chars().take_while(|c| c.is_whitespace()).count();
                let strip_n = lead.min(base_strip);
                let rest: String = line.chars().skip(strip_n).collect();
                format!("{target_indent}{rest}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    let mut mutated = String::with_capacity(source.len() + reindented.len());
    mutated.push_str(&source[..replace_start]);
    mutated.push_str(&reindented);
    mutated.push_str(&source[range.end..]);

    if SupportedLanguage::Python.parses_cleanly(&mutated) {
        Some(mutated)
    } else {
        None
    }
}

impl ReplaceFunctionBody {
    /// Validate a model body payload against the source language selected
    /// from the target path. The mutation engine, not the model, owns the
    /// language-specific boundary contract.
    pub fn validate_for_path(
        file_path: &std::path::Path,
        source: &str,
        symbol: &str,
        payload: &str,
    ) -> MutationResult<()> {
        if payload.trim().is_empty() {
            return Err(MutationError::InvalidPayload("Payload cannot be empty".into()));
        }

        let language = SupportedLanguage::from_path(file_path).ok_or_else(|| {
            MutationError::InvalidPayload(format!(
                "Unsupported source language: {}",
                file_path.display()
            ))
        })?;

        if language == SupportedLanguage::Python
            && try_replace_python_full_function(source, symbol, payload).is_some()
        {
            return Ok(());
        }

        let context =
            match PolyglotDiffEngine::analyze_source_with_language(language, source, symbol) {
                Ok(ctx) => ctx,
                Err(err) => {
                    if language == SupportedLanguage::Python
                        && try_upsert_missing_python_function(source, symbol, payload).is_some()
                    {
                        return Ok(());
                    }
                    return Err(MutationError::Other(err));
                }
            };

        let normalized = normalize_polyglot_payload(language, payload, &context.original_body);

        PolyglotDiffEngine::apply(&context, source, &normalized)
            .map(|_| ())
            .map_err(MutationError::Other)
    }

    /// Apply a body replacement through the language-neutral Tree-sitter
    /// diff engine. No alternate boundary detector is permitted here.
    pub fn apply_for_path(
        file_path: &std::path::Path,
        source: &str,
        symbol: &str,
        payload: &str,
    ) -> MutationResult<String> {
        if payload.trim().is_empty() {
            return Err(MutationError::InvalidPayload("Payload cannot be empty".into()));
        }

        let language = SupportedLanguage::from_path(file_path).ok_or_else(|| {
            MutationError::InvalidPayload(format!(
                "Unsupported source language: {}",
                file_path.display()
            ))
        })?;

        if language == SupportedLanguage::Python {
            if let Some(replaced) = try_replace_python_full_function(source, symbol, payload) {
                return Ok(replaced);
            }
        }

        let context =
            match PolyglotDiffEngine::analyze_source_with_language(language, source, symbol) {
                Ok(ctx) => ctx,
                Err(err) => {
                    if language == SupportedLanguage::Python {
                        if let Some(inserted) =
                            try_upsert_missing_python_function(source, symbol, payload)
                        {
                            return Ok(inserted);
                        }
                    }
                    return Err(MutationError::Other(err));
                }
            };

        // The payload may be either a bare body block (e.g. `a + b`) or a
        // complete function definition (e.g. `pub fn add(...) -> i32 { a + b }`).
        // Normalize both to the inner body content before applying
        // indentation, so a full function definition is not re-nested inside
        // the target function. This mirrors the legacy `apply` path, which
        // already calls `extract_tree_sitter_payload_body`. Non-Rust
        // languages pass through unchanged.
        let body_payload = match language {
            SupportedLanguage::Rust => extract_tree_sitter_payload_body(payload)?,
            SupportedLanguage::Python => extract_python_payload_body(payload),
            _ => payload.to_string(),
        };

        let normalized =
            normalize_polyglot_payload(language, &body_payload, &context.original_body);

        PolyglotDiffEngine::apply(&context, source, &normalized)
            .map(|result| result.mutated_source)
            .map_err(MutationError::Other)
    }
}

fn normalize_polyglot_payload(
    language: SupportedLanguage,
    payload: &str,
    original_body: &str,
) -> String {
    let trimmed = payload.trim();

    match language {
        SupportedLanguage::Python => {
            // Python bodies require indentation but no enclosing braces.
            // Preserve relative indentation inside the payload; only shift
            // the whole block to the target body's base indent. Flattening
            // every line to the same indent (the old behavior) turns
            //   if b == 0:
            //       return 0
            // into an IndentationError.
            let base_indent = original_body
                .lines()
                .find(|line| {
                    let t = line.trim();
                    !t.is_empty() && t != "{"
                })
                .map(|line| line.chars().take_while(|c| c.is_whitespace()).collect::<String>())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "    ".to_string());

            let min_payload_indent = trimmed
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| l.chars().take_while(|c| c.is_whitespace()).count())
                .min()
                .unwrap_or(0);

            trimmed
                .lines()
                .map(|line| {
                    if line.trim().is_empty() {
                        String::new()
                    } else {
                        let line_indent = line.chars().take_while(|c| c.is_whitespace()).count();
                        let relative = line_indent.saturating_sub(min_payload_indent);
                        format!("{base_indent}{}{}", " ".repeat(relative), line.trim())
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ => {
            // Brace-delimited languages need the replacement body aligned with
            // the target function's existing body indentation.
            let indent = original_body
                .lines()
                .find(|line| {
                    let t = line.trim();
                    // Skip the opening `{` of the target body. It is the first
                    // non-empty line of `original_body` for brace-delimited
                    // languages, but it has zero leading whitespace, so deriving
                    // indent from it produces an empty prefix that silently
                    // shadows the fallback below.
                    !t.is_empty() && t != "{"
                })
                .map(|line| line.chars().take_while(|c| c.is_whitespace()).collect::<String>())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "    ".to_string());

            let body = if trimmed.starts_with('{') && trimmed.ends_with('}') {
                trimmed[1..trimmed.len() - 1].trim().to_string()
            } else {
                trimmed.to_string()
            };

            let indented_body = body
                .lines()
                .map(|line| {
                    if line.trim().is_empty() {
                        String::new()
                    } else {
                        format!("{indent}{}", line.trim())
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");

            // The closing brace belongs at the enclosing scope's indent, not
            // the body's indent -- these are different levels whenever the
            // target is nested (e.g. an impl method, where the body is
            // 8-space indented but the closing brace sits at 4 spaces to
            // match `fn`). Derive it from original_body's own closing-brace
            // line rather than reusing the body-statement indent, which
            // previously left every closing brace over-indented by one level.
            let closing_indent = original_body
                .lines()
                .last()
                .map(|line| line.chars().take_while(|c| c.is_whitespace()).collect::<String>())
                .unwrap_or_default();

            if indented_body.is_empty() {
                format!("{{\n{closing_indent}}}")
            } else {
                format!("{{\n{indented_body}\n{closing_indent}}}")
            }
        }
    }
}

impl MutationStrategy for ReplaceFunctionBody {
    fn name(&self) -> &'static str {
        "ReplaceFunctionBody"
    }

    fn validate_payload(&self, payload: &str) -> MutationResult<()> {
        extract_tree_sitter_payload_body(payload).map(|_| ())
    }

    fn apply(&self, source: &str, symbol: &str, payload: &str) -> MutationResult<String> {
        let payload_body = extract_tree_sitter_payload_body(payload)?;
        let body_range = find_rust_function_body(source, symbol)?;

        replace_rust_function_body(source, body_range, &payload_body)
    }
}
