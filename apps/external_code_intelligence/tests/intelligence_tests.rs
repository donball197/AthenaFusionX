use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use external_code_intelligence::parser::{analyze_rust_source, parse_cargo_toml};
use external_code_intelligence::report::{escape_json, to_json, to_markdown};
use external_code_intelligence::{
    run_intelligence, scan_repo, scan_root_directory, IntelError, ScanConfig, SymlinkPolicy,
};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn parses_cargo_manifest_workspace_and_dependencies() {
    let toml = r#"
[workspace]
members = [
    "crates/core",
    "crates/mcp",
]

[workspace.package]
version = "1.2.3"
edition = "2024"

[package]
name = "sample-agent"

[workspace.dependencies]
serde = "1.0" # inline comment
tokio = { version = "1.44", features = ["full"] }

[dependencies]
anyhow = "1.0"
"#;
    let parsed = parse_cargo_toml(toml);
    assert_eq!(parsed.package_name.as_deref(), Some("sample-agent"));
    assert_eq!(parsed.package_version.as_deref(), Some("1.2.3"));
    assert_eq!(parsed.edition.as_deref(), Some("2024"));
    assert_eq!(parsed.workspace_members, vec!["crates/core", "crates/mcp"]);
    assert_eq!(parsed.dependencies, vec!["anyhow", "serde", "tokio"]);
}

#[test]
fn extracts_rust_symbols_and_domain_signals() {
    let src = r#"
// doc comment
pub trait Tool: Send + Sync {}
pub struct McpServer { pub x: i32 }
pub enum SandboxNetwork { Deny, Allow }
pub async fn run_agent() {}
pub fn helper() {}

#[test]
fn checks_sandbox() {
    unsafe { }
}
"#;
    let metrics = analyze_rust_source("src/mcp/sandbox.rs", src);
    assert_eq!(metrics.comment_lines, 1);
    assert_eq!(metrics.pub_traits, 1);
    assert_eq!(metrics.pub_structs, 1);
    assert_eq!(metrics.pub_enums, 1);
    assert_eq!(metrics.pub_fns, 2);
    assert_eq!(metrics.pub_async_fns, 1);
    assert_eq!(metrics.test_fns, 1);
    assert_eq!(metrics.unsafe_occurrences, 1);
    assert!(metrics.domain_hits.get("tool_execution").copied().unwrap_or(0) > 0);
    assert!(metrics.domain_hits.get("mcp_protocol").copied().unwrap_or(0) > 0);
    assert!(metrics.domain_hits.get("security_and_boundaries").copied().unwrap_or(0) > 0);
}

#[test]
fn rejects_invalid_cli_arguments_and_missing_root() {
    let err_missing = ScanConfig::parse_args(&["--root".to_string()]).unwrap_err();
    assert!(matches!(err_missing, IntelError::InvalidInput(_)));

    let err_zero = ScanConfig::parse_args(&[
        "--max-file-bytes".to_string(),
        "0".to_string(),
    ])
    .unwrap_err();
    assert!(matches!(err_zero, IntelError::InvalidInput(_)));

    let err_unknown = ScanConfig::parse_args(&["--bogus".to_string()]).unwrap_err();
    assert!(matches!(err_unknown, IntelError::InvalidInput(_)));

    let cfg = ScanConfig {
        root: PathBuf::from("/nonexistent/athena/research/path"),
        ..ScanConfig::default()
    };
    assert!(matches!(
        scan_root_directory(&cfg).unwrap_err(),
        IntelError::InvalidInput(_)
    ));
}

#[test]
fn rejects_parent_traversal_and_outside_symlink_escape() {
    let err_trav = ScanConfig::parse_args(&["--root".to_string(), "/tmp/../etc".to_string()])
        .unwrap_err();
    assert!(matches!(err_trav, IntelError::SecurityViolation(_)));

    let err_out =
        ScanConfig::parse_args(&["--out-json".to_string(), "../escape.json".to_string()])
            .unwrap_err();
    assert!(matches!(err_out, IntelError::SecurityViolation(_)));

    let outer = TempDirGuard::new("intel_outer");
    let secret = outer.path.join("secret.rs");
    fs::write(&secret, "pub fn leak() {}").unwrap();

    let repo_dir = TempDirGuard::new("intel_repo");
    fs::create_dir_all(repo_dir.path.join("src")).unwrap();
    fs::write(repo_dir.path.join("src/lib.rs"), "pub fn ok() {}").unwrap();
    symlink(&secret, repo_dir.path.join("src/escaped.rs")).unwrap();

    let strict_cfg = ScanConfig {
        root: repo_dir.path.clone(),
        symlink_policy: SymlinkPolicy::RejectOutsideRoot,
        ..ScanConfig::default()
    };
    assert!(matches!(
        scan_repo(&repo_dir.path, &strict_cfg).unwrap_err(),
        IntelError::SecurityViolation(_)
    ));

    let skip_cfg = ScanConfig {
        root: repo_dir.path.clone(),
        symlink_policy: SymlinkPolicy::SkipOutsideRoot,
        ..ScanConfig::default()
    };
    let rep = scan_repo(&repo_dir.path, &skip_cfg).unwrap();
    assert_eq!(rep.rs_files_scanned, 1);
    assert_eq!(rep.skipped_symlinks, 1);
}

#[test]
fn enforces_file_size_and_file_count_bounds_and_emits_valid_reports() {
    let root = TempDirGuard::new("intel_bounds");
    let repo = root.path.join("demo_agent");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::create_dir_all(repo.join("target")).unwrap();
    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"demo_agent\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(repo.join("src/lib.rs"), "pub trait Agent {}\npub fn run() {}\n").unwrap();
    fs::write(repo.join("src/big.rs"), &"a".repeat(512)).unwrap();
    fs::write(repo.join("target/ignored.rs"), "pub fn ignored() {}").unwrap();

    let out_json = root.path.join("out/index.json");
    let out_md = root.path.join("out/summary.md");
    let cfg = ScanConfig {
        root: root.path.clone(),
        out_json: Some(out_json.clone()),
        out_md: Some(out_md.clone()),
        max_file_bytes: 256,
        max_files_per_repo: 10,
        symlink_policy: SymlinkPolicy::RejectOutsideRoot,
    };

    let idx = run_intelligence(&cfg).unwrap();
    assert_eq!(idx.total_repos, 1);
    assert_eq!(idx.repos[0].rs_files_scanned, 1);
    assert_eq!(idx.repos[0].skipped_oversized_files, 1);

    let json = to_json(&idx);
    let md = to_markdown(&idx);
    assert!(json.contains("\"name\": \"demo_agent\""));
    assert!(md.contains("| `demo_agent` |"));
    assert!(out_json.is_file());
    assert!(out_md.is_file());
    assert_eq!(escape_json("a\"b\nc"), "a\\\"b\\nc");
}
