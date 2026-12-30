//! Automated Self-Audit, External Pattern Adoption, and Shadow Worktree Gate.
//!
//! Provides three deterministic subsystems:
//! 1. `audit_mission_diagnostics`: mines runtime logs, `.athena/episodes.jsonl`,
//!    and workspace Rust sources for recurring faults and semantic stubs.
//! 2. `examine_external_repo`: safely inspects local or HTTPS GitHub repos
//!    (Rust + Python), maps symbols to AthenaFusionX crates, and emits an
//!    adoption report plus runnable mission directive.
//! 3. `verify_in_shadow_worktree`: creates an isolated `git worktree` under
//!    `/tmp`, enforces semantic stub checks, runs cargo checks/tests, and
//!    always cleans up via RAII `Drop`.

use crate::episodic::{contract_signature, Episode, EpisodeOutcome};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Instant;
use uuid::Uuid;

const DEFAULT_RESEARCH_DIR: &str = "/root/athena-research";
const MAX_LOG_TAIL_LINES: usize = 2500;
const MAX_SCAN_FILES: usize = 2000;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const SKIP_DIRS: &[&str] = &[
    "target",
    ".git",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    ".nexus",
    ".surgical_backup",
    ".athena",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SemanticDefect {
    pub path: String,
    pub line: usize,
    pub kind: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct EpisodeAuditStats {
    pub total: usize,
    pub completed: usize,
    pub stalled: usize,
    pub vetoed: usize,
    pub halt_rejected: usize,
    pub empty_embeddings: usize,
    pub blank_signatures: usize,
    pub top_failing_strategies: Vec<(String, usize)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelfAuditReport {
    pub workspace_root: String,
    pub failure_clusters: BTreeMap<String, usize>,
    pub sample_failures: Vec<String>,
    pub episode_stats: EpisodeAuditStats,
    pub semantic_defects: Vec<SemanticDefect>,
    pub regression_suggestions: Vec<String>,
    pub report_path: Option<String>,
    pub markdown: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoSymbolItem {
    pub kind: String,
    pub name: String,
    pub file: String,
    pub line: usize,
    pub domain: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoAdoptionReport {
    pub repo_name: String,
    pub repo_path: String,
    pub focus: String,
    pub files_scanned: usize,
    pub rust_files: usize,
    pub python_files: usize,
    pub test_files: usize,
    pub dependencies: Vec<String>,
    pub domain_counts: BTreeMap<String, usize>,
    pub matched_athena_crates: Vec<String>,
    pub top_symbols: Vec<RepoSymbolItem>,
    pub recommended_directive: String,
    pub report_path: Option<String>,
    pub markdown: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ShadowVerifyCommand {
    CargoCheckWorkspace,
    CargoCheckPackage(String),
    CargoTestLibPackage(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShadowVerifyResult {
    pub passed: bool,
    pub worktree_path: String,
    pub command_label: String,
    pub exit_code: i32,
    pub duration_ms: u128,
    pub stub_defects: Vec<SemanticDefect>,
    pub stdout_tail: String,
    pub stderr_tail: String,
}

fn strip_double_quoted_strings(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_str = false;
    let mut escaped = false;
    for ch in line.chars() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
                out.push('"');
            } else {
                out.push(' ');
            }
        } else {
            if ch == '"' {
                in_str = true;
            }
            out.push(ch);
        }
    }
    out
}

fn contains_word_call(code_part: &str, ident: &str) -> bool {
    let mut search_from = 0usize;
    while let Some(rel_idx) = code_part[search_from..].find(ident) {
        let abs = search_from + rel_idx;
        let prev_ok = abs == 0
            || !code_part[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let after = &code_part[abs + ident.len()..];
        let trimmed = after.trim_start();
        if prev_ok && trimmed.starts_with('!') {
            let after_bang = trimmed[1..].trim_start();
            if after_bang.starts_with('(') {
                return true;
            }
        }
        search_from = abs + ident.len();
    }
    false
}

/// Scans a Rust source file for unfinished stub macros (`todo!`,
/// `unimplemented!`) and explicit future-stub comments outside `#[cfg(test)]`.
pub fn scan_rust_semantic_defects(rel_path: &str, src: &str) -> Vec<SemanticDefect> {
    let mut defects = Vec::new();
    let mut pending_cfg_test = false;
    let mut in_test_mod = false;
    let mut test_brace_depth: i32 = 0;

    for (idx, raw_line) in src.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        let cleaned = strip_double_quoted_strings(raw_line);

        if !in_test_mod && trimmed.starts_with("#[cfg(test)]") {
            pending_cfg_test = true;
            continue;
        }
        if pending_cfg_test {
            let opens = cleaned.matches('{').count() as i32;
            let closes = cleaned.matches('}').count() as i32;
            if opens > 0 {
                in_test_mod = true;
                pending_cfg_test = false;
                test_brace_depth = opens - closes;
                if test_brace_depth <= 0 {
                    in_test_mod = false;
                }
            } else if trimmed.ends_with(';') {
                pending_cfg_test = false;
            }
            continue;
        }
        if in_test_mod {
            let opens = cleaned.matches('{').count() as i32;
            let closes = cleaned.matches('}').count() as i32;
            test_brace_depth += opens - closes;
            if test_brace_depth <= 0 {
                in_test_mod = false;
                test_brace_depth = 0;
            }
            continue;
        }

        let (code_part, comment_part) = match cleaned.find("//") {
            Some(pos) => (&cleaned[..pos], &cleaned[pos + 2..]),
            None => (cleaned.as_str(), ""),
        };

        if contains_word_call(code_part, "todo") {
            defects.push(SemanticDefect {
                path: rel_path.to_string(),
                line: line_no,
                kind: "todo_macro".into(),
                snippet: trimmed.chars().take(120).collect(),
            });
        } else if contains_word_call(code_part, "unimplemented") {
            defects.push(SemanticDefect {
                path: rel_path.to_string(),
                line: line_no,
                kind: "unimplemented_macro".into(),
                snippet: trimmed.chars().take(120).collect(),
            });
        } else {
            let cl = comment_part.to_ascii_lowercase();
            if cl.contains("future implementation")
                || cl.contains("placeholder implementation")
                || cl.contains("not yet implemented")
            {
                defects.push(SemanticDefect {
                    path: rel_path.to_string(),
                    line: line_no,
                    kind: "stub_comment".into(),
                    snippet: trimmed.chars().take(120).collect(),
                });
            }
        }
    }

    defects
}

fn validate_no_traversal(p: &Path) -> Result<()> {
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        bail!("path traversal ('..') denied: {}", p.display());
    }
    Ok(())
}

fn collect_source_files(root: &Path, out: &mut Vec<PathBuf>, max_files: usize) {
    if out.len() >= max_files {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut sorted: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    sorted.sort();
    for path in sorted {
        if out.len() >= max_files {
            break;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if meta.is_dir() {
            if SKIP_DIRS.contains(&name) {
                continue;
            }
            collect_source_files(&path, out, max_files);
        } else if meta.is_file() && meta.len() <= MAX_FILE_BYTES {
            out.push(path);
        }
    }
}

fn read_tail_lines(path: &Path, max_lines: usize) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].iter().map(|s| (*s).to_string()).collect()
}

fn cluster_log_line(line: &str) -> Option<&'static str> {
    if line.contains("[STRATEGY_VIOLATION]") {
        Some("STRATEGY_VIOLATION")
    } else if line.contains("[PARSE_FAULT]") {
        Some("PARSE_FAULT")
    } else if line.contains("[HALT_REJECTED") {
        Some("HALT_REJECTED")
    } else if line.contains("[CRITIC VETO]") {
        Some("CRITIC_VETO")
    } else if line.contains("[WRITE_CONFORMANCE_TERMINAL]") {
        Some("WRITE_CONFORMANCE_TERMINAL")
    } else if line.contains(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED) {
        Some("WRITE_CONFORMANCE_FAILED")
    } else if line.contains("[ACTION FAILED]") {
        Some("ACTION_FAILED")
    } else if line.contains("CORTEX INCOMPLETE") {
        Some("CORTEX_INCOMPLETE")
    } else {
        None
    }
}

fn inspect_episodes(path: &Path) -> EpisodeAuditStats {
    let Ok(raw) = fs::read_to_string(path) else {
        return EpisodeAuditStats::default();
    };
    let blank_sig = contract_signature(&[]);
    let mut stats = EpisodeAuditStats::default();
    let mut failing_strats: BTreeMap<String, usize> = BTreeMap::new();

    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(ep) = serde_json::from_str::<Episode>(line) else {
            continue;
        };
        stats.total += 1;
        if ep.objective_embedding.is_empty() {
            stats.empty_embeddings += 1;
        }
        if ep.contract_signature == blank_sig {
            stats.blank_signatures += 1;
        }
        match ep.outcome {
            EpisodeOutcome::Completed => stats.completed += 1,
            EpisodeOutcome::Stalled => {
                stats.stalled += 1;
                *failing_strats.entry(ep.chosen_strategy).or_insert(0) += 1;
            }
            EpisodeOutcome::Vetoed => {
                stats.vetoed += 1;
                *failing_strats.entry(ep.chosen_strategy).or_insert(0) += 1;
            }
            EpisodeOutcome::HaltRejected => {
                stats.halt_rejected += 1;
                *failing_strats.entry(ep.chosen_strategy).or_insert(0) += 1;
            }
        }
    }

    let mut ranked: Vec<(String, usize)> = failing_strats.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.truncate(8);
    stats.top_failing_strategies = ranked;
    stats
}

fn write_research_report(research_dir: &Path, filename: &str, body: &str) -> Result<String> {
    if !filename.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        || filename.contains("..")
    {
        bail!("invalid report filename: {}", filename);
    }
    fs::create_dir_all(research_dir)
        .with_context(|| format!("create {}", research_dir.display()))?;
    let target = research_dir.join(filename);
    fs::write(&target, body).with_context(|| format!("write {}", target.display()))?;
    Ok(target.display().to_string())
}

/// Runs a deterministic self-audit over workspace logs, `.athena/episodes.jsonl`,
/// and Rust production sources (`crates/`, `bins/`, `apps/`).
pub fn audit_mission_diagnostics(
    workspace_root: &Path,
    write_report: bool,
) -> Result<SelfAuditReport> {
    audit_mission_diagnostics_to(workspace_root, Path::new(DEFAULT_RESEARCH_DIR), write_report)
}

pub fn audit_mission_diagnostics_to(
    workspace_root: &Path,
    research_dir: &Path,
    write_report: bool,
) -> Result<SelfAuditReport> {
    let mut failure_clusters: BTreeMap<String, usize> = BTreeMap::new();
    let mut sample_failures = Vec::new();

    for log_name in ["mission_run.log", "daemon.log"] {
        let log_path = workspace_root.join(log_name);
        for line in read_tail_lines(&log_path, MAX_LOG_TAIL_LINES) {
            if let Some(tag) = cluster_log_line(&line) {
                *failure_clusters.entry(tag.to_string()).or_insert(0) += 1;
                if sample_failures.len() < 12 {
                    let preview: String = line.chars().take(160).collect();
                    sample_failures.push(format!("[{}] {}", log_name, preview));
                }
            }
        }
    }

    let episode_stats = inspect_episodes(&workspace_root.join(".athena/episodes.jsonl"));

    let mut rust_files = Vec::new();
    for dir in ["crates", "bins", "apps"] {
        let base = workspace_root.join(dir);
        if base.is_dir() {
            collect_source_files(&base, &mut rust_files, MAX_SCAN_FILES);
        }
    }

    let mut semantic_defects = Vec::new();
    for file in rust_files {
        if file.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let Ok(src) = fs::read_to_string(&file) else {
            continue;
        };
        let rel = file.strip_prefix(workspace_root).unwrap_or(&file).display().to_string();
        semantic_defects.extend(scan_rust_semantic_defects(&rel, &src));
    }

    let mut regression_suggestions = Vec::new();
    if episode_stats.blank_signatures > 0 {
        regression_suggestions.push(
            "Pass non-empty SubgoalContract conditions into episodic::record_outcome_with_signature."
                .into(),
        );
    }
    if episode_stats.empty_embeddings > 0 {
        regression_suggestions.push(
            "Skip persisting blank objective_embedding rows when granite embedder is unreachable."
                .into(),
        );
    }
    if failure_clusters.contains_key("PARSE_FAULT") {
        regression_suggestions.push(
            "Add parse_recovery regression tests covering observed [PARSE_FAULT] envelope shapes."
                .into(),
        );
    }
    if failure_clusters.contains_key("STRATEGY_VIOLATION") {
        regression_suggestions.push(
            "Audit strategy_match rules for top recurring [STRATEGY_VIOLATION] actions.".into(),
        );
    }
    if !semantic_defects.is_empty() {
        regression_suggestions.push(format!(
            "Replace {} unfinished stub markers (`todo!`/`unimplemented!`) with verified implementations.",
            semantic_defects.len()
        ));
    }

    let mut md = String::new();
    md.push_str("# AthenaFusionX Self-Audit Report\n\n");
    md.push_str(&format!("- Workspace: `{}`\n", workspace_root.display()));
    md.push_str(&format!(
        "- Episodes: total={}, completed={}, stalled={}, vetoed={}, halt_rejected={}, blank_sig={}, empty_emb={}\n",
        episode_stats.total,
        episode_stats.completed,
        episode_stats.stalled,
        episode_stats.vetoed,
        episode_stats.halt_rejected,
        episode_stats.blank_signatures,
        episode_stats.empty_embeddings
    ));
    md.push_str(&format!("- Production Rust Semantic Stubs: {}\n\n", semantic_defects.len()));

    md.push_str("## Failure Clusters (Log Tail)\n\n");
    if failure_clusters.is_empty() {
        md.push_str("- None detected in `mission_run.log` / `daemon.log` tail.\n");
    } else {
        for (k, v) in &failure_clusters {
            md.push_str(&format!("- `{}`: {}\n", k, v));
        }
    }

    if !episode_stats.top_failing_strategies.is_empty() {
        md.push_str("\n## Top Failing Episodic Strategies\n\n");
        for (strat, cnt) in &episode_stats.top_failing_strategies {
            md.push_str(&format!("- `{}`: {}\n", strat, cnt));
        }
    }

    if !semantic_defects.is_empty() {
        md.push_str("\n## Semantic Stub Defects\n\n");
        for d in semantic_defects.iter().take(25) {
            md.push_str(&format!("- `{}:{}` [{}] `{}`\n", d.path, d.line, d.kind, d.snippet));
        }
    }

    if !regression_suggestions.is_empty() {
        md.push_str("\n## Recommended Hardening Actions\n\n");
        for s in &regression_suggestions {
            md.push_str(&format!("- {}\n", s));
        }
    }

    let report_path = if write_report {
        Some(write_research_report(research_dir, "SELF_AUDIT_REPORT.md", &md)?)
    } else {
        None
    };

    Ok(SelfAuditReport {
        workspace_root: workspace_root.display().to_string(),
        failure_clusters,
        sample_failures,
        episode_stats,
        semantic_defects,
        regression_suggestions,
        report_path,
        markdown: md,
    })
}

fn sanitize_repo_slug(raw: &str) -> Result<String> {
    let tail = raw.trim().trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let stem = tail.strip_suffix(".git").unwrap_or(tail);
    let slug: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    if slug.is_empty() || slug.chars().all(|c| c == '_') {
        bail!("cannot derive valid repository name from '{}'", raw);
    }
    Ok(slug)
}

fn resolve_or_clone_repo(
    repo_input: &str,
    workspace_root: &Path,
    frameworks_root: &Path,
) -> Result<(String, PathBuf)> {
    let trimmed = repo_input.trim();
    if trimmed.is_empty() {
        bail!("repo input cannot be empty");
    }
    if trimmed.chars().any(|c| c.is_control() || matches!(c, ';' | '&' | '|' | '$' | '`')) {
        bail!("unsafe characters in repo input");
    }

    if trimmed.starts_with("https://") {
        let slug = sanitize_repo_slug(trimmed)?;
        let dest = frameworks_root.join(&slug);
        if !dest.exists() {
            fs::create_dir_all(frameworks_root)
                .with_context(|| format!("create {}", frameworks_root.display()))?;
            let status = Command::new("git")
                .args(["clone", "--depth", "1", trimmed])
                .arg(&dest)
                .status()
                .context("failed to spawn git clone")?;
            if !status.success() {
                bail!("git clone failed with status {}", status);
            }
        }
        return Ok((slug, dest));
    }

    if trimmed.contains("://") {
        bail!("only https:// remote URLs or local directory paths are supported");
    }

    let candidate = Path::new(trimmed);
    validate_no_traversal(candidate)?;
    let resolved = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        let ws_candidate = workspace_root.join(candidate);
        if ws_candidate.exists() {
            ws_candidate
        } else {
            frameworks_root.join(candidate)
        }
    };
    if !resolved.is_dir() {
        bail!("local repository directory not found: {}", resolved.display());
    }
    let slug = sanitize_repo_slug(&resolved.display().to_string())?;
    Ok((slug, resolved))
}

fn classify_domain(rel_path_lower: &str, line_lower: &str) -> &'static str {
    let hay = format!("{} {}", rel_path_lower, line_lower);
    if hay.contains("mcp") || hay.contains("tool") {
        "tools_mcp"
    } else if hay.contains("sandbox") || hay.contains("worktree") || hay.contains("wasm") {
        "sandbox_isolation"
    } else if hay.contains("memory")
        || hay.contains("embed")
        || hay.contains("vector")
        || hay.contains("rag")
    {
        "memory_retrieval"
    } else if hay.contains("graph")
        || hay.contains("workflow")
        || hay.contains("dag")
        || hay.contains("agent")
    {
        "workflow_dag"
    } else if hay.contains("verify")
        || hay.contains("eval")
        || hay.contains("critic")
        || hay.contains("audit")
    {
        "verification_eval"
    } else if hay.contains("provider") || hay.contains("model") || hay.contains("router") {
        "provider_routing"
    } else if hay.contains("stream") || hay.contains("tui") || hay.contains("ws") {
        "streaming_tui"
    } else {
        "core_runtime"
    }
}

