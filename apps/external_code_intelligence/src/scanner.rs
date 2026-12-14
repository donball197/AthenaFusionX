use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{validate_no_parent_traversal, IntelError, ScanConfig, SymlinkPolicy};
use crate::parser::{analyze_rust_source, parse_cargo_toml, CargoSummary, DOMAINS};

#[derive(Debug, Clone)]
pub struct RepoReport {
    pub name: String,
    pub path: String,
    pub git_head: Option<String>,
    pub cargo_manifests: usize,
    pub root_package: Option<String>,
    pub root_version: Option<String>,
    pub edition: Option<String>,
    pub workspace_members: Vec<String>,
    pub unique_dependencies: Vec<String>,
    pub rs_files_scanned: usize,
    pub skipped_oversized_files: usize,
    pub skipped_symlinks: usize,
    pub truncated_file_cap: bool,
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
    pub domain_scores: BTreeMap<String, usize>,
}

#[derive(Debug, Clone)]
pub struct IntelligenceIndex {
    pub scan_root: String,
    pub repos: Vec<RepoReport>,
    pub total_repos: usize,
    pub total_rs_files: usize,
    pub total_code_lines: usize,
}

const SKIP_DIRS: &[&str] = &["target", ".git", "node_modules", "__pycache__", ".venv", "venv"];

fn collect_files_recursive(
    root_canon: &Path,
    dir: &Path,
    cfg: &ScanConfig,
    cargo_files: &mut Vec<PathBuf>,
    rs_files: &mut Vec<PathBuf>,
    skipped_symlinks: &mut usize,
    truncated_file_cap: &mut bool,
) -> Result<(), IntelError> {
    if rs_files.len() >= cfg.max_files_per_repo {
        *truncated_file_cap = true;
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| IntelError::Io(format!("read_dir `{}`: {e}", dir.display())))?
        .filter_map(|res| res.ok().map(|e| e.path()))
        .collect();
    entries.sort();

    for path in entries {
        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
            if SKIP_DIRS.contains(&name) {
                continue;
            }
        }
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| IntelError::Io(format!("metadata `{}`: {e}", path.display())))?;

        if meta.file_type().is_symlink() {
            match fs::canonicalize(&path) {
                Ok(target_canon) => {
                    if !target_canon.starts_with(root_canon) {
                        match cfg.symlink_policy {
                            SymlinkPolicy::RejectOutsideRoot => {
                                return Err(IntelError::SecurityViolation(format!(
                                    "symlink `{}` escapes scan root `{}` -> `{}`",
                                    path.display(),
                                    root_canon.display(),
                                    target_canon.display()
                                )));
                            }
                            SymlinkPolicy::SkipOutsideRoot => {
                                *skipped_symlinks += 1;
                                continue;
                            }
                        }
                    }
                    // Safe internal symlink; avoid recursive dir loops by not descending dir symlinks
                    if target_canon.is_file() {
                        if target_canon.file_name().and_then(|s| s.to_str()) == Some("Cargo.toml") {
                            cargo_files.push(path);
                        } else if target_canon.extension().and_then(|s| s.to_str()) == Some("rs") {
                            if rs_files.len() >= cfg.max_files_per_repo {
                                *truncated_file_cap = true;
                                return Ok(());
                            }
                            rs_files.push(path);
                        }
                    }
                }
                Err(_) => {
                    match cfg.symlink_policy {
                        SymlinkPolicy::RejectOutsideRoot => {
                            return Err(IntelError::SecurityViolation(format!(
                                "dangling or unresolvable symlink `{}` rejected",
                                path.display()
                            )));
                        }
                        SymlinkPolicy::SkipOutsideRoot => {
                            *skipped_symlinks += 1;
                        }
                    }
                }
            }
            continue;
        }

        if meta.is_dir() {
            collect_files_recursive(
                root_canon,
                &path,
                cfg,
                cargo_files,
                rs_files,
                skipped_symlinks,
                truncated_file_cap,
            )?;
        } else if meta.is_file() {
            if path.file_name().and_then(|s| s.to_str()) == Some("Cargo.toml") {
                cargo_files.push(path);
            } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
                if rs_files.len() >= cfg.max_files_per_repo {
                    *truncated_file_cap = true;
                    return Ok(());
                }
                rs_files.push(path);
            }
        }
    }
    Ok(())
}

