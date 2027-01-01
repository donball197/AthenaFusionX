mod ast_entities;
mod manifests;
mod markdown;
mod types;

pub use types::*;

use ast_entities::{discover_entities, discover_functions};
use crate::polyglot::{SupportedLanguage, TreeSitterParseStatus};
use anyhow::{Context, Result};
use manifests::{is_ignored, is_manifest, load_workspace_dependencies, parse_cargo_manifest, relative_path, workspace_dependency};
use markdown::render_markdown;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use walkdir::WalkDir;

pub fn run_study_report(root: &Path) -> Result<StudyReport> {
    let root = root
        .canonicalize()
        .with_context(|| format!("Cannot resolve study path: {}", root.display()))?;

    if !root.is_dir() {
        anyhow::bail!("Study path is not a directory: {}", root.display());
    }

    build_study_report(&root)
}

fn build_study_report(root: &Path) -> Result<StudyReport> {
    let workspace_dependencies = load_workspace_dependencies(root);

    let mut report = StudyReport {
        schema_version: 1,
        root: root.display().to_string(),
        files: Vec::new(),
        functions: Vec::new(),
        entities: Vec::new(),
        language_counts: BTreeMap::new(),
        tree_sitter_diagnostics: Vec::new(),
        read_failures: Vec::new(),
        manifests: Vec::new(),
        manifest_details: Vec::new(),
    };

    for entry in WalkDir::new(root).follow_links(false).into_iter().filter_map(|entry| entry.ok()) {
        let path = entry.path();

        if !path.is_file() {
            continue;
        }

        if is_ignored(path) {
            continue;
        }

        if is_manifest(path) {
            let relative = relative_path(root, path);
            report.manifests.push(relative.clone());

            if path.file_name().and_then(|name| name.to_str()) == Some("Cargo.toml") {
                if let Ok(source) = fs::read_to_string(path) {
                    if let Some(mut manifest) = parse_cargo_manifest(&source, &relative) {
                        for dependency in &mut manifest.dependencies {
                            if dependency.workspace {
                                dependency.workspace_resolved = workspace_dependencies
                                    .get(&dependency.name)
                                    .and_then(workspace_dependency);
                            }
                        }

                        report.manifest_details.push(manifest);
                    }
                }
            }
        }

        let Some(language) = SupportedLanguage::from_path(path) else {
            continue;
        };

        let language_name = format!("{language:?}");

        let source = match fs::read_to_string(path) {
            Ok(source) => source,
            Err(error) => {
                report.read_failures.push(ReadFailure {
                    path: relative_path(root, path),
                    error: error.to_string(),
                });
                continue;
            }
        };

        let parse_status = match language.tree_sitter_parse_status(&source) {
            TreeSitterParseStatus::Clean => ParseStatus::Clean,
            TreeSitterParseStatus::TreeSitterError => ParseStatus::TreeSitterError,
            TreeSitterParseStatus::ParserUnavailable => ParseStatus::ParserUnavailable,
            TreeSitterParseStatus::NoParseTree => ParseStatus::NoParseTree,
        };

        if !matches!(parse_status, ParseStatus::Clean) {
            report.tree_sitter_diagnostics.push(TreeSitterDiagnostic {
                path: relative_path(root, path),
                language: language_name.clone(),
            });
        }

        *report.language_counts.entry(language_name.clone()).or_insert(0) += 1;

        let relative = relative_path(root, path);

        if matches!(parse_status, ParseStatus::Clean) {
            report.functions.extend(discover_functions(&source, language, &relative));

            report.entities.extend(discover_entities(&source, language, &relative));
        }

        report.files.push(StudyFile {
            path: relative,
            language: language_name,
            bytes: source.len(),
            lines: source.lines().count(),
            parse_status,
        });
    }

    report.files.sort_by(|a, b| a.path.cmp(&b.path));
    report.functions.sort_by(|a, b| {
        (a.path.as_str(), a.start_line, a.name.as_str()).cmp(&(
            b.path.as_str(),
            b.start_line,
            b.name.as_str(),
        ))
    });
    report.entities.sort_by(|a, b| {
        (a.path.as_str(), a.start_line, a.kind.as_str(), a.name.as_str()).cmp(&(
            b.path.as_str(),
            b.start_line,
            b.kind.as_str(),
            b.name.as_str(),
        ))
    });
    report.tree_sitter_diagnostics.sort_by(|a, b| a.path.cmp(&b.path));
    report.read_failures.sort_by(|a, b| a.path.cmp(&b.path));
    report.manifests.sort();
    report.manifest_details.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(report)
}