fn ident_after(line: &str, kw: &str) -> Option<String> {
    let rest = line.trim_start().strip_prefix(kw)?;
    if !rest.chars().next().is_some_and(|c| c.is_whitespace()) {
        return None;
    }
    let ident: String =
        rest.trim_start().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    if ident.is_empty() {
        None
    } else {
        Some(ident)
    }
}

fn collect_cargo_deps(cargo_toml: &Path, deps: &mut BTreeSet<String>) {
    let Ok(raw) = fs::read_to_string(cargo_toml) else {
        return;
    };
    let mut in_deps = false;
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_deps = t == "[dependencies]" || t == "[workspace.dependencies]";
            continue;
        }
        if !in_deps || t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((k, _)) = t.split_once('=') {
            let name = k.trim();
            if !name.is_empty() {
                deps.insert(name.to_string());
            }
        }
    }
}

fn extract_symbols_from_file(
    rel: &str,
    ext: &str,
    content: &str,
    out: &mut Vec<RepoSymbolItem>,
    domain_counts: &mut BTreeMap<String, usize>,
) {
    let rel_lower = rel.to_ascii_lowercase();
    for (idx, raw) in content.lines().enumerate() {
        let t = raw.trim();
        let extracted = if ext == "rs" {
            ident_after(t, "pub trait")
                .map(|n| ("trait", n))
                .or_else(|| ident_after(t, "pub struct").map(|n| ("struct", n)))
                .or_else(|| ident_after(t, "pub enum").map(|n| ("enum", n)))
                .or_else(|| ident_after(t, "pub async fn").map(|n| ("async fn", n)))
                .or_else(|| ident_after(t, "pub fn").map(|n| ("fn", n)))
        } else {
            ident_after(t, "class")
                .map(|n| ("class", n))
                .or_else(|| ident_after(t, "async def").map(|n| ("async def", n)))
                .or_else(|| ident_after(t, "def").map(|n| ("def", n)))
        };
        if let Some((kind, name)) = extracted {
            if name.starts_with('_') {
                continue;
            }
            let dom = classify_domain(&rel_lower, &t.to_ascii_lowercase());
            *domain_counts.entry(dom.to_string()).or_insert(0) += 1;
            out.push(RepoSymbolItem {
                kind: kind.to_string(),
                name,
                file: rel.to_string(),
                line: idx + 1,
                domain: dom.to_string(),
            });
        }
    }
}