fn read_git_head(repo_dir: &Path) -> Option<String> {
    let head = repo_dir.join(".git/HEAD");
    let raw = fs::read_to_string(&head).ok()?;
    let trimmed = raw.trim();
    if let Some(ref_path) = trimmed.strip_prefix("ref: ") {
        let resolved = repo_dir.join(".git").join(ref_path.trim());
        if let Ok(sha) = fs::read_to_string(resolved) {
            return Some(sha.trim().chars().take(12).collect());
        }
        return Some(trimmed.to_string());
    }
    Some(trimmed.chars().take(12).collect())
}

pub fn scan_repo(repo_dir: &Path, cfg: &ScanConfig) -> Result<RepoReport, IntelError> {
    validate_no_parent_traversal(repo_dir)?;
    if !repo_dir.exists() {
        return Err(IntelError::InvalidInput(format!(
            "repository path `{}` does not exist",
            repo_dir.display()
        )));
    }
    if !repo_dir.is_dir() {
        return Err(IntelError::InvalidInput(format!(
            "repository path `{}` is not a directory",
            repo_dir.display()
        )));
    }
    let repo_canon = fs::canonicalize(repo_dir)
        .map_err(|e| IntelError::Io(format!("canonicalize `{}`: {e}", repo_dir.display())))?;

    let mut cargo_files = Vec::new();
    let mut rs_files = Vec::new();
    let mut skipped_symlinks = 0usize;
    let mut truncated_file_cap = false;

    collect_files_recursive(
        &repo_canon,
        &repo_canon,
        cfg,
        &mut cargo_files,
        &mut rs_files,
        &mut skipped_symlinks,
        &mut truncated_file_cap,
    )?;

    let mut root_cargo = CargoSummary::default();
    let root_manifest = repo_canon.join("Cargo.toml");
    if root_manifest.is_file() {
        if let Ok(content) = fs::read_to_string(&root_manifest) {
            root_cargo = parse_cargo_toml(&content);
        }
    }

    let mut deps = BTreeSet::new();
    for cf in &cargo_files {
        if let Ok(meta) = fs::metadata(cf) {
            if meta.len() > cfg.max_file_bytes as u64 {
                continue;
            }
        }
        if let Ok(raw) = fs::read(cf) {
            let text = String::from_utf8_lossy(&raw);
            let parsed = parse_cargo_toml(&text);
            for d in parsed.dependencies {
                deps.insert(d);
            }
        }
    }

    let mut report = RepoReport {
        name: repo_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string(),
        path: repo_canon.display().to_string(),
        git_head: read_git_head(&repo_canon),
        cargo_manifests: cargo_files.len(),
        root_package: root_cargo.package_name,
        root_version: root_cargo.package_version,
        edition: root_cargo.edition,
        workspace_members: root_cargo.workspace_members,
        unique_dependencies: deps.into_iter().collect(),
        rs_files_scanned: 0,
        skipped_oversized_files: 0,
        skipped_symlinks,
        truncated_file_cap,
        total_lines: 0,
        code_lines: 0,
        comment_lines: 0,
        pub_traits: 0,
        pub_structs: 0,
        pub_enums: 0,
        pub_fns: 0,
        pub_async_fns: 0,
        test_fns: 0,
        unsafe_occurrences: 0,
        sample_traits: Vec::new(),
        sample_structs: Vec::new(),
        domain_scores: DOMAINS.iter().map(|d| ((*d).to_string(), 0usize)).collect(),
    };

    let mut trait_samples = BTreeSet::new();
    let mut struct_samples = BTreeSet::new();

    for rf in rs_files {
        let meta = match fs::metadata(&rf) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.len() > cfg.max_file_bytes as u64 {
            report.skipped_oversized_files += 1;
            continue;
        }
        let raw = match fs::read(&rf) {
            Ok(b) => b,
            Err(_) => continue,
        };
        let content = String::from_utf8_lossy(&raw);
        let rel = rf
            .strip_prefix(&repo_canon)
            .unwrap_or(&rf)
            .display()
            .to_string();
        let metrics = analyze_rust_source(&rel, &content);
        report.rs_files_scanned += 1;
        report.total_lines += metrics.total_lines;
        report.code_lines += metrics.code_lines;
        report.comment_lines += metrics.comment_lines;
        report.pub_traits += metrics.pub_traits;
        report.pub_structs += metrics.pub_structs;
        report.pub_enums += metrics.pub_enums;
        report.pub_fns += metrics.pub_fns;
        report.pub_async_fns += metrics.pub_async_fns;
        report.test_fns += metrics.test_fns;
        report.unsafe_occurrences += metrics.unsafe_occurrences;
        for (dom, count) in metrics.domain_hits {
            *report.domain_scores.entry(dom.to_string()).or_insert(0) += count;
        }
        for t in metrics.sample_traits {
            if trait_samples.len() < 16 {
                trait_samples.insert(t);
            }
        }
        for s in metrics.sample_structs {
            if struct_samples.len() < 16 {
                struct_samples.insert(s);
            }
        }
    }

    report.sample_traits = trait_samples.into_iter().collect();
    report.sample_structs = struct_samples.into_iter().collect();
    Ok(report)
}

