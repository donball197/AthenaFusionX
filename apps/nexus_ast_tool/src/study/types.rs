use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Serialize)]
pub struct StudyReport {
    pub schema_version: u32,
    pub root: String,
    pub files: Vec<StudyFile>,
    pub functions: Vec<StudyFunction>,
    pub entities: Vec<StudyEntity>,
    pub language_counts: BTreeMap<String, usize>,
    pub tree_sitter_diagnostics: Vec<TreeSitterDiagnostic>,
    pub read_failures: Vec<ReadFailure>,
    pub manifests: Vec<String>,
    pub manifest_details: Vec<StudyManifest>,
}

#[derive(Debug, Serialize)]
pub struct StudyManifest {
    pub path: String,
    pub format: String,
    pub package_name: Option<String>,
    pub package_version: Option<String>,
    pub dependencies: Vec<StudyDependency>,
}

#[derive(Debug, Serialize)]
pub struct StudyDependency {
    pub name: String,
    pub kind: String,
    pub requirement: Option<String>,
    pub optional: bool,
    pub features: Vec<String>,
    pub workspace: bool,
    pub path: Option<String>,
    pub git: Option<String>,
    pub branch: Option<String>,
    pub tag: Option<String>,
    pub package: Option<String>,
    pub workspace_resolved: Option<WorkspaceDependency>,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceDependency {
    pub version: Option<String>,
    pub features: Vec<String>,
    pub default_features: Option<bool>,
    pub optional: Option<bool>,
    pub path: Option<String>,
    pub git: Option<String>,
    pub branch: Option<String>,
    pub tag: Option<String>,
    pub package: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StudyFile {
    pub path: String,
    pub language: String,
    pub bytes: usize,
    pub lines: usize,
    pub parse_status: ParseStatus,
}

#[derive(Debug, Serialize)]
pub struct StudyFunction {
    pub path: String,
    pub language: String,
    pub name: String,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Debug, Serialize)]
pub struct StudyEntity {
    pub path: String,
    pub language: String,
    pub kind: String,
    pub name: String,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Debug, Serialize)]
pub enum ParseStatus {
    Clean,
    TreeSitterError,
    ParserUnavailable,
    NoParseTree,
}

#[derive(Debug, Serialize)]
pub struct TreeSitterDiagnostic {
    pub path: String,
    pub language: String,
}

#[derive(Debug, Serialize)]
pub struct ReadFailure {
    pub path: String,
    pub error: String,
}