fn discover_athena_targets(workspace_root: &Path) -> Vec<String> {
    let mut targets = Vec::new();
    for dir in ["crates", "apps", "algorithms"] {
        let base = workspace_root.join(dir);
        if let Ok(entries) = fs::read_dir(&base) {
            for e in entries.flatten() {
                if e.path().is_dir() {
                    if let Some(name) = e.file_name().to_str() {
                        targets.push(format!("{}/{}", dir, name));
                    }
                }
            }
        }
    }
    targets.sort();
    targets
}

/// Inspects an external local or HTTPS repository, indexes Rust/Python patterns,
/// maps them against AthenaFusionX modules, and emits an adoption plan + directive.
pub fn examine_external_repo(
    repo_input: &str,
    focus: &str,
    workspace_root: &Path,
    write_report: bool,
) -> Result<RepoAdoptionReport> {
    let frameworks_root = Path::new(DEFAULT_RESEARCH_DIR).join("external-frameworks");
    examine_external_repo_with_roots(
        repo_input,
        focus,
        workspace_root,
        &frameworks_root,
        Path::new(DEFAULT_RESEARCH_DIR),
        write_report,
    )
}

fn symbol_kind_priority(kind: &str) -> u8 {
    if kind == "trait" {
        0
    } else if kind == "struct" || kind == "class" {
        1
    } else {
        2
    }
}

