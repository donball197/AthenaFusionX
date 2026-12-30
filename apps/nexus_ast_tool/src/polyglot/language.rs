use crate::callgraph::TaintLocation;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use tree_sitter::{Language, Parser};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum SupportedLanguage {
    Rust,
    Zig,
    Python,
    JavaScript,
    TypeScript,
    C,
    Cpp,
    Go,
    PHP,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeSitterParseStatus {
    Clean,
    TreeSitterError,
    ParserUnavailable,
    NoParseTree,
}

impl TreeSitterParseStatus {
    pub fn is_clean(self) -> bool {
        matches!(self, Self::Clean)
    }
}

impl SupportedLanguage {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        match ext {
            "rs" => Some(Self::Rust),
            "zig" => Some(Self::Zig),
            "py" => Some(Self::Python),
            "js" | "jsx" | "mjs" => Some(Self::JavaScript),
            "ts" | "tsx" => Some(Self::TypeScript),
            "c" | "h" => Some(Self::C),
            "cpp" | "cc" | "cxx" | "hpp" => Some(Self::Cpp),
            "go" => Some(Self::Go),
            "php" => Some(Self::PHP),
            _ => None,
        }
    }

    pub fn from_string(lang: &str) -> Option<Self> {
        match lang.trim().to_ascii_lowercase().as_str() {
            "rust" => Some(Self::Rust),
            "python" => Some(Self::Python),
            "javascript" | "js" => Some(Self::JavaScript),
            "typescript" | "ts" => Some(Self::TypeScript),
            "c" => Some(Self::C),
            "cpp" | "c++" => Some(Self::Cpp),
            "go" => Some(Self::Go),
            "zig" => Some(Self::Zig),
            "php" => Some(Self::PHP),
            _ => None,
        }
    }

    /// JavaScript rules apply to TypeScript files and vice versa,
    /// because tree-sitter uses the same node types for both.
    pub fn rule_applies_to(rule_lang: &str, file_lang: SupportedLanguage) -> bool {
        match (Self::from_string(rule_lang), file_lang) {
            (Some(rl), fl) if rl == fl => true,
            (Some(Self::JavaScript), Self::TypeScript) => true,
            (Some(Self::TypeScript), Self::JavaScript) => true,
            _ => false,
        }
    }

    pub fn tree_sitter_language(&self) -> Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Zig => tree_sitter_zig::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::C => tree_sitter_c::LANGUAGE.into(),
            Self::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
            Self::PHP => tree_sitter_php::LANGUAGE_PHP.into(),
        }
    }

    pub fn tree_sitter_language_for_path(&self, path: &Path) -> Language {
        if *self == Self::TypeScript && path.extension().and_then(|s| s.to_str()) == Some("tsx") {
            return tree_sitter_typescript::LANGUAGE_TSX.into();
        }
        self.tree_sitter_language()
    }

    pub fn symbol_query(&self) -> &'static str {
        match self {
            Self::Rust => "(function_item name: (identifier) @name)",
            Self::Zig => "(function_declaration name: (identifier) @name)",
            Self::Python => "(function_definition name: (identifier) @name)",
            Self::JavaScript => {
                r#"
                [
                    (function_declaration
                        name: (identifier) @name
                        body: (statement_block) @body)
                    (method_definition
                        name: (_) @name
                        body: (statement_block) @body)
                    (variable_declarator
                        name: (identifier) @name
                        value: (function_expression
                            body: (statement_block) @body))
                    (variable_declarator
                        name: (identifier) @name
                        value: (arrow_function
                            body: (statement_block) @body))
                ]
            "#
            }
            Self::TypeScript => {
                r#"
                [
                    (function_declaration
                        name: (identifier) @name
                        body: (statement_block) @body)
                    (method_definition
                        name: (_) @name
                        body: (statement_block) @body)
                    (variable_declarator
                        name: (identifier) @name
                        value: (function_expression
                            body: (statement_block) @body))
                    (variable_declarator
                        name: (identifier) @name
                        value: (arrow_function
                            body: (statement_block) @body))
                ]
            "#
            }
            Self::C => "(function_declarator declarator: (identifier) @name)",
            Self::Cpp => "(function_declarator declarator: (identifier) @name)",
            Self::Go => "(function_declaration name: (identifier) @name)",
            Self::PHP => "(function_definition name: (name) @name)",
        }
    }

    pub fn tree_sitter_parse_status(&self, source: &str) -> TreeSitterParseStatus {
        let mut parser = Parser::new();
        let language = self.tree_sitter_language();

        if parser.set_language(&language).is_err() {
            return TreeSitterParseStatus::ParserUnavailable;
        }

        match parser.parse(source, None) {
            Some(tree) if !tree.root_node().has_error() => TreeSitterParseStatus::Clean,
            Some(tree) => {
                fn find_err(node: tree_sitter::Node, src: &str) {
                    if node.is_error() || node.is_missing() {
                        let pos = node.start_position();
                        let text = node.utf8_text(src.as_bytes()).unwrap_or("<utf8>");
                        eprintln!(
                            "==> [AST ERROR] Line {}, Col {}: '{}' (node: {})",
                            pos.row + 1,
                            pos.column + 1,
                            text,
                            node.kind()
                        );
                    }
                    let mut cursor = node.walk();
                    for child in node.children(&mut cursor) {
                        find_err(child, src);
                    }
                }
                find_err(tree.root_node(), source);
                TreeSitterParseStatus::TreeSitterError
            }
            None => TreeSitterParseStatus::NoParseTree,
        }
    }

    pub fn parses_cleanly(&self, source: &str) -> bool {
        self.tree_sitter_parse_status(source).is_clean()
    }

    pub fn parses_cleanly_for_path(&self, path: &Path, source: &str) -> bool {
        let mut parser = Parser::new();
        let language = self.tree_sitter_language_for_path(path);
        if parser.set_language(&language).is_err() {
            return false;
        }
        matches!(parser.parse(source, None), Some(tree) if !tree.root_node().has_error())
    }

    pub fn tree_sitter_error_count_for_path(&self, path: &Path, source: &str) -> Option<usize> {
        let mut parser = Parser::new();
        let language = self.tree_sitter_language_for_path(path);
        parser.set_language(&language).ok()?;
        let tree = parser.parse(source, None)?;
        fn count_errors(node: tree_sitter::Node) -> usize {
            let mut n = usize::from(node.is_error() || node.is_missing());
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                n += count_errors(child);
            }
            n
        }
        Some(count_errors(tree.root_node()))
    }

    /// Expand a 1-based sink line range to its enclosing AST statement lines (1-based),
    /// preventing partial multi-line call replacements during auto-heal.
    pub fn enclosing_statement_lines(
        &self,
        path: &Path,
        source: &str,
        start_line: usize,
        end_line: usize,
    ) -> Option<(usize, usize)> {
        let mut parser = Parser::new();
        let language = self.tree_sitter_language_for_path(path);
        parser.set_language(&language).ok()?;
        let tree = parser.parse(source, None)?;

        let lines: Vec<&str> = source.lines().collect();
        if start_line == 0 || end_line == 0 || end_line > lines.len() || start_line > end_line {
            return None;
        }
        let start_col = lines[start_line - 1]
            .char_indices()
            .find(|(_, c)| !c.is_whitespace())
            .map(|(i, _)| i)
            .unwrap_or(0);
        let end_col = lines[end_line - 1].trim_end().len();

        let mut node = tree.root_node().descendant_for_point_range(
            tree_sitter::Point::new(start_line - 1, start_col),
            tree_sitter::Point::new(end_line - 1, end_col),
        )?;

        while let Some(parent) = node.parent() {
            if matches!(
                parent.kind(),
                "module"
                    | "block"
                    | "statement_block"
                    | "compound_statement"
                    | "program"
                    | "source_file"
                    | "translation_unit"
                    | "class_body"
            ) {
                break;
            }
            if matches!(
                node.kind(),
                "expression_statement"
                    | "assignment"
                    | "return_statement"
                    | "lexical_declaration"
                    | "variable_declaration"
                    | "short_var_declaration"
                    | "assignment_statement"
                    | "let_declaration"
                    | "declaration"
            ) {
                break;
            }
            node = parent;
        }

        let s = node.start_position().row + 1;
        let e = node.end_position().row + 1;
        if s <= start_line && e >= end_line && e.saturating_sub(s) <= 25 {
            Some((s, e))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SecurityRule {
    pub id: String,
    pub language: String,
    pub severity: String,
    pub description: String,
    pub tree_sitter_query: String,
}

#[derive(Debug, Clone)]
pub struct PolyglotSymbol {
    pub language: SupportedLanguage,
    pub name: String,
    pub path: PathBuf,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SecurityFinding {
    pub language: SupportedLanguage,
    pub pattern_name: String,
    pub severity: String,
    pub path: PathBuf,
    pub start_line: usize,
    pub end_line: usize,
    pub source_snippet: String,
    pub patch_snippet: String,
    pub sink_start_line: usize,
    pub sink_end_line: usize,
    pub sink_text: String,
    pub taint_path: Vec<String>,
    pub taint_locations: Vec<TaintLocation>,
}

