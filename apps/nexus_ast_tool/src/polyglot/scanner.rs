use super::{PolyglotScanner, PolyglotSymbol, SecurityFinding, SecurityRule, SupportedLanguage};
use crate::callgraph::{enclosing_function_name, CallGraphIndex, TaintLocation};
use crate::taint::{find_enclosing_function, TaintAnalyzer, TaintSource};
use anyhow::{anyhow, Result};
use std::fs;
use std::path::{Path, PathBuf};
use tree_sitter::{Language, Parser, Query, QueryCursor};
use walkdir::WalkDir;

pub fn find_concat_assignment(
    source: &str,
    ts_lang: &Language,
    var_name: &str,
    before_line: usize,
) -> Option<(usize, usize, String)> {
    let mut parser = Parser::new();
    parser.set_language(ts_lang).ok()?;
    let tree = parser.parse(source, None)?;
    let query = Query::new(
        ts_lang,
        "(assignment_expression left: (variable_name) @var right: (binary_expression) @concat) @assign",
    ).ok()?;
    let mut cursor = QueryCursor::new();
    let matches = cursor.matches(&query, tree.root_node(), source.as_bytes());

    let mut best: Option<(usize, usize, usize, String)> = None;
    for m in matches {
        let mut var_text = None;
        let mut assign_node = None;
        for capture in m.captures {
            match query.capture_names()[capture.index as usize] {
                "var" => var_text = capture.node.utf8_text(source.as_bytes()).ok(),
                "assign" => assign_node = Some(capture.node),
                _ => {}
            }
        }
        if var_text != Some(var_name) {
            continue;
        }
        let Some(node) = assign_node else { continue };
        let end_row = node.end_position().row;
        if end_row + 1 >= before_line {
            continue;
        }
        let dist = before_line - (end_row + 1);
        if best.as_ref().map(|(_, _, d, _)| dist < *d).unwrap_or(true) {
            let start_row = node.start_position().row;
            let Some(text) = node.utf8_text(source.as_bytes()).ok() else { continue };
            best = Some((start_row, end_row, dist, text.to_string()));
        }
    }
    best.map(|(s, e, _, t)| (s + 1, e + 1, t))
}

pub fn extract_query_var(sink_text: &str) -> Option<String> {
    let markers = ["mysqli_query(", "mysqli_multi_query(", "->query(", "->multi_query("];
    let start = markers.iter().find_map(|m| sink_text.find(m).map(|i| i + m.len()))?;
    let bytes = sink_text.as_bytes();
    let mut depth = 1i32;
    let mut end = None;
    for (i, &b) in bytes[start..].iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(start + i);
                    break;
                }
            }
            _ => {}
        }
    }
    let args = &sink_text[start..end?];
    let last = args.rsplit(',').next()?.trim();
    if last.starts_with('$')
        && last.len() > 1
        && last[1..].chars().all(|c| c.is_alphanumeric() || c == '_')
    {
        Some(last.to_string())
    } else {
        None
    }
}

fn is_ignored(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component.as_os_str().to_str(),
            Some(".git")
                | Some("target")
                | Some("node_modules")
                | Some(".venv")
                | Some("venv")
                | Some("__pycache__")
                | Some("site-packages")
                | Some("dist-info")
                | Some("egg-info")
        )
    })
}

#[derive(Clone, Copy)]
struct SinkQuery<'a> {
    lang: SupportedLanguage,
    query: &'a Query,
    rule_id: &'a str,
    severity: &'a str,
}

