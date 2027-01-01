use super::audit::{collect_source_files, validate_no_traversal, write_research_report};
use super::types::{RepoAdoptionReport, RepoSymbolItem};
use std::collections::BTreeMap;

use super::{DEFAULT_RESEARCH_DIR, MAX_SCAN_FILES};
use anyhow::{bail, Context, Result};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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