fn match_athena_adoption_crates(
    workspace_root: &Path,
    domain_counts: &BTreeMap<String, usize>,
    focus_lower: &str,
) -> Vec<String> {
    let athena_targets = discover_athena_targets(workspace_root);
    let mut matched = Vec::new();
    for target in &athena_targets {
        let tail = target.rsplit('/').next().unwrap_or("");
        if domain_counts.keys().any(|d| d.contains("mcp") && tail.contains("ast"))
            || tail == "runtime_core"
            || tail == "external_code_intelligence"
            || (!focus_lower.is_empty() && tail.contains(focus_lower))
        {
            matched.push(target.clone());
        }
    }
    matched.truncate(10);
    matched
}

#[allow(clippy::too_many_arguments)]
fn format_adoption_markdown(
    repo_name: &str,
    repo_dir: &Path,
    focus_label: &str,
    files_len: usize,
    rust_files: usize,
    python_files: usize,
    test_files: usize,
    dependencies: &[String],
    domain_counts: &BTreeMap<String, usize>,
    symbol_bullets: &[String],
    recommended_directive: &str,
) -> String {
    let mut md = String::new();
    md.push_str(&format!("# External Adoption Analysis: `{}`\n\n", repo_name));
    md.push_str(&format!("- Path: `{}`\n", repo_dir.display()));
    md.push_str(&format!("- Focus: `{}`\n", focus_label));
    md.push_str(&format!(
        "- Scanned: {} files ({} Rust, {} Python, {} test files)\n",
        files_len, rust_files, python_files, test_files
    ));
    if !dependencies.is_empty() {
        md.push_str(&format!("- Dependencies: `{}`\n", dependencies.join("`, `")));
    }
    md.push_str("\n## Domain Signal Breakdown\n\n");
    for (dom, cnt) in domain_counts {
        md.push_str(&format!("- `{}`: {} symbols\n", dom, cnt));
    }
    md.push_str("\n## Top Candidate Symbols\n\n");
    for line in symbol_bullets {
        md.push_str(line);
    }
    md.push_str("\n## Recommended Scoped Mission Directive\n\n");
    md.push_str(&format!("```text\n{}\n```\n", recommended_directive));
    md
}

