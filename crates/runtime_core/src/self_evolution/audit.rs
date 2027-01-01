use super::semantic_scanner::scan_rust_semantic_defects;
use super::types::{EpisodeAuditStats, SelfAuditReport};
use super::{DEFAULT_RESEARCH_DIR, MAX_FILE_BYTES, MAX_LOG_TAIL_LINES, MAX_SCAN_FILES, SKIP_DIRS};
use crate::episodic::{contract_signature, Episode, EpisodeOutcome};
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub(super) fn validate_no_traversal(p: &Path) -> Result<()> {
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        bail!("path traversal ('..') denied: {}", p.display());
    }
    Ok(())
}

pub(super) fn collect_source_files(root: &Path, out: &mut Vec<PathBuf>, max_files: usize) {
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

pub(super) fn write_research_report(research_dir: &Path, filename: &str, body: &str) -> Result<String> {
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