pub fn scan_root_directory(cfg: &ScanConfig) -> Result<IntelligenceIndex, IntelError> {
    validate_no_parent_traversal(&cfg.root)?;
    if !cfg.root.exists() {
        return Err(IntelError::InvalidInput(format!(
            "scan root `{}` does not exist",
            cfg.root.display()
        )));
    }
    if !cfg.root.is_dir() {
        return Err(IntelError::InvalidInput(format!(
            "scan root `{}` is not a directory",
            cfg.root.display()
        )));
    }
    let root_canon = fs::canonicalize(&cfg.root)
        .map_err(|e| IntelError::Io(format!("canonicalize `{}`: {e}", cfg.root.display())))?;

    let mut subdirs: Vec<PathBuf> = fs::read_dir(&root_canon)
        .map_err(|e| IntelError::Io(format!("read_dir `{}`: {e}", root_canon.display())))?
        .filter_map(|res| res.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .map(|n| !n.starts_with('.') && !SKIP_DIRS.contains(&n))
                .unwrap_or(false)
        })
        .collect();
    subdirs.sort();

    // Support both parent-of-repos layout and single-repo layout cleanly.
    let targets: Vec<PathBuf> = if root_canon.join("Cargo.toml").is_file() {
        vec![root_canon.clone()]
    } else {
        let mut repos_only = Vec::new();
        for p in subdirs {
            let meta = fs::symlink_metadata(&p)
                .map_err(|e| IntelError::Io(format!("metadata `{}`: {e}", p.display())))?;
            if meta.file_type().is_symlink() {
                let target_canon = fs::canonicalize(&p).map_err(|_| {
                    IntelError::SecurityViolation(format!(
                        "dangling repo symlink `{}`",
                        p.display()
                    ))
                })?;
                if !target_canon.starts_with(&root_canon)
                    && cfg.symlink_policy == SymlinkPolicy::RejectOutsideRoot
                {
                    return Err(IntelError::SecurityViolation(format!(
                        "repo symlink `{}` escapes scan root",
                        p.display()
                    )));
                }
            }
            if p.is_dir() {
                repos_only.push(p);
            }
        }
        repos_only
    };

    if targets.is_empty() {
        return Err(IntelError::InvalidInput(format!(
            "no repositories found under `{}`",
            root_canon.display()
        )));
    }

    let mut repos = Vec::with_capacity(targets.len());
    let mut total_rs_files = 0usize;
    let mut total_code_lines = 0usize;
    for dir in targets {
        let rep = scan_repo(&dir, cfg)?;
        total_rs_files += rep.rs_files_scanned;
        total_code_lines += rep.code_lines;
        repos.push(rep);
    }

    Ok(IntelligenceIndex {
        scan_root: root_canon.display().to_string(),
        total_repos: repos.len(),
        total_rs_files,
        total_code_lines,
        repos,
    })
}
