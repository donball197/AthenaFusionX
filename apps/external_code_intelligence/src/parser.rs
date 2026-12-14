use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CargoSummary {
    pub package_name: Option<String>,
    pub package_version: Option<String>,
    pub edition: Option<String>,
    pub workspace_members: Vec<String>,
    pub dependencies: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileMetrics {
    pub total_lines: usize,
    pub code_lines: usize,
    pub comment_lines: usize,
    pub pub_traits: usize,
    pub pub_structs: usize,
    pub pub_enums: usize,
    pub pub_fns: usize,
    pub pub_async_fns: usize,
    pub test_fns: usize,
    pub unsafe_occurrences: usize,
    pub sample_traits: Vec<String>,
    pub sample_structs: Vec<String>,
    pub domain_hits: BTreeMap<&'static str, usize>,
}

pub const DOMAINS: &[&str] = &[
    "agent_orchestration",
    "tool_execution",
    "model_providers",
    "memory_and_state",
    "mcp_protocol",
    "rag_and_indexing",
    "planning_and_multi_agent",
    "reflection_and_eval",
    "error_and_recovery",
    "security_and_boundaries",
    "testing_and_replay",
];

fn strip_toml_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let mut prev_escape = false;
    for (idx, ch) in line.char_indices() {
        if prev_escape {
            prev_escape = false;
            continue;
        }
        if ch == '\\' && in_quotes {
            prev_escape = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == '#' && !in_quotes {
            return &line[..idx];
        }
    }
    line
}

fn extract_quoted_value(raw: &str) -> Option<String> {
    let t = raw.trim();
    let start = t.find('"')?;
    let rest = &t[start + 1..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

pub fn parse_cargo_toml(content: &str) -> CargoSummary {
    let mut summary = CargoSummary::default();
    let mut section = String::new();
    let mut in_members_array = false;
    let mut members = BTreeSet::new();
    let mut deps = BTreeSet::new();

    for raw_line in content.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }

        if in_members_array {
            for part in line.split(',') {
                if let Some(q) = extract_quoted_value(part) {
                    if !q.is_empty() {
                        members.insert(q);
                    }
                }
            }
            if line.contains(']') {
                in_members_array = false;
            }
            continue;
        }

        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }

        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            match section.as_str() {
                "package" => match key {
                    "name" => summary.package_name = extract_quoted_value(val),
                    "version" => {
                        if summary.package_version.is_none() {
                            summary.package_version = extract_quoted_value(val);
                        }
                    }
                    "edition" => {
                        if summary.edition.is_none() {
                            summary.edition = extract_quoted_value(val);
                        }
                    }
                    _ => {}
                },
                "workspace.package" => match key {
                    "version" => {
                        if summary.package_version.is_none() {
                            summary.package_version = extract_quoted_value(val);
                        }
                    }
                    "edition" => {
                        if summary.edition.is_none() {
                            summary.edition = extract_quoted_value(val);
                        }
                    }
                    _ => {}
                },
                "workspace" => {
                    if key == "members" {
                        for part in val.split(',') {
                            if let Some(q) = extract_quoted_value(part) {
                                if !q.is_empty() {
                                    members.insert(q);
                                }
                            }
                        }
                        if !val.contains(']') {
                            in_members_array = true;
                        }
                    }
                }
                "dependencies" | "workspace.dependencies" => {
                    if !key.is_empty() && !key.contains('.') {
                        deps.insert(key.trim_matches('"').to_string());
                    }
                }
                _ => {}
            }
        }
    }

    summary.workspace_members = members.into_iter().collect();
    summary.dependencies = deps.into_iter().collect();
    summary
}

fn extract_ident_after(line: &str, keyword: &str) -> Option<String> {
    let idx = line.find(keyword)?;
    let after = line[idx + keyword.len()..].trim_start();
    let ident: String = after
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if ident.is_empty() {
        None
    } else {
        Some(ident)
    }
}