pub fn examine_external_repo_with_roots(
    repo_input: &str,
    focus: &str,
    workspace_root: &Path,
    frameworks_root: &Path,
    research_dir: &Path,
    write_report: bool,
) -> Result<RepoAdoptionReport> {
    let (repo_name, repo_dir) = resolve_or_clone_repo(repo_input, workspace_root, frameworks_root)?;
    let mut files = Vec::new();
    collect_source_files(&repo_dir, &mut files, MAX_SCAN_FILES);

    let (mut rust_files, mut python_files, mut test_files) = (0usize, 0usize, 0usize);
    let mut deps = BTreeSet::new();
    let mut symbols = Vec::new();
    let mut domain_counts = BTreeMap::new();

    for file in &files {
        let rel = file.strip_prefix(&repo_dir).unwrap_or(file).display().to_string();
        if file.file_name().and_then(|n| n.to_str()) == Some("Cargo.toml") {
            collect_cargo_deps(file, &mut deps);
            continue;
        }
        let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext != "rs" && ext != "py" {
            continue;
        }
        if ext == "rs" {
            rust_files += 1;
        } else {
            python_files += 1;
        }
        if rel.contains("test") || rel.contains("tests/") {
            test_files += 1;
        }
        if let Ok(content) = fs::read_to_string(file) {
            extract_symbols_from_file(&rel, ext, &content, &mut symbols, &mut domain_counts);
        }
    }

    let focus_lower = focus.trim().to_ascii_lowercase();
    let matches_focus = |name: &str, file: &str, domain: &str| {
        !focus_lower.is_empty()
            && (name.to_ascii_lowercase().contains(&focus_lower)
                || file.to_ascii_lowercase().contains(&focus_lower)
                || domain.contains(&focus_lower))
    };
    symbols.sort_by(|a, b| {
        let a_focus = matches_focus(&a.name, &a.file, &a.domain);
        let b_focus = matches_focus(&b.name, &b.file, &b.domain);
        b_focus
            .cmp(&a_focus)
            .then_with(|| symbol_kind_priority(&a.kind).cmp(&symbol_kind_priority(&b.kind)))
            .then_with(|| a.file.cmp(&b.file))
            .then_with(|| a.line.cmp(&b.line))
    });
    symbols.truncate(24);

    let matched_athena_crates =
        match_athena_adoption_crates(workspace_root, &domain_counts, &focus_lower);
    let focus_label = if focus.trim().is_empty() {
        "architecture & reusable traits".to_string()
    } else {
        focus.trim().to_string()
    };
    let sample_files: Vec<String> =
        symbols.iter().take(3).map(|s| format!("{}/{}", repo_dir.display(), s.file)).collect();
    let sample_list = if sample_files.is_empty() {
        repo_dir.display().to_string()
    } else {
        sample_files.join(", ")
    };
    let recommended_directive = format!(
        "Read the adopted pattern candidates in {} (focus: {}). Inspect crates/runtime_core/src/self_evolution.rs and propose minimal modular Rust integration + unit tests verified in a shadow worktree without touching unrelated modules.",
        sample_list, focus_label
    );

    let dependencies: Vec<String> = deps.into_iter().take(25).collect();
    let symbol_bullets: Vec<String> = symbols
        .iter()
        .map(|s| format!("- `[{}]` `{} {}` (`{}:{}`)\n", s.domain, s.kind, s.name, s.file, s.line))
        .collect();
    let md = format_adoption_markdown(
        &repo_name,
        &repo_dir,
        &focus_label,
        files.len(),
        rust_files,
        python_files,
        test_files,
        &dependencies,
        &domain_counts,
        &symbol_bullets,
        &recommended_directive,
    );

    let report_path = if write_report {
        Some(write_research_report(research_dir, &format!("ADOPTION_{}.md", repo_name), &md)?)
    } else {
        None
    };

    Ok(RepoAdoptionReport {
        repo_name,
        repo_path: repo_dir.display().to_string(),
        focus: focus_label,
        files_scanned: files.len(),
        rust_files,
        python_files,
        test_files,
        dependencies,
        domain_counts,
        matched_athena_crates,
        top_symbols: symbols,
        recommended_directive,
        report_path,
        markdown: md,
    })
}

