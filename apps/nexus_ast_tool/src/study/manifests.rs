use super::types::{StudyDependency, StudyManifest, WorkspaceDependency};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub(super) fn relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

pub(super) fn is_ignored(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component.as_os_str().to_str(),
            Some(".git")
                | Some("target")
                | Some("node_modules")
                | Some(".venv")
                | Some(".nexus_venv")
                | Some("zig_muscle")
                | Some("substrate")
                | Some(".zig-cache")
                | Some("venv")
                | Some("__pycache__")
                | Some("nexus_study_report")
        )
    })
}

pub(super) fn is_manifest(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some(
            "Cargo.toml"
                | "package.json"
                | "pyproject.toml"
                | "requirements.txt"
                | "go.mod"
                | "build.zig"
                | "composer.json"
                | "CMakeLists.txt"
        )
    )
}

pub(super) fn parse_cargo_manifest(source: &str, relative: &str) -> Option<StudyManifest> {
    let document: toml::Value = source.parse().ok()?;

    let package = document.get("package").and_then(toml::Value::as_table);

    let package_name = package
        .and_then(|table| table.get("name"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned);

    let package_version = package
        .and_then(|table| table.get("version"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned);

    let mut dependencies = Vec::new();

    for (section, kind) in
        [("dependencies", "normal"), ("dev-dependencies", "dev"), ("build-dependencies", "build")]
    {
        let Some(table) = document.get(section).and_then(toml::Value::as_table) else {
            continue;
        };

        for (name, value) in table {
            let (requirement, optional, features, workspace, path, git, branch, tag, package) =
                match value {
                    toml::Value::String(requirement) => (
                        Some(requirement.clone()),
                        false,
                        Vec::new(),
                        false,
                        None,
                        None,
                        None,
                        None,
                        None,
                    ),
                    toml::Value::Table(table) => {
                        let requirement =
                            table.get("version").and_then(toml::Value::as_str).map(str::to_owned);

                        let optional =
                            table.get("optional").and_then(toml::Value::as_bool).unwrap_or(false);

                        let features = table
                            .get("features")
                            .and_then(toml::Value::as_array)
                            .map(|values| {
                                values
                                    .iter()
                                    .filter_map(toml::Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();

                        let workspace =
                            table.get("workspace").and_then(toml::Value::as_bool).unwrap_or(false);

                        let path =
                            table.get("path").and_then(toml::Value::as_str).map(str::to_owned);

                        let git = table.get("git").and_then(toml::Value::as_str).map(str::to_owned);

                        let branch =
                            table.get("branch").and_then(toml::Value::as_str).map(str::to_owned);

                        let tag = table.get("tag").and_then(toml::Value::as_str).map(str::to_owned);

                        let package =
                            table.get("package").and_then(toml::Value::as_str).map(str::to_owned);

                        (
                            requirement,
                            optional,
                            features,
                            workspace,
                            path,
                            git,
                            branch,
                            tag,
                            package,
                        )
                    }
                    _ => (None, false, Vec::new(), false, None, None, None, None, None),
                };

            dependencies.push(StudyDependency {
                name: name.clone(),
                kind: kind.to_string(),
                requirement,
                optional,
                features,
                workspace,
                path,
                git,
                branch,
                tag,
                package,
                workspace_resolved: None,
            });
        }
    }

    dependencies.sort_by(|a, b| {
        (a.kind.as_str(), a.name.as_str()).cmp(&(b.kind.as_str(), b.name.as_str()))
    });

    Some(StudyManifest {
        path: relative.to_string(),
        format: "Cargo".to_string(),
        package_name,
        package_version,
        dependencies,
    })
}

pub(super) fn load_workspace_dependencies(root: &Path) -> BTreeMap<String, toml::Value> {
    let mut current = Some(root);

    while let Some(directory) = current {
        let manifest_path = directory.join("Cargo.toml");

        if let Ok(source) = fs::read_to_string(&manifest_path) {
            if let Ok(document) = source.parse::<toml::Value>() {
                if document.get("workspace").is_some() {
                    return document
                        .get("workspace")
                        .and_then(toml::Value::as_table)
                        .and_then(|workspace| workspace.get("dependencies"))
                        .and_then(toml::Value::as_table)
                        .map(|dependencies| {
                            dependencies
                                .iter()
                                .map(|(name, value)| (name.clone(), value.clone()))
                                .collect()
                        })
                        .unwrap_or_default();
                }
            }
        }

        current = directory.parent();
    }

    BTreeMap::new()
}

pub(super) fn workspace_dependency(value: &toml::Value) -> Option<WorkspaceDependency> {
    match value {
        toml::Value::String(version) => Some(WorkspaceDependency {
            version: Some(version.clone()),
            features: Vec::new(),
            default_features: None,
            optional: None,
            path: None,
            git: None,
            branch: None,
            tag: None,
            package: None,
        }),
        toml::Value::Table(table) => Some(WorkspaceDependency {
            version: table.get("version").and_then(toml::Value::as_str).map(str::to_owned),
            features: table
                .get("features")
                .and_then(toml::Value::as_array)
                .map(|values| {
                    values.iter().filter_map(toml::Value::as_str).map(str::to_owned).collect()
                })
                .unwrap_or_default(),
            default_features: table.get("default-features").and_then(toml::Value::as_bool),
            optional: table.get("optional").and_then(toml::Value::as_bool),
            path: table.get("path").and_then(toml::Value::as_str).map(str::to_owned),
            git: table.get("git").and_then(toml::Value::as_str).map(str::to_owned),
            branch: table.get("branch").and_then(toml::Value::as_str).map(str::to_owned),
            tag: table.get("tag").and_then(toml::Value::as_str).map(str::to_owned),
            package: table.get("package").and_then(toml::Value::as_str).map(str::to_owned),
        }),
        _ => None,
    }
}