pub fn run_study(root: &Path, output: &Path) -> Result<()> {
    let root = root
        .canonicalize()
        .with_context(|| format!("Cannot resolve study path: {}", root.display()))?;

    if !root.is_dir() {
        anyhow::bail!("Study path is not a directory: {}", root.display());
    }

    fs::create_dir_all(output)
        .with_context(|| format!("Cannot create output directory: {}", output.display()))?;

    let report = build_study_report(&root)?;

    let repository_json = serde_json::to_string_pretty(&report)?;

    fs::write(output.join("repository.json"), format!("{repository_json}\n"))?;

    fs::write(
        output.join("files.json"),
        format!("{}\n", serde_json::to_string_pretty(&report.files)?),
    )?;

    fs::write(
        output.join("functions.json"),
        format!("{}\n", serde_json::to_string_pretty(&report.functions)?),
    )?;

    fs::write(
        output.join("entities.json"),
        format!("{}\n", serde_json::to_string_pretty(&report.entities)?),
    )?;

    fs::write(
        output.join("dependencies.json"),
        format!("{}\n", serde_json::to_string_pretty(&report.manifest_details)?),
    )?;

    let evidence = crate::evidence::build_evidence_packets(&report);
    let evidence_dir = output.join("evidence");
    fs::create_dir_all(&evidence_dir)?;

    fs::write(
        evidence_dir.join("overview.json"),
        format!(
            "{}\n",
            serde_json::to_string_pretty(&crate::evidence::EvidencePacket {
                schema_version: evidence.schema_version,
                root: evidence.root.clone(),
                packet: &evidence.overview,
            })?
        ),
    )?;

    fs::write(
        evidence_dir.join("architecture.json"),
        format!(
            "{}\n",
            serde_json::to_string_pretty(&crate::evidence::EvidencePacket {
                schema_version: evidence.schema_version,
                root: evidence.root.clone(),
                packet: &evidence.architecture,
            })?
        ),
    )?;

    fs::write(
        evidence_dir.join("hotspots.json"),
        format!(
            "{}\n",
            serde_json::to_string_pretty(&crate::evidence::EvidencePacket {
                schema_version: evidence.schema_version,
                root: evidence.root.clone(),
                packet: &evidence.hotspots,
            })?
        ),
    )?;

    fs::write(
        evidence_dir.join("dependencies.json"),
        format!(
            "{}\n",
            serde_json::to_string_pretty(&crate::evidence::EvidencePacket {
                schema_version: evidence.schema_version,
                root: evidence.root.clone(),
                packet: &evidence.dependencies,
            })?
        ),
    )?;

    fs::write(
        evidence_dir.join("parse_health.json"),
        format!(
            "{}\n",
            serde_json::to_string_pretty(&crate::evidence::EvidencePacket {
                schema_version: evidence.schema_version,
                root: evidence.root.clone(),
                packet: &evidence.parse_health,
            })?
        ),
    )?;

    fs::write(
        evidence_dir.join("symbols.json"),
        format!(
            "{}\n",
            serde_json::to_string_pretty(&crate::evidence::EvidencePacket {
                schema_version: evidence.schema_version,
                root: evidence.root.clone(),
                packet: &evidence.symbols,
            })?
        ),
    )?;

    fs::write(output.join("report.md"), render_markdown(&report))?;

    println!("==> [Study] Repository: {}", root.display());
    println!("==> [Study] Source files: {}", report.files.len());
    println!("==> [Study] Tree-sitter diagnostics: {}", report.tree_sitter_diagnostics.len());
    println!("==> [Study] Read failures: {}", report.read_failures.len());
    println!("==> [Study] Reports: {}", output.display());

    Ok(())
}
