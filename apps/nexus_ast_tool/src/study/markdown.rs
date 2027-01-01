use super::types::{ParseStatus, StudyFile, StudyReport};
use std::collections::BTreeMap;

struct StudyMetrics<'a> {
    entity_counts: BTreeMap<&'a str, usize>,
    total_source_files: usize,
    total_bytes: usize,
    total_lines: usize,
    clean_files: usize,
    parse_health: f64,
    largest_files: Vec<&'a StudyFile>,
    function_hotspots: Vec<(&'a str, usize)>,
    structural_hotspots: Vec<(&'a str, usize)>,
    total_dependencies: usize,
    workspace_dependencies: usize,
    resolved_workspace_dependencies: usize,
}

fn compute_study_metrics(report: &StudyReport) -> StudyMetrics<'_> {
    let mut entity_counts = BTreeMap::new();
    for entity in &report.entities {
        *entity_counts.entry(entity.kind.as_str()).or_insert(0usize) += 1;
    }

    let total_source_files = report.files.len();
    let total_bytes: usize = report.files.iter().map(|file| file.bytes).sum();
    let total_lines: usize = report.files.iter().map(|file| file.lines).sum();
    let clean_files =
        report.files.iter().filter(|file| matches!(file.parse_status, ParseStatus::Clean)).count();
    let parse_health = if total_source_files == 0 {
        100.0
    } else {
        (clean_files as f64 / total_source_files as f64) * 100.0
    };

    let mut functions_by_file = BTreeMap::new();
    for function in &report.functions {
        *functions_by_file.entry(function.path.as_str()).or_insert(0usize) += 1;
    }

    let mut entities_by_file = BTreeMap::new();
    for entity in &report.entities {
        *entities_by_file.entry(entity.path.as_str()).or_insert(0usize) += 1;
    }

    let mut largest_files: Vec<&StudyFile> = report.files.iter().collect();
    largest_files.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));

    let mut function_hotspots: Vec<(&str, usize)> =
        functions_by_file.iter().map(|(path, count)| (*path, *count)).collect();
    function_hotspots.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    let mut structural_hotspots: Vec<(&str, usize)> =
        entities_by_file.iter().map(|(path, count)| (*path, *count)).collect();
    structural_hotspots.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    let total_dependencies: usize =
        report.manifest_details.iter().map(|manifest| manifest.dependencies.len()).sum();
    let workspace_dependencies: usize = report
        .manifest_details
        .iter()
        .flat_map(|manifest| manifest.dependencies.iter())
        .filter(|dependency| dependency.workspace)
        .count();
    let resolved_workspace_dependencies: usize = report
        .manifest_details
        .iter()
        .flat_map(|manifest| manifest.dependencies.iter())
        .filter(|dependency| dependency.workspace && dependency.workspace_resolved.is_some())
        .count();

    StudyMetrics {
        entity_counts,
        total_source_files,
        total_bytes,
        total_lines,
        clean_files,
        parse_health,
        largest_files,
        function_hotspots,
        structural_hotspots,
        total_dependencies,
        workspace_dependencies,
        resolved_workspace_dependencies,
    }
}

pub(super) fn render_markdown(report: &StudyReport) -> String {
    let metrics = compute_study_metrics(report);
    let mut markdown = String::new();

    append_study_summary(&mut markdown, report, &metrics);
    append_study_metrics_table(&mut markdown, report, &metrics);
    append_study_tables(&mut markdown, report, &metrics);
    append_study_dependencies(&mut markdown, report, &metrics);
    append_study_diagnostics(&mut markdown, report, &metrics);
    append_study_observations(&mut markdown, report, &metrics);

    markdown
}

fn append_study_summary(markdown: &mut String, report: &StudyReport, m: &StudyMetrics<'_>) {
    markdown.push_str("# Repository Study\n\n");
    markdown.push_str(&format!("**Root:** `{}`\n\n", report.root));
    markdown.push_str(&format!("**Schema version:** `{}`\n\n", report.schema_version));

    markdown.push_str("## Executive Summary\n\n");
    markdown.push_str(&format!(
        "This deterministic study indexed **{} source files**, **{} functions**, and **{} structural entities** across **{} languages**. ",
        m.total_source_files,
        report.functions.len(),
        report.entities.len(),
        report.language_counts.len()
    ));
    markdown.push_str(&format!(
        "The source inventory contains approximately **{} lines** and **{} bytes**. ",
        m.total_lines, m.total_bytes
    ));
    markdown.push_str(&format!(
        "Tree-sitter parse health is **{:.1}%**, with **{} diagnostic file(s)** and **{} read failure(s)**. ",
        m.parse_health,
        report.tree_sitter_diagnostics.len(),
        report.read_failures.len()
    ));
    markdown.push_str(&format!(
        "The dependency inventory contains **{} dependency records**, including **{} workspace dependencies**, of which **{} are resolved** from the workspace declaration.\n\n",
        m.total_dependencies,
        m.workspace_dependencies,
        m.resolved_workspace_dependencies
    ));
}