struct WorktreeGuard {
    repo_root: PathBuf,
    worktree_dir: PathBuf,
}

impl Drop for WorktreeGuard {
    fn drop(&mut self) {
        let _ = Command::new("git")
            .arg("-C")
            .arg(&self.repo_root)
            .args(["worktree", "remove", "--force"])
            .arg(&self.worktree_dir)
            .output();
        if self.worktree_dir.exists() {
            let _ = fs::remove_dir_all(&self.worktree_dir);
        }
        let _ =
            Command::new("git").arg("-C").arg(&self.repo_root).args(["worktree", "prune"]).output();
    }
}

fn tail_text(bytes: &[u8], max_lines: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

/// Runs verification in a detached `/tmp/athx-shadow-*` git worktree created from
/// `HEAD`, overlaying any explicit relative file paths, rejecting semantic stubs
/// before compiling, and automatically removing the worktree on drop.
pub fn verify_in_shadow_worktree(
    repo_root: &Path,
    overlay_rel_paths: &[String],
    cmd: ShadowVerifyCommand,
) -> Result<ShadowVerifyResult> {
    let started = Instant::now();
    let shadow_dir = std::env::temp_dir().join(format!("athx-shadow-{}", Uuid::new_v4()));

    let add_out = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["worktree", "add", "--detach"])
        .arg(&shadow_dir)
        .arg("HEAD")
        .output()
        .context("failed to run git worktree add")?;

    if !add_out.status.success() {
        bail!("git worktree add failed: {}", String::from_utf8_lossy(&add_out.stderr));
    }

    let _guard =
        WorktreeGuard { repo_root: repo_root.to_path_buf(), worktree_dir: shadow_dir.clone() };

    let mut stub_defects = Vec::new();
    for rel in overlay_rel_paths {
        let rel_path = Path::new(rel);
        if rel_path.is_absolute() {
            bail!("overlay path must be relative: {}", rel);
        }
        validate_no_traversal(rel_path)?;
        let src = repo_root.join(rel_path);
        let dst = shadow_dir.join(rel_path);
        if src.is_file() {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&src, &dst)
                .with_context(|| format!("copy overlay {} -> {}", src.display(), dst.display()))?;
            if dst.extension().and_then(|e| e.to_str()) == Some("rs") {
                let code = fs::read_to_string(&dst)?;
                stub_defects.extend(scan_rust_semantic_defects(rel, &code));
            }
        }
    }

    let (args, command_label): (Vec<String>, String) = match &cmd {
        ShadowVerifyCommand::CargoCheckWorkspace => {
            (vec!["check".into(), "--workspace".into()], "cargo check --workspace".into())
        }
        ShadowVerifyCommand::CargoCheckPackage(pkg) => {
            (vec!["check".into(), "-p".into(), pkg.clone()], format!("cargo check -p {}", pkg))
        }
        ShadowVerifyCommand::CargoTestLibPackage(pkg) => (
            vec!["test".into(), "-p".into(), pkg.clone(), "--lib".into()],
            format!("cargo test -p {} --lib", pkg),
        ),
    };

    if !stub_defects.is_empty() {
        return Ok(ShadowVerifyResult {
            passed: false,
            worktree_path: shadow_dir.display().to_string(),
            command_label,
            exit_code: 2,
            duration_ms: started.elapsed().as_millis(),
            stub_defects,
            stdout_tail: String::new(),
            stderr_tail: "Blocked by semantic stub gate prior to compilation.".into(),
        });
    }

    let cargo_out = Command::new("cargo")
        .current_dir(&shadow_dir)
        .args(&args)
        .output()
        .with_context(|| format!("failed to execute {}", command_label))?;

    Ok(ShadowVerifyResult {
        passed: cargo_out.status.success(),
        worktree_path: shadow_dir.display().to_string(),
        command_label,
        exit_code: cargo_out.status.code().unwrap_or(-1),
        duration_ms: started.elapsed().as_millis(),
        stub_defects,
        stdout_tail: tail_text(&cargo_out.stdout, 40),
        stderr_tail: tail_text(&cargo_out.stderr, 40),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn semantic_stub_scanner_ignores_strings_and_cfg_test_but_flags_prod_stubs() {
        let src = r#"
pub fn real_fn() -> &'static str {
    let example = "do not flag todo!(\"x\") inside strings";
    example
}

pub fn incomplete_fn() {
    todo!("wire me up")
}

pub fn future_stub() {
    // Future implementation goes here
}

#[cfg(test)]
mod tests {
    #[test]
    fn inside_test_is_ignored() {
        todo!("test scaffold");
    }
}
"#;
        let defects = scan_rust_semantic_defects("crates/demo/src/lib.rs", src);
        assert_eq!(defects.len(), 2, "got defects: {:?}", defects);
        assert_eq!(defects[0].kind, "todo_macro");
        assert_eq!(defects[1].kind, "stub_comment");
    }

    #[test]
    fn audit_mines_logs_episodes_and_stubs_cleanly() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join(".athena")).unwrap();
        fs::create_dir_all(root.join("crates/sample/src")).unwrap();
        fs::create_dir_all(root.join("research")).unwrap();

        fs::write(
            root.join("mission_run.log"),
            "ok line\n[PARSE_FAULT] bad json\n[STRATEGY_VIOLATION] mismatch\n",
        )
        .unwrap();
        fs::write(
            root.join(".athena/episodes.jsonl"),
            serde_json::to_string(&Episode {
                objective_embedding: vec![],
                contract_signature: contract_signature(&[]),
                chosen_strategy: "read_file:a.rs".into(),
                outcome: EpisodeOutcome::Stalled,
                node_id: "n1".into(),
            })
            .unwrap()
                + "\n",
        )
        .unwrap();
        fs::write(root.join("crates/sample/src/lib.rs"), "pub fn bad() { unimplemented!() }\n")
            .unwrap();

        let report = audit_mission_diagnostics_to(root, &root.join("research"), true).unwrap();
        assert_eq!(report.failure_clusters.get("PARSE_FAULT"), Some(&1));
        assert_eq!(report.failure_clusters.get("STRATEGY_VIOLATION"), Some(&1));
        assert_eq!(report.episode_stats.stalled, 1);
        assert_eq!(report.episode_stats.blank_signatures, 1);
        assert_eq!(report.semantic_defects.len(), 1);
        assert!(root.join("research/SELF_AUDIT_REPORT.md").is_file());
    }

    #[test]
    fn external_repo_examiner_indexes_rust_and_python_and_rejects_traversal() {
        let tmp = TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        let ext = tmp.path().join("ext_sandbox");
        let research = tmp.path().join("research");
        fs::create_dir_all(ws.join("crates/runtime_core")).unwrap();
        fs::create_dir_all(ext.join("src")).unwrap();
        fs::write(ext.join("Cargo.toml"), "[dependencies]\ntokio = \"1\"\nrmcp = \"0.1\"\n")
            .unwrap();
        fs::write(
            ext.join("src/mcp_bridge.rs"),
            "pub trait ToolExecutor {}\npub struct McpBridge;\n",
        )
        .unwrap();
        fs::write(ext.join("agent.py"), "class SandboxRunner:\n    pass\n").unwrap();

        let rep = examine_external_repo_with_roots(
            &ext.display().to_string(),
            "mcp",
            &ws,
            &research.join("external-frameworks"),
            &research,
            true,
        )
        .unwrap();
        assert_eq!(rep.rust_files, 1);
        assert_eq!(rep.python_files, 1);
        assert!(rep.dependencies.contains(&"rmcp".to_string()));
        assert!(rep.top_symbols.iter().any(|s| s.name == "ToolExecutor"));
        assert!(rep.top_symbols.iter().any(|s| s.name == "SandboxRunner"));
        assert!(rep.report_path.is_some());

        let bad = examine_external_repo_with_roots(
            "../escape",
            "",
            &ws,
            &research.join("external-frameworks"),
            &research,
            false,
        );
        assert!(bad.is_err());
    }

    #[test]
    fn shadow_worktree_blocks_stubs_and_runs_cleanly_with_raii_cleanup() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("mini_repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"mini_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(repo.join("src/lib.rs"), "pub fn add(a: i32, b: i32) -> i32 { a + b }\n")
            .unwrap();

        for args in [
            vec!["init"],
            vec!["config", "user.email", "test@athena.local"],
            vec!["config", "user.name", "Athena Test"],
            vec!["add", "."],
            vec!["commit", "-m", "init"],
        ] {
            let st = Command::new("git").current_dir(&repo).args(&args).status().unwrap();
            assert!(st.success(), "git {:?} failed", args);
        }

        // Write a dirty working-tree stub overlay and ensure gate rejects + cleans up worktree.
        fs::write(repo.join("src/lib.rs"), "pub fn add(a: i32, b: i32) -> i32 { todo!() }\n")
            .unwrap();
        let res = verify_in_shadow_worktree(
            &repo,
            &["src/lib.rs".into()],
            ShadowVerifyCommand::CargoCheckWorkspace,
        )
        .unwrap();
        assert!(!res.passed);
        assert_eq!(res.stub_defects.len(), 1);
        assert!(!Path::new(&res.worktree_path).exists());

        // Clean implementation compiles inside isolated shadow worktree and cleans up.
        fs::write(
            repo.join("src/lib.rs"),
            "pub fn add(a: i32, b: i32) -> i32 { a + b }\n#[cfg(test)]\nmod t { #[test] fn ok() { assert_eq!(super::add(1,2), 3); } }\n",
        )
        .unwrap();
        let ok_res = verify_in_shadow_worktree(
            &repo,
            &["src/lib.rs".into()],
            ShadowVerifyCommand::CargoTestLibPackage("mini_demo".into()),
        )
        .unwrap();
        assert!(ok_res.passed, "stderr: {}", ok_res.stderr_tail);
        assert!(!Path::new(&ok_res.worktree_path).exists());
    }
}
