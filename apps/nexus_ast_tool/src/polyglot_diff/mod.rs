//! Language-neutral Tree-sitter diff engine.
//!
//! The model proposes a replacement body.
//! This module determines the exact AST body boundary, performs the splice,
//! reparses the complete resulting source, and returns an auditable diff.
//!
//! No filesystem mutation occurs here.

use crate::polyglot::SupportedLanguage;
use anyhow::{anyhow, Result};
use std::path::Path;
use tree_sitter::{Parser, Query, QueryCursor};

#[derive(Debug, Clone)]
pub struct DiffContext {
    pub language: SupportedLanguage,
    pub symbol: String,
    pub body_start: usize,
    pub body_end: usize,
    pub original_body: String,
}

#[derive(Debug, Clone)]
pub struct DiffResult {
    pub context: DiffContext,
    pub original_source: String,
    pub mutated_source: String,
    pub unified_diff: String,
}

pub struct PolyglotDiffEngine;

impl PolyglotDiffEngine {
    /// Read a source file and locate the exact Tree-sitter body belonging
    /// to `symbol`.
    pub fn analyze_file(path: &Path, symbol: &str) -> Result<DiffContext> {
        let source = std::fs::read_to_string(path)?;
        Self::analyze_source(path, &source, symbol)
    }

    /// Locate a symbol's body using the language selected from its path.
    pub fn analyze_source(path: &Path, source: &str, symbol: &str) -> Result<DiffContext> {
        let language = SupportedLanguage::from_path(path)
            .ok_or_else(|| anyhow!("Unsupported source language: {}", path.display()))?;

        Self::analyze_source_with_language(language, source, symbol)
    }

    /// Locate a symbol's exact body byte range using Tree-sitter.
    pub fn analyze_source_with_language(
        language: SupportedLanguage,
        source: &str,
        symbol: &str,
    ) -> Result<DiffContext> {
        let ts_language = language.tree_sitter_language();

        let mut parser = Parser::new();
        parser
            .set_language(&ts_language)
            .map_err(|e| anyhow!("Failed to configure Tree-sitter: {e}"))?;

        let tree = parser
            .parse(source, None)
            .ok_or_else(|| anyhow!("Tree-sitter produced no parse tree"))?;

        if tree.root_node().has_error() {
            return Err(anyhow!("Source does not parse cleanly with Tree-sitter ({language:?})"));
        }

        let query = Query::new(&ts_language, language.symbol_query())
            .map_err(|e| anyhow!("Failed to compile symbol query: {e}"))?;

        let name_capture = query
            .capture_names()
            .iter()
            .position(|name| *name == "name")
            .ok_or_else(|| anyhow!("Symbol query has no `name` capture"))?;

        let body_capture = query.capture_names().iter().position(|name| *name == "body");

        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches(&query, tree.root_node(), source.as_bytes());

        let mut candidates = Vec::new();

        for query_match in &mut matches {
            let matching_name =
                query_match.captures.iter().find(|capture| capture.index as usize == name_capture);

            let Some(name_capture_node) = matching_name.map(|capture| capture.node) else {
                continue;
            };

            let Ok(name) = name_capture_node.utf8_text(source.as_bytes()) else {
                continue;
            };

            if name != symbol {
                continue;
            }

            // Some grammars can associate the symbol name and its body
            // directly in the same Tree-sitter query match. Prefer that
            // explicit relationship when available. This is required for
            // variable-bound JavaScript/TypeScript functions and arrows,
            // where the name identifier is not an ancestor of the function.
            if let Some(body_capture) = body_capture {
                if let Some(body_node) = query_match
                    .captures
                    .iter()
                    .find(|capture| capture.index as usize == body_capture)
                    .map(|capture| capture.node)
                {
                    candidates.push(body_node.byte_range());
                    continue;
                }
            }

            // Existing fallback for languages whose queries only capture
            // the symbol name. For C/C++, for example, the name may be
            // inside a declarator. Walk upward until Tree-sitter exposes
            // a `body` field.
            let mut node = Some(name_capture_node);

            while let Some(current) = node {
                if let Some(body) = current.child_by_field_name("body") {
                    candidates.push(body.byte_range());
                    break;
                }

                node = current.parent();
            }
        }

        match candidates.len() {
            0 => Err(anyhow!("Symbol `{symbol}` has no Tree-sitter body in {language:?}")),

            1 => {
                let range = &candidates[0];
                let mut start = range.start;
                let end = range.end;

                // Python: body node often starts at the first statement
                // character, not the indent that precedes it. Include leading
                // whitespace on that line so the whole suite is replaced and
                // normalize_polyglot_payload does not double-indent the first line.
                if matches!(language, SupportedLanguage::Python) {
                    let prefix = &source[..start];
                    if let Some(nl) = prefix.rfind('\n') {
                        let line_start = nl + 1;
                        if source[line_start..start].chars().all(|c| c == ' ' || c == '\t') {
                            start = line_start;
                        }
                    }
                }

                if start >= end
                    || end > source.len()
                    || !source.is_char_boundary(start)
                    || !source.is_char_boundary(end)
                {
                    return Err(anyhow!(
                        "Tree-sitter returned an invalid body byte range for `{symbol}`"
                    ));
                }

                Ok(DiffContext {
                    language,
                    symbol: symbol.to_string(),
                    body_start: start,
                    body_end: end,
                    original_body: source[start..end].to_string(),
                })
            }

            count => {
                Err(anyhow!("Symbol `{symbol}` is ambiguous: Tree-sitter found {count} bodies"))
            }
        }
    }