fn append_study_metrics_table(markdown: &mut String, report: &StudyReport, m: &StudyMetrics<'_>) {
    markdown.push_str("## Repository Metrics\n\n");
    markdown.push_str("| Metric | Value |\n|---|---:|\n");
    markdown.push_str(&format!("| Source files | {} |\n", m.total_source_files));
    markdown.push_str(&format!("| Total lines | {} |\n", m.total_lines));
    markdown.push_str(&format!("| Total bytes | {} |\n", m.total_bytes));
    markdown.push_str(&format!("| Functions | {} |\n", report.functions.len()));
    markdown.push_str(&format!("| Structural entities | {} |\n", report.entities.len()));
    markdown.push_str(&format!("| Languages | {} |\n", report.language_counts.len()));
    markdown.push_str(&format!("| Dependencies | {} |\n", m.total_dependencies));
    markdown.push_str(&format!("| Workspace dependencies | {} |\n", m.workspace_dependencies));
    markdown.push_str(&format!(
        "| Workspace dependencies resolved | {} |\n",
        m.resolved_workspace_dependencies
    ));
    markdown.push_str(&format!("| Parse health | {:.1}% |\n", m.parse_health));
    markdown.push_str(&format!(
        "| Tree-sitter diagnostics | {} |\n",
        report.tree_sitter_diagnostics.len()
    ));
    markdown.push_str(&format!("| Read failures | {} |\n", report.read_failures.len()));
    markdown.push_str("| Compiler validation | Not performed |\n\n");
}

fn append_study_tables(markdown: &mut String, report: &StudyReport, m: &StudyMetrics<'_>) {
    markdown.push_str("## Languages\n\n");
    markdown.push_str("| Language | Files |\n|---|---:|\n");
    for (language, count) in &report.language_counts {
        markdown.push_str(&format!("| {language} | {count} |\n"));
    }

    markdown.push_str("\n## Largest Files\n\n");
    markdown.push_str("| Rank | File | Bytes | Lines |\n|---:|---|---:|---:|\n");
    for (index, file) in m.largest_files.iter().take(10).enumerate() {
        markdown.push_str(&format!(
            "| {} | `{}` | {} | {} |\n",
            index + 1,
            file.path,
            file.bytes,
            file.lines
        ));
    }
    if m.largest_files.is_empty() {
        markdown.push_str("| - | None detected | - | - |\n");
    }

    markdown.push_str("\n## Function Hotspots\n\n");
    markdown.push_str("| Rank | File | Functions |\n|---:|---|---:|\n");
    for (index, (path, count)) in m.function_hotspots.iter().take(10).enumerate() {
        markdown.push_str(&format!("| {} | `{}` | {} |\n", index + 1, path, count));
    }
    if m.function_hotspots.is_empty() {
        markdown.push_str("| - | None detected | - |\n");
    }

    markdown.push_str("\n## Structural Hotspots\n\n");
    markdown.push_str("| Rank | File | Entities |\n|---:|---|---:|\n");
    for (index, (path, count)) in m.structural_hotspots.iter().take(10).enumerate() {
        markdown.push_str(&format!("| {} | `{}` | {} |\n", index + 1, path, count));
    }
    if m.structural_hotspots.is_empty() {
        markdown.push_str("| - | None detected | - |\n");
    }

    markdown.push_str("\n## Structural Entities\n\n");
    markdown.push_str(&format!("- Entities discovered: {}\n\n", report.entities.len()));
    markdown.push_str("| Kind | Count |\n|---|---:|\n");
    for (kind, count) in &m.entity_counts {
        markdown.push_str(&format!("| {kind} | {count} |\n"));
    }
}