fn record_domain_signals(rel_path_lower: &str, line_lower: &str, hits: &mut BTreeMap<&'static str, usize>) {
    let rules: &[(&'static str, &[&str])] = &[
        ("agent_orchestration", &["agentbuilder", "trait agent", "struct agent", "agentexecutor", "agentloop", "actor"]),
        ("tool_execution", &["trait tool", "dyntool", "toolrouter", "toolcontext", "toolcall", "tooloutput"]),
        ("model_providers", &["completionmodel", "chatcompletion", "llmprovider", "language_model", "streaming"]),
        ("memory_and_state", &["memoryprovider", "basememory", "memorypolicy", "checkpoint", "conversation"]),
        ("mcp_protocol", &["rmcp", "modelcontextprotocol", "mcpserver", "mcpclient", "serverhandler", "clienthandler"]),
        ("rag_and_indexing", &["vectorstore", "embedding", "chunker", "retriever", "lshindex", "pipeline::from_loader"]),
        ("planning_and_multi_agent", &["subagent", "workflow", "orchestrat", "planner", "handoff", "taskgraph"]),
        ("reflection_and_eval", &["evaluatequery", "evaluator", "critic", "reflect", "fitness", "judge"]),
        ("error_and_recovery", &["backoff", "retry", "circuit", "fallback", "timeout", "thiserror"]),
        ("security_and_boundaries", &["sandbox", "guardrail", "sanitize", "bwrap", "policy", "redact"]),
        ("testing_and_replay", &["cassette", "replay", "mockito", "#[test]", "#[tokio::test]"]),
    ];

    for (domain, patterns) in rules {
        if patterns.iter().any(|pat| line_lower.contains(pat) || rel_path_lower.contains(pat)) {
            *hits.entry(*domain).or_insert(0) += 1;
        }
    }
}

pub fn analyze_rust_source(rel_path: &str, content: &str) -> FileMetrics {
    let mut m = FileMetrics::default();
    let rel_lower = rel_path.to_ascii_lowercase();
    let mut pending_test_attr = false;
    let mut seen_traits = BTreeSet::new();
    let mut seen_structs = BTreeSet::new();

    for raw_line in content.lines() {
        m.total_lines += 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("//") {
            m.comment_lines += 1;
            continue;
        }
        m.code_lines += 1;

        let lower = trimmed.to_ascii_lowercase();
        record_domain_signals(&rel_lower, &lower, &mut m.domain_hits);

        if trimmed.starts_with("#[test]") || trimmed.starts_with("#[tokio::test") {
            pending_test_attr = true;
        } else if pending_test_attr && (trimmed.contains("fn ") || trimmed.contains("async fn ")) {
            m.test_fns += 1;
            pending_test_attr = false;
        } else if !trimmed.starts_with("#[") {
            pending_test_attr = false;
        }

        if trimmed.starts_with("pub trait ") {
            m.pub_traits += 1;
            if seen_traits.len() < 8 {
                if let Some(id) = extract_ident_after(trimmed, "pub trait ") {
                    seen_traits.insert(id);
                }
            }
        } else if trimmed.starts_with("pub struct ") {
            m.pub_structs += 1;
            if seen_structs.len() < 8 {
                if let Some(id) = extract_ident_after(trimmed, "pub struct ") {
                    seen_structs.insert(id);
                }
            }
        } else if trimmed.starts_with("pub enum ") {
            m.pub_enums += 1;
        } else if trimmed.starts_with("pub async fn ") {
            m.pub_async_fns += 1;
            m.pub_fns += 1;
        } else if trimmed.starts_with("pub fn ") {
            m.pub_fns += 1;
        }

        if trimmed.contains("unsafe ") || trimmed.starts_with("unsafe{") {
            m.unsafe_occurrences += 1;
        }
    }

    m.sample_traits = seen_traits.into_iter().collect();
    m.sample_structs = seen_structs.into_iter().collect();
    m
}
