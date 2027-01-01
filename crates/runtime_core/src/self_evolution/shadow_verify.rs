use super::audit::validate_no_traversal;
use super::semantic_scanner::scan_rust_semantic_defects;
use super::types::{ShadowVerifyCommand, ShadowVerifyResult};
use anyhow::{bail, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;
use uuid::Uuid;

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