fn append_study_dependencies(markdown: &mut String, report: &StudyReport, m: &StudyMetrics<'_>) {
    markdown.push_str("\n## Dependency Architecture\n\n");
    markdown.push_str(&format!("- Dependency records: {}\n", m.total_dependencies));
    markdown.push_str(&format!("- Workspace dependencies: {}\n", m.workspace_dependencies));
    markdown.push_str(&format!(
        "- Workspace dependencies resolved: {}\n\n",
        m.resolved_workspace_dependencies
    ));

    for manifest in &report.manifest_details {
        markdown.push_str(&format!("### `{}` ({})\n\n", manifest.path, manifest.format));
        if let Some(name) = &manifest.package_name {
            markdown.push_str(&format!("- Package: `{name}`\n"));
        }
        if let Some(version) = &manifest.package_version {
            markdown.push_str(&format!("- Version: `{version}`\n"));
        }
        markdown
            .push_str("\n| Dependency | Kind | Workspace | Requirement |\n|---|---|---:|---|\n");
        for dependency in &manifest.dependencies {
            let requirement = dependency
                .requirement
                .as_deref()
                .or_else(|| {
                    dependency
                        .workspace_resolved
                        .as_ref()
                        .and_then(|resolved| resolved.version.as_deref())
                })
                .unwrap_or("-");
            markdown.push_str(&format!(
                "| `{}` | {} | {} | `{}` |\n",
                dependency.name, dependency.kind, dependency.workspace, requirement
            ));
        }
        markdown.push('\n');
    }

    if report.manifest_details.is_empty() {
        markdown.push_str("No parsed manifest details detected.\n\n");
    }

    markdown.push_str("## Workspace Dependencies\n\n");
    let mut printed_workspace_dependency = false;
    for manifest in &report.manifest_details {
        for dependency in &manifest.dependencies {
            if !dependency.workspace {
                continue;
            }
            printed_workspace_dependency = true;
            let resolved = dependency.workspace_resolved.as_ref();
            let version = resolved.and_then(|value| value.version.as_deref()).unwrap_or("-");
            let features = resolved
                .map(|value| {
                    if value.features.is_empty() {
                        "-".to_owned()
                    } else {
                        value.features.join(", ")
                    }
                })
                .unwrap_or_else(|| "-".to_owned());
            markdown.push_str(&format!(
                "- `{}` → version `{}`; features: `{}`\n",
                dependency.name, version, features
            ));
        }
    }
    if !printed_workspace_dependency {
        markdown.push_str("None detected.\n");
    }
    markdown.push('\n');
}

fn append_study_diagnostics(markdown: &mut String, report: &StudyReport, m: &StudyMetrics<'_>) {
    markdown.push_str("## Parse Health\n\n");
    markdown
        .push_str(&format!("- Clean source files: {} / {}\n", m.clean_files, m.total_source_files));
    markdown.push_str(&format!("- Parse health: {:.1}%\n\n", m.parse_health));

    markdown.push_str("## Manifests\n\n");
    for manifest in &report.manifests {
        markdown.push_str(&format!("- `{manifest}`\n"));
    }
    if report.manifests.is_empty() {
        markdown.push_str("- None detected\n");
    }

    markdown.push_str("\n## Tree-sitter Diagnostics\n\n");
    if report.tree_sitter_diagnostics.is_empty() {
        markdown.push_str("None detected.\n");
    } else {
        for failure in &report.tree_sitter_diagnostics {
            markdown.push_str(&format!("- `{}` ({})\n", failure.path, failure.language));
        }
    }

    markdown.push_str("\n## Read Failures\n\n");
    if report.read_failures.is_empty() {
        markdown.push_str("None detected.\n");
    } else {
        for failure in &report.read_failures {
            markdown.push_str(&format!("- `{}`: {}\n", failure.path, failure.error));
        }
    }
}

fn append_study_observations(markdown: &mut String, report: &StudyReport, m: &StudyMetrics<'_>) {
    markdown.push_str("\n## Deterministic Observations\n\n");
    if m.total_source_files > 0 {
        markdown.push_str(&format!(
            "- The repository contains {} source files across {} detected languages.\n",
            m.total_source_files,
            report.language_counts.len()
        ));
    }
    if !m.function_hotspots.is_empty() {
        markdown.push_str(&format!(
            "- The highest function-count file is `{}` with {} discovered functions.\n",
            m.function_hotspots[0].0, m.function_hotspots[0].1
        ));
    }
    if !m.structural_hotspots.is_empty() {
        markdown.push_str(&format!(
            "- The highest structural-entity file is `{}` with {} entities.\n",
            m.structural_hotspots[0].0, m.structural_hotspots[0].1
        ));
    }
    if !m.largest_files.is_empty() {
        markdown.push_str(&format!(
            "- The largest indexed file is `{}` at {} bytes and {} lines.\n",
            m.largest_files[0].path, m.largest_files[0].bytes, m.largest_files[0].lines
        ));
    }
    if report.tree_sitter_diagnostics.is_empty() {
        markdown.push_str("- No Tree-sitter diagnostics were detected.\n");
    } else {
        markdown.push_str(&format!(
            "- {} source file(s) produced Tree-sitter diagnostics and should be reviewed separately from compiler validation.\n",
            report.tree_sitter_diagnostics.len()
        ));
    }
    if report.read_failures.is_empty() {
        markdown.push_str("- No source-read failures were detected.\n");
    } else {
        markdown.push_str(&format!(
            "- {} source-read failure(s) were detected.\n",
            report.read_failures.len()
        ));
    }
}
