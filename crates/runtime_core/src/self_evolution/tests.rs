use super::*;

use tempfile::TempDir;
use std::fs;
use std::path::Path;
use std::process::Command;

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