impl PolyglotScanner {
    pub fn load_rules<P: AsRef<Path>>(rules_dir: P) -> Vec<SecurityRule> {
        let mut rules = Vec::new();
        for entry in WalkDir::new(rules_dir).into_iter().filter_map(|e| e.ok()) {
            let path = entry.path();
            if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
                if ext == "yaml" || ext == "yml" {
                    if let Ok(content) = std::fs::read_to_string(path) {
                        match serde_yaml::from_str::<SecurityRule>(&content) {
                            Ok(rule) => {
                                match SupportedLanguage::from_string(&rule.language) {
                                    Some(lang) => {
                                        if let Err(e) = Query::new(
                                            &lang.tree_sitter_language(),
                                            &rule.tree_sitter_query,
                                        ) {
                                            eprintln!(
                                                "==> [RULE DISABLED] {} ({}): tree-sitter query does not compile -- this rule will NEVER produce findings until fixed.\n    File: {}\n    Error: {}",
                                                rule.id,
                                                rule.language,
                                                path.display(),
                                                e.to_string().lines().next().unwrap_or("")
                                            );
                                            continue;
                                        }
                                    }
                                    None => {
                                        eprintln!(
                                            "==> [RULE DISABLED] {}: unrecognized language string '{}' in {}",
                                            rule.id,
                                            rule.language,
                                            path.display()
                                        );
                                        continue;
                                    }
                                }
                                rules.push(rule)
                            }
                            Err(e) => eprintln!(
                                "==> [Warning] Failed to parse YAML rule file {}: {}",
                                path.display(),
                                e
                            ),
                        }
                    }
                }
            }
        }
        rules
    }

    pub fn scan_path<P: AsRef<Path>>(root: P) -> Vec<PolyglotSymbol> {
        let mut symbols = Vec::new();
        for entry in WalkDir::new(root)
            .into_iter()
            .filter_entry(|e| {
                !is_ignored(e.path()) && (include_tests() || e.depth() == 0 || !is_test_noise(e))
            })
            .filter_map(|e| e.ok())
        {
            let path = entry.path();
            if let Some(lang) = SupportedLanguage::from_path(path) {
                if let Ok(content) = fs::read_to_string(path) {
                    if let Ok(mut discovered) = Self::parse_symbols(path, &content, lang) {
                        symbols.append(&mut discovered);
                    }
                }
            }
        }
        symbols
    }

    fn parse_symbols(
        path: &Path,
        source: &str,
        lang: SupportedLanguage,
    ) -> Result<Vec<PolyglotSymbol>> {
        let mut parser = Parser::new();
        let ts_lang = lang.tree_sitter_language();
        parser
            .set_language(&ts_lang)
            .map_err(|e| anyhow!("Failed setting parser language: {e}"))?;
        let tree =
            parser.parse(source, None).ok_or_else(|| anyhow!("Tree-sitter parse failure"))?;
        let query = Query::new(&ts_lang, lang.symbol_query())
            .map_err(|e| anyhow!("Failed to compile query: {e}"))?;
        let mut cursor = QueryCursor::new();
        let matches = cursor.matches(&query, tree.root_node(), source.as_bytes());

        let mut results = Vec::new();
        for m in matches {
            for capture in m.captures {
                if let Ok(name) = capture.node.utf8_text(source.as_bytes()) {
                    let range = capture.node.range();
                    results.push(PolyglotSymbol {
                        language: lang,
                        name: name.to_string(),
                        path: path.to_path_buf(),
                        start_line: range.start_point.row + 1,
                        end_line: range.end_point.row + 1,
                    });
                }
            }
        }
        Ok(results)
    }

    pub fn scan_security_vulnerabilities<P: AsRef<Path>>(
        root: P,
        rules: &[SecurityRule],
    ) -> Vec<SecurityFinding> {
        let mut findings = Vec::new();
        let all_langs = [
            SupportedLanguage::Rust,
            SupportedLanguage::Zig,
            SupportedLanguage::Python,
            SupportedLanguage::JavaScript,
            SupportedLanguage::TypeScript,
            SupportedLanguage::C,
            SupportedLanguage::Cpp,
            SupportedLanguage::Go,
            SupportedLanguage::PHP,
        ];
        let compiled_rules: Vec<(&SecurityRule, SupportedLanguage, Query)> = rules
            .iter()
            .flat_map(|rule| {
                all_langs
                    .into_iter()
                    .filter(|&lang| SupportedLanguage::rule_applies_to(&rule.language, lang))
                    .filter_map(move |lang| {
                        Query::new(&lang.tree_sitter_language(), &rule.tree_sitter_query)
                            .ok()
                            .map(|q| (rule, lang, q))
                    })
            })
            .collect();

        let mut loaded_files: Vec<(PathBuf, String, SupportedLanguage)> = Vec::new();
        for entry in WalkDir::new(root)
            .into_iter()
            .filter_entry(|e| {
                !is_ignored(e.path()) && (include_tests() || e.depth() == 0 || !is_test_noise(e))
            })
            .filter_map(|e| e.ok())
        {
            let path = entry.path();
            if let Some(file_lang) = SupportedLanguage::from_path(path) {
                if let Ok(content) = fs::read_to_string(path) {
                    loaded_files.push((path.to_path_buf(), content, file_lang));
                }
            }
        }

        let call_graph = CallGraphIndex::build(&loaded_files);

        for (path, content, file_lang) in &loaded_files {
            let tree = {
                let mut parser = Parser::new();
                let l = file_lang.tree_sitter_language_for_path(path);
                if parser.set_language(&l).is_err() {
                    continue;
                }
                match parser.parse(content, None) {
                    Some(t) => t,
                    None => continue,
                }
            };
            let is_tsx = *file_lang == SupportedLanguage::TypeScript
                && path.extension().and_then(|s| s.to_str()) == Some("tsx");
            for (rule, rule_lang, query) in &compiled_rules {
                if *rule_lang == *file_lang {
                    let tsx_query;
                    let active_query = if is_tsx {
                        let Ok(q) = Query::new(
                            &file_lang.tree_sitter_language_for_path(path),
                            &rule.tree_sitter_query,
                        ) else {
                            continue;
                        };
                        tsx_query = q;
                        &tsx_query
                    } else {
                        query
                    };
                    if let Ok(mut discovered) = Self::parse_security_with_callgraph(
                        path,
                        content,
                        &tree,
                        SinkQuery {
                            lang: *file_lang,
                            query: active_query,
                            rule_id: &rule.id,
                            severity: &rule.severity,
                        },
                        Some(&call_graph),
                    ) {
                        findings.append(&mut discovered);
                    }
                }
            }
        }

        findings.sort_by(|a, b| {
            (a.path.as_path(), a.sink_start_line, a.sink_end_line, a.pattern_name.as_str()).cmp(&(
                b.path.as_path(),
                b.sink_start_line,
                b.sink_end_line,
                b.pattern_name.as_str(),
            ))
        });
        findings.dedup_by(|a, b| {
            a.path == b.path
                && a.sink_start_line == b.sink_start_line
                && a.sink_end_line == b.sink_end_line
                && a.pattern_name == b.pattern_name
        });

        findings
    }

    pub fn scan_source(path: &Path, source: &str, rules: &[SecurityRule]) -> Vec<SecurityFinding> {
        let mut findings = Vec::new();
        let Some(file_lang) = SupportedLanguage::from_path(path) else { return findings };
        let ts_lang = file_lang.tree_sitter_language_for_path(path);
        for rule in rules {
            if !SupportedLanguage::rule_applies_to(&rule.language, file_lang) {
                continue;
            }
            let Ok(query) = Query::new(&ts_lang, &rule.tree_sitter_query) else {
                continue;
            };
            if let Ok(mut discovered) = Self::parse_security(
                path,
                source,
                SinkQuery {
                    lang: file_lang,
                    query: &query,
                    rule_id: &rule.id,
                    severity: &rule.severity,
                },
            ) {
                findings.append(&mut discovered);
            }
        }
        findings.sort_by(|a, b| {
            (a.path.as_path(), a.sink_start_line, a.sink_end_line, a.pattern_name.as_str()).cmp(&(
                b.path.as_path(),
                b.sink_start_line,
                b.sink_end_line,
                b.pattern_name.as_str(),
            ))
        });
        findings.dedup_by(|a, b| {
            a.path == b.path
                && a.sink_start_line == b.sink_start_line
                && a.sink_end_line == b.sink_end_line
                && a.pattern_name == b.pattern_name
        });
        findings
    }

    fn parse_security(
        path: &Path,
        source: &str,
        rule: SinkQuery<'_>,
    ) -> Result<Vec<SecurityFinding>> {
        let mut parser = Parser::new();
        let ts_lang = rule.lang.tree_sitter_language_for_path(path);
        parser.set_language(&ts_lang)?;
        let tree = parser
            .parse(source, None)
            .ok_or_else(|| anyhow!("Tree-sitter parse failure for {:?}", path))?;
        Self::parse_security_with_callgraph(path, source, &tree, rule, None)
    }

    fn is_inline_suppressed(source_lines: &[&str], sink_start: usize, rule_id: &str) -> bool {
        if sink_start >= source_lines.len() {
            return false;
        }
        let check_start = sink_start.saturating_sub(1);
        source_lines[check_start..=sink_start].iter().any(|line| {
            let Some(pos) = line.find("nexus-ignore").or_else(|| line.find("nosemgrep")) else {
                return false;
            };
            let rest = &line[pos..];
            let has_word_all = rest
                .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
                .any(|tok| tok == "all");
            rest.contains(rule_id) || has_word_all
        })
    }

    fn is_false_positive_sink(
        lang: SupportedLanguage,
        rule_id: &str,
        node: tree_sitter::Node<'_>,
        source: &str,
        source_lines: &[&str],
        sink_start: usize,
        sink_end: usize,
    ) -> bool {
        if rule_id == "ZIG_COMMAND_INJECTION" && lang == SupportedLanguage::Zig {
            let scope_text = find_enclosing_function(node)
                .and_then(|f| f.utf8_text(source.as_bytes()).ok())
                .unwrap_or("");
            let check_slice;
            let text_to_check = if scope_text.is_empty() {
                let s = sink_start.saturating_sub(4);
                let e = sink_end.min(source_lines.len().saturating_sub(1));
                check_slice = source_lines[s..=e].join("\n");
                check_slice.as_str()
            } else {
                scope_text
            };
            let has_shell = text_to_check.contains("\"sh\"")
                || text_to_check.contains("\"bash\"")
                || text_to_check.contains("\"cmd\"")
                || text_to_check.contains("/bin/sh")
                || text_to_check.contains("/bin/bash")
                || text_to_check.contains("powershell");
            if !has_shell {
                return true;
            }
        }
        if rule_id == "COMMAND_INJECTION"
            && matches!(lang, SupportedLanguage::JavaScript | SupportedLanguage::TypeScript)
        {
            let mut call_opt = Some(node);
            while let Some(n) = call_opt {
                if n.kind() == "call_expression" {
                    break;
                }
                call_opt = n.parent();
            }
            if let Some(call_node) = call_opt {
                if let Some(func_node) = call_node.child_by_field_name("function") {
                    if func_node.kind() == "member_expression" {
                        let prop_name = func_node
                            .child_by_field_name("property")
                            .and_then(|p| p.utf8_text(source.as_bytes()).ok());
                        if prop_name == Some("exec") {
                            if let Some(obj) = func_node.child_by_field_name("object") {
                                let obj_text =
                                    obj.utf8_text(source.as_bytes()).unwrap_or("").trim();
                                if obj.kind() == "regex"
                                    || obj_text.starts_with('/')
                                    || obj_text.starts_with("new RegExp")
                                {
                                    return true;
                                }
                            }
                        }
                    }
                }
            }
        }
        if rule_id == "PYTHON_INSECURE_DESERIALIZATION" {
            if let Some(call_node) = node.parent() {
                if let Some(func_node) = call_node.child_by_field_name("function") {
                    if func_node.kind() == "identifier" {
                        let has_unsafe_import = source.contains("pickle")
                            || source.contains("cPickle")
                            || source.contains("marshal");
                        if !has_unsafe_import {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn trace_sink_taint(
        path: &Path,
        source: &str,
        root: tree_sitter::Node<'_>,
        node: tree_sitter::Node<'_>,
        lang: SupportedLanguage,
        rule_id: &str,
        sink_start: usize,
        call_graph: Option<&CallGraphIndex>,
    ) -> Option<(Vec<String>, Vec<TaintLocation>)> {
        if !matches!(
            rule_id,
            "SQL_INJECTION"
                | "GO_SQL_INJECTION"
                | "RUST_SQL_INJECTION"
                | "COMMAND_INJECTION"
                | "GO_COMMAND_INJECTION"
                | "PHP_COMMAND_INJECTION"
                | "RUST_COMMAND_INJECTION"
                | "C_COMMAND_INJECTION"
                | "CPP_COMMAND_INJECTION"
                | "ZIG_COMMAND_INJECTION"
                | "JS_XSS"
                | "PYTHON_INSECURE_DESERIALIZATION"
                | "PYTHON_SSTI"
        ) {
            return Some((Vec::new(), Vec::new()));
        }

        let mut taint_locations = Vec::new();
        let func_node = find_enclosing_function(node);
        let mut analyzer = TaintAnalyzer::new(source, lang);
        if let Some(func) = func_node {
            let (has_callers, caller_seeds) =
                match (call_graph, enclosing_function_name(func, source)) {
                    (Some(cg), Some(ref fname)) => cg.seeds_for(fname),
                    _ => (false, Vec::new()),
                };
            let simple_seeds: Vec<(usize, TaintSource, Vec<String>)> =
                caller_seeds.iter().map(|s| (s.param_index, s.source, s.trace.clone())).collect();
            analyzer.analyze_function_with_callers(func, &simple_seeds, has_callers, sink_start);
            for seed in caller_seeds {
                if !taint_locations.contains(&seed.caller_step) {
                    taint_locations.push(seed.caller_step);
                }
            }
        } else {
            analyzer.analyze_top_level_until(root, sink_start);
        }
        let taint_report = analyzer.check_expression(node);
        if !taint_report.tainted {
            return None;
        }
        let taint_path = taint_report.path;
        if taint_locations.is_empty() && !taint_path.is_empty() {
            let source_line =
                func_node.map(|f| f.start_position().row + 1).unwrap_or(sink_start + 1);
            taint_locations.push(TaintLocation {
                path: path.to_path_buf(),
                line: source_line,
                message: format!("Taint origin: {}", taint_path.join(" -> ")),
            });
        }
        Some((taint_path, taint_locations))
    }

    fn parse_security_with_callgraph(
        path: &Path,
        source: &str,
        tree: &tree_sitter::Tree,
        rule: SinkQuery<'_>,
        call_graph: Option<&CallGraphIndex>,
    ) -> Result<Vec<SecurityFinding>> {
        let SinkQuery { lang, query, rule_id, severity } = rule;
        let mut cursor = QueryCursor::new();
        let matches = cursor.matches(query, tree.root_node(), source.as_bytes());
        let mut results = Vec::new();
        let source_lines: Vec<&str> = source.lines().collect();

        for m in matches {
            for capture in m.captures {
                if !query.capture_names()[capture.index as usize].starts_with("danger") {
                    continue;
                }
                let range = capture.node.range();
                let (sink_start, sink_end) = (range.start_point.row, range.end_point.row);
                let func_start = find_enclosing_function(capture.node)
                    .map(|f| f.start_position().row)
                    .unwrap_or(0);
                let context_start = sink_start.saturating_sub(14).max(func_start);
                let context_end = (sink_end + 2).min(source_lines.len().saturating_sub(1));
                let snippet = if sink_start < source_lines.len() {
                    source_lines[context_start..=context_end].join("\n")
                } else {
                    String::new()
                };
                let patch_snippet = if sink_end < source_lines.len() {
                    source_lines[sink_start..=sink_end].join("\n")
                } else {
                    String::new()
                };
                let sink_text = capture.node.utf8_text(source.as_bytes()).unwrap_or("").to_string();

                if Self::is_inline_suppressed(&source_lines, sink_start, rule_id)
                    || Self::is_false_positive_sink(
                        lang,
                        rule_id,
                        capture.node,
                        source,
                        &source_lines,
                        sink_start,
                        sink_end,
                    )
                {
                    continue;
                }
                let Some((taint_path, taint_locations)) = Self::trace_sink_taint(
                    path,
                    source,
                    tree.root_node(),
                    capture.node,
                    lang,
                    rule_id,
                    sink_start,
                    call_graph,
                ) else {
                    continue;
                };

                results.push(SecurityFinding {
                    language: lang,
                    pattern_name: rule_id.to_string(),
                    severity: severity.to_string(),
                    path: path.to_path_buf(),
                    start_line: context_start + 1,
                    end_line: context_end + 1,
                    source_snippet: snippet,
                    patch_snippet,
                    sink_start_line: sink_start + 1,
                    sink_end_line: sink_end + 1,
                    sink_text,
                    taint_path,
                    taint_locations,
                });
            }
        }
        Ok(results)
    }

}

// ---- nexus_tune additions ----
fn include_tests() -> bool {
    std::env::var("NEXUS_INCLUDE_TESTS").is_ok()
}

fn is_test_noise(e: &walkdir::DirEntry) -> bool {
    let name = e.file_name().to_str().unwrap_or("");
    if e.file_type().is_dir() {
        return matches!(
            name,
            "test" | "tests" | "__tests__" | "cypress" | "e2e" | "spec" | "mocks"
        );
    }
    const SUFFIXES: &[&str] = &[
        ".spec.ts",
        ".test.ts",
        ".spec.js",
        ".test.js",
        ".config.ts",
        ".config.js",
        ".d.ts",
        ".min.js",
    ];
    SUFFIXES.iter().any(|s| name.ends_with(s))
}