    /// Apply a proposed replacement body without touching the filesystem.
    ///
    /// The proposal is spliced into the exact Tree-sitter body range and the
    /// entire resulting source is reparsed before it can become a DiffResult.
    pub fn apply(
        context: &DiffContext,
        original_source: &str,
        proposed_body: &str,
    ) -> Result<DiffResult> {
        if context.body_start > context.body_end
            || context.body_end > original_source.len()
            || !original_source.is_char_boundary(context.body_start)
            || !original_source.is_char_boundary(context.body_end)
        {
            return Err(anyhow!("Diff context contains an invalid UTF-8 byte range"));
        }

        let actual_body = &original_source[context.body_start..context.body_end];

        if actual_body != context.original_body {
            return Err(anyhow!(
                "Diff context does not match the supplied original source for `{}`",
                context.symbol
            ));
        }

        let mut mutated = String::new();

        mutated.push_str(&original_source[..context.body_start]);
        mutated.push_str(proposed_body);
        mutated.push_str(&original_source[context.body_end..]);

        if !context.language.parses_cleanly(&mutated) {
            return Err(anyhow!(
                "Tree-sitter rejected the proposed {:?} mutation for `{}`",
                context.language,
                context.symbol
            ));
        }

        let unified_diff = Self::unified_diff(original_source, &mutated, &context.symbol);

        Ok(DiffResult {
            context: context.clone(),
            original_source: original_source.to_string(),
            mutated_source: mutated,
            unified_diff,
        })
    }

    /// Produce a deterministic, human-readable unified-style diff.
    ///
    /// The first implementation deliberately focuses on the exact changed
    /// symbol rather than introducing a third-party diff dependency.
    pub fn unified_diff(original: &str, mutated: &str, symbol: &str) -> String {
        if original == mutated {
            return String::new();
        }

        let old_lines: Vec<&str> = original.lines().collect();
        let new_lines: Vec<&str> = mutated.lines().collect();

        let mut first = 0usize;
        while first < old_lines.len()
            && first < new_lines.len()
            && old_lines[first] == new_lines[first]
        {
            first += 1;
        }

        let mut old_end = old_lines.len();
        let mut new_end = new_lines.len();

        while old_end > first && new_end > first && old_lines[old_end - 1] == new_lines[new_end - 1]
        {
            old_end -= 1;
            new_end -= 1;
        }

        let context = 3usize;

        let old_start = first.saturating_sub(context);
        let new_start = first.saturating_sub(context);

        let old_stop = (old_end + context).min(old_lines.len());
        let new_stop = (new_end + context).min(new_lines.len());

        let old_count = old_stop.saturating_sub(old_start);
        let new_count = new_stop.saturating_sub(new_start);

        let mut diff = String::new();

        diff.push_str(&format!("--- a/{symbol}\n"));
        diff.push_str(&format!("+++ b/{symbol}\n"));
        diff.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            old_start + 1,
            old_count,
            new_start + 1,
            new_count
        ));

        // Deterministic replacement representation.
        for line in &old_lines[old_start..first] {
            diff.push_str(&format!(" {line}\n"));
        }

        for line in &old_lines[first..old_end] {
            diff.push_str(&format!("-{line}\n"));
        }

        for line in &new_lines[first..new_end] {
            diff.push_str(&format!("+{line}\n"));
        }

        for line in &old_lines[old_end..old_stop] {
            diff.push_str(&format!(" {line}\n"));
        }

        diff
    }
}

#[cfg(test)]
mod tests;
