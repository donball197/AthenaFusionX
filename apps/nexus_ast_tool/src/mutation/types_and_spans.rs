use proc_macro2::LineColumn;
use syn::spanned::Spanned;
use syn::{Item, ItemFn};
use thiserror::Error;

#[derive(Error, Debug)]
pub enum MutationError {
    #[error("Failed to parse source code with syn: {0}")]
    ParseError(#[from] syn::Error),
    #[error("Symbol '{symbol}' not found in the AST")]
    SymbolNotFound { symbol: String },
    #[error("Payload is not valid Rust for this strategy: {0}")]
    InvalidPayload(String),
    #[error("Tree-sitter failed to parse: {0}")]
    TreeSitterError(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub type MutationResult<T> = std::result::Result<T, MutationError>;

/// Reject payloads that pull in crates not already present in the original source.
/// Cheap textual pre-filter; cargo check remains the authoritative gate.
pub fn payload_introduces_unknown_crate(original: &str, payload: &str) -> Option<String> {
    use std::collections::HashSet;

    let known: HashSet<&str> = original
        .lines()
        .filter_map(|line| {
            let t = line.trim();
            if t.starts_with("use ") || t.starts_with("pub use ") {
                t.trim_start_matches("pub ")
                    .trim_start_matches("use ")
                    .split("::")
                    .next()
                    .map(|s| s.trim())
            } else {
                None
            }
        })
        .filter(|s| {
            !s.is_empty()
                && *s != "std"
                && *s != "core"
                && *s != "alloc"
                && *s != "self"
                && *s != "crate"
                && *s != "super"
        })
        .collect();

    for line in payload.lines() {
        let t = line.trim();
        if !(t.starts_with("use ") || t.starts_with("pub use ")) {
            continue;
        }
        if let Some(crate_name) = t
            .trim_start_matches("pub ")
            .trim_start_matches("use ")
            .split("::")
            .next()
            .map(|s| s.trim())
        {
            if matches!(crate_name, "std" | "core" | "alloc" | "self" | "crate" | "super") {
                continue;
            }
            if !known.contains(crate_name) {
                return Some(format!(
                    "Payload introduces unknown crate `{}` that is not present in the original source",
                    crate_name
                ));
            }
        }
    }
    None
}

pub trait MutationStrategy: Send + Sync {
    fn name(&self) -> &'static str;
    fn validate_payload(&self, payload: &str) -> MutationResult<()>;
    fn apply(&self, source: &str, symbol: &str, payload: &str) -> MutationResult<String>;
}

/// Helper function to convert proc_macro2::LineColumn to a byte offset in a string.
pub(crate) fn line_column_to_byte_offset(source: &str, loc: LineColumn) -> usize {
    let mut current_line = 1;
    let mut current_col = 0;
    for (i, ch) in source.char_indices() {
        if current_line == loc.line && current_col == loc.column {
            return i;
        }
        if ch == '\n' {
            current_line += 1;
            current_col = 0;
        } else {
            current_col += 1;
        }
    }
    source.len()
}

/// Helper to find a function block span in top-level items or impl blocks.
pub(super) fn find_function_block_span(file: &syn::File, symbol: &str) -> MutationResult<proc_macro2::Span> {
    file.items
        .iter()
        .find_map(|item| match item {
            Item::Fn(ItemFn { sig, block, .. }) if sig.ident == symbol => Some(block.span()),
            Item::Impl(syn::ItemImpl { items, .. }) => items.iter().find_map(|i| {
                if let syn::ImplItem::Fn(method) = i {
                    if method.sig.ident == symbol {
                        return Some(method.block.span());
                    }
                }
                None
            }),
            _ => None,
        })
        .ok_or_else(|| MutationError::SymbolNotFound { symbol: symbol.to_string() })
}

/// Helper to format and replace a function body block while preserving indentation.
pub(super) fn replace_block_body(
    source: &str,
    target_span: proc_macro2::Span,
    payload: &str,
) -> MutationResult<String> {
    let start = line_column_to_byte_offset(source, target_span.start());
    let end = line_column_to_byte_offset(source, target_span.end());

    let block_str = &source[start..end];
    let inner_start_rel = block_str.find('{').map_or(0, |p| p + 1);
    let inner_end_rel = block_str.rfind('}').unwrap_or(block_str.len());

    let abs_inner_start = start + inner_start_rel;
    let abs_inner_end = start + inner_end_rel;

    let line_start = source[..start].rfind('\n').map_or(0, |pos| pos + 1);
    let indent =
        source[line_start..start].chars().take_while(|c| c.is_whitespace()).collect::<String>();

    let inner_indent = format!("{}    ", indent);
    let formatted_body = payload
        .lines()
        .map(|l| {
            if l.trim().is_empty() {
                "".to_string()
            } else {
                format!("{}{}", inner_indent, l.trim())
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    let new_block_str = format!("\n{}\n{}", formatted_body, indent);

    let mut new_source = source.to_string();
    new_source.replace_range(abs_inner_start..abs_inner_end, &new_block_str);
    Ok(new_source)
}
