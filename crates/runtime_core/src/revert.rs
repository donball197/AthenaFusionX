//! Shared mutation revert. Tracked files are restored via `git checkout`;
//! untracked files (created by the agent) are deleted. Paths that escape
//! the repo root, or point into git metadata, are refused.

use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir);
    cmd
}

fn repo_root(dir: &Path) -> Result<PathBuf, String> {
    let out =
        git(dir).args(["rev-parse", "--show-toplevel"]).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("not inside a git work tree".to_string());
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    PathBuf::from(s).canonicalize().map_err(|e| e.to_string())
}

fn governing_repo(outer_root: &Path, target: &Path) -> PathBuf {
    let mut cur = target.parent();
    while let Some(dir) = cur {
        if !dir.starts_with(outer_root) {
            break;
        }
        if dir.join(".git").exists() {
            return dir.to_path_buf();
        }
        if dir == outer_root {
            break;
        }
        cur = dir.parent();
    }
    outer_root.to_path_buf()
}

/// Ok(true) = tracked, Ok(false) = git says unknown path, Err = git failed.
fn is_tracked(dir: &Path, spec: &str) -> Result<bool, String> {
    let out = git(dir)
        .args(["ls-files", "--error-unmatch", "--", spec])
        .output()
        .map_err(|e| e.to_string())?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        other => Err(format!("git ls-files failed: {:?}", other)),
    }
}

/// Returns Ok(()) only when `path` is back to its pre-mutation state.
pub(crate) fn revert_mutation_path(path: &str) -> Result<(), String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    revert_in(&cwd, path, &|dir, spec| {
        let dir_s = dir.to_string_lossy().to_string();
        crate::podman::PodmanShield::execute_argv("git", &["-C", &dir_s, "checkout", "--", spec])
            .map(|o| o.status.success())
            .unwrap_or(false)
    })
}

/// `dir` is where relative `path`s resolve and where git runs.
/// `checkout` restores one tracked pathspec and reports success.
fn revert_in(dir: &Path, path: &str, checkout: &dyn Fn(&Path, &str) -> bool) -> Result<(), String> {
    let root = repo_root(dir)?;
    let dir_canon = dir.canonicalize().map_err(|e| e.to_string())?;
    let joined = dir_canon.join(path);

    let file_name =
        joined.file_name().ok_or_else(|| "path has no file name".to_string())?.to_os_string();
    let parent = joined.parent().ok_or_else(|| "path has no parent".to_string())?;
    // Parent missing means the file cannot exist: nothing to revert.
    let parent = match parent.canonicalize() {
        Ok(p) => p,
        Err(_) => return Ok(()),
    };
    if !parent.starts_with(&root) {
        return Err(format!("path escapes repo root: {}", path));
    }
    let target = parent.join(file_name);
    let rel = target.strip_prefix(&root).map_err(|e| e.to_string())?.to_string_lossy().to_string();
    if rel.split('/').any(|c| c == ".git") {
        return Err(format!("refusing to touch git metadata: {}", rel));
    }
    // Select the repo that actually tracks `target`. Normally the repo
    // rooted at `root`; for a path inside a nested worktree (e.g.
    // vendor/upstream/x.rs) it is the nested repo.
    let governing = governing_repo(&root, &target);
    let spec =
        target.strip_prefix(&governing).map_err(|e| e.to_string())?.to_string_lossy().to_string();

    if is_tracked(&governing, &spec)? {
        if checkout(&governing, &spec) {
            Ok(())
        } else {
            Err(format!("git checkout failed for {} (repo {})", spec, governing.display()))
        }
    } else if std::fs::symlink_metadata(&target).is_ok() {
        std::fs::remove_file(&target).map_err(|e| e.to_string())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Sandbox {
        base: PathBuf,
        repo: PathBuf,
    }

    impl Sandbox {
        fn new(name: &str, init_git: bool) -> Self {
            let base =
                std::env::temp_dir().join(format!("nexus_revert_{}_{}", std::process::id(), name));
            let _ = fs::remove_dir_all(&base);
            let repo = base.join("repo");
            fs::create_dir_all(&repo).unwrap();
            if init_git {
                run(&repo, &["init", "-q"]);
                run(&repo, &["config", "user.email", "t@example.com"]);
                run(&repo, &["config", "user.name", "t"]);
                run(&repo, &["config", "commit.gpgsign", "false"]);
            }
            Sandbox { base, repo }
        }

        fn commit_file(&self, name: &str, content: &str) {
            fs::write(self.repo.join(name), content).unwrap();
            run(&self.repo, &["add", name]);
            run(&self.repo, &["commit", "-q", "-m", "init"]);
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    fn run(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .expect("git must be installed");
        assert!(status.success(), "git {:?} failed", args);
    }

    fn checkout_in(_bound: &Path) -> impl Fn(&Path, &str) -> bool {
        |dir, spec| {
            Command::new("git")
                .current_dir(dir)
                .args(["checkout", "--", spec])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
    }

    #[test]
    fn tracked_file_is_restored() {
        let sb = Sandbox::new("tracked", true);
        sb.commit_file("a.txt", "original\n");
        fs::write(sb.repo.join("a.txt"), "mutated\n").unwrap();
        revert_in(&sb.repo, "a.txt", &checkout_in(&sb.repo)).unwrap();
        assert_eq!(fs::read_to_string(sb.repo.join("a.txt")).unwrap(), "original\n");
    }

    #[test]
    fn untracked_file_is_deleted() {
        let sb = Sandbox::new("untracked", true);
        sb.commit_file("a.txt", "x\n");
        fs::write(sb.repo.join("new.rs"), "fn main() {}\n").unwrap();
        revert_in(&sb.repo, "new.rs", &checkout_in(&sb.repo)).unwrap();
        assert!(!sb.repo.join("new.rs").exists());
        assert!(sb.repo.join("a.txt").exists());
    }

    #[test]
    fn missing_file_in_existing_dir_is_ok() {
        let sb = Sandbox::new("missing", true);
        sb.commit_file("a.txt", "x\n");
        revert_in(&sb.repo, "ghost.rs", &checkout_in(&sb.repo)).unwrap();
    }

    #[test]
    fn missing_parent_dir_is_ok() {
        let sb = Sandbox::new("noparent", true);
        sb.commit_file("a.txt", "x\n");
        revert_in(&sb.repo, "no/such/dir/x.rs", &checkout_in(&sb.repo)).unwrap();
    }

    #[test]
    fn relative_escape_is_refused_and_file_untouched() {
        let sb = Sandbox::new("escape", true);
        sb.commit_file("a.txt", "x\n");
        let outside = sb.base.join("outside.txt");
        fs::write(&outside, "keep").unwrap();
        let err = revert_in(&sb.repo, "../outside.txt", &|_, _| true).unwrap_err();
        assert!(err.contains("escapes"), "{}", err);
        assert!(outside.exists());
    }

    #[test]
    fn absolute_path_outside_repo_is_refused() {
        let sb = Sandbox::new("abs", true);
        sb.commit_file("a.txt", "x\n");
        let outside = sb.base.join("outside2.txt");
        fs::write(&outside, "keep").unwrap();
        let abs = outside.to_str().unwrap().to_string();
        let err = revert_in(&sb.repo, &abs, &|_, _| true).unwrap_err();
        assert!(err.contains("escapes"), "{}", err);
        assert!(outside.exists());
    }

    #[test]
    fn not_a_git_repo_never_deletes() {
        let sb = Sandbox::new("nogit", false);
        fs::write(sb.repo.join("f.txt"), "keep").unwrap();
        assert!(revert_in(&sb.repo, "f.txt", &|_, _| true).is_err());
        assert!(sb.repo.join("f.txt").exists());
    }

    #[test]
    fn git_metadata_is_protected() {
        let sb = Sandbox::new("gitdir", true);
        sb.commit_file("a.txt", "x\n");
        let evil = sb.repo.join(".git").join("evil.txt");
        fs::write(&evil, "keep").unwrap();
        let err = revert_in(&sb.repo, ".git/evil.txt", &|_, _| true).unwrap_err();
        assert!(err.contains(".git"), "{}", err);
        assert!(evil.exists());
    }

    #[test]
    fn works_from_a_subdirectory() {
        let sb = Sandbox::new("subdir", true);
        sb.commit_file("a.txt", "original\n");
        let sub = sb.repo.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sb.repo.join("a.txt"), "mutated\n").unwrap();
        revert_in(&sub, "../a.txt", &checkout_in(&sub)).unwrap();
        assert_eq!(fs::read_to_string(sb.repo.join("a.txt")).unwrap(), "original\n");
    }

    #[cfg(unix)]
    #[test]
    fn dangling_untracked_symlink_is_removed() {
        let sb = Sandbox::new("symlink", true);
        sb.commit_file("a.txt", "x\n");
        let link = sb.repo.join("link.rs");
        std::os::unix::fs::symlink("/nonexistent/target", &link).unwrap();
        revert_in(&sb.repo, "link.rs", &checkout_in(&sb.repo)).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
    }
    #[test]
    fn nested_repo_file_is_restored_not_deleted() {
        // Regression: a path tracked by a nested repo must be restored
        // from that repo, not deleted as if it were an agent artifact.
        let outer = Sandbox::new("nested", true);
        let inner = outer.repo.join("inner");
        fs::create_dir_all(&inner).unwrap();
        run(&inner, &["init", "-q"]);
        run(&inner, &["config", "user.email", "t@example.com"]);
        run(&inner, &["config", "user.name", "t"]);
        fs::write(inner.join("x.rs"), "orig").unwrap();
        run(&inner, &["add", "."]);
        run(&inner, &["commit", "-qm", "init"]);

        fs::write(inner.join("x.rs"), "mutated").unwrap();

        revert_in(&outer.repo, "inner/x.rs", &checkout_in(&outer.repo)).unwrap();

        assert_eq!(
            fs::read_to_string(inner.join("x.rs")).unwrap(),
            "orig",
            "nested-repo file must be restored, not deleted"
        );
        assert!(inner.join("x.rs").exists());
    }
}


#[derive(Debug, Clone)]
pub enum PreMutationState {
    Missing,
    File {
        sha256: String,
        bytes: Vec<u8>,
        #[cfg(unix)]
        mode: u32,
    },
    Symlink {
        target: PathBuf,
    },
}

#[derive(Debug, Clone)]
pub struct MutationSnapshot {
    pub path: String,
    pub resolved_path: PathBuf,
    pub state: PreMutationState,
}

#[derive(Debug, Clone)]
pub struct RollbackReport {
    pub path: String,
    pub change_recorded: bool,
    pub action_taken: String,
    pub verified: bool,
    pub journal_persisted: bool,
    pub detail: String,
}

impl MutationSnapshot {
    pub fn capture(path: &str) -> Result<Self, String> {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        Self::capture_in(&cwd, path)
    }

    pub fn capture_in(dir: &Path, path: &str) -> Result<Self, String> {
        let root = repo_root(dir)?;
        let dir_canon = dir.canonicalize().map_err(|e| e.to_string())?;
        let joined = dir_canon.join(path);
        let file_name = joined
            .file_name()
            .ok_or_else(|| "path has no file name".to_string())?
            .to_os_string();
        let parent = joined
            .parent()
            .ok_or_else(|| "path has no parent".to_string())?;
        let resolved_parent = if parent.exists() {
            parent.canonicalize().map_err(|e| e.to_string())?
        } else {
            let mut ancestor = parent;
            while !ancestor.exists() {
                ancestor = ancestor
                    .parent()
                    .ok_or_else(|| format!("no existing ancestor for {}", path))?;
            }
            let base = ancestor.canonicalize().map_err(|e| e.to_string())?;
            let suffix = parent.strip_prefix(ancestor).map_err(|e| e.to_string())?;
            base.join(suffix)
        };
        if !resolved_parent.starts_with(&root) {
            return Err(format!("path escapes repo root: {}", path));
        }
        let target = resolved_parent.join(file_name);
        let rel = target
            .strip_prefix(&root)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .to_string();
        if rel.split('/').any(|c| c == ".git") {
            return Err(format!("refusing to snapshot git metadata: {}", rel));
        }
        let state = match std::fs::symlink_metadata(&target) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => PreMutationState::Missing,
            Err(e) => return Err(e.to_string()),
            Ok(meta) if meta.file_type().is_symlink() => {
                let tgt = std::fs::read_link(&target).map_err(|e| e.to_string())?;
                PreMutationState::Symlink { target: tgt }
            }
            Ok(meta) if meta.is_file() => {
                let bytes = std::fs::read(&target).map_err(|e| e.to_string())?;
                let sha256 = crate::journal::hash_bytes(&bytes);
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    meta.permissions().mode() & 0o7777
                };
                PreMutationState::File {
                    sha256,
                    bytes,
                    #[cfg(unix)]
                    mode,
                }
            }
            Ok(_) => {
                return Err(format!("unsupported non-file mutation target: {}", path));
            }
        };
        Ok(Self {
            path: path.to_string(),
            resolved_path: target,
            state,
        })
    }

    pub fn restore_and_verify_no_journal(&self) -> RollbackReport {
        match &self.state {
            PreMutationState::Missing => {
                let remove_res = match std::fs::symlink_metadata(&self.resolved_path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(e.to_string()),
                    Ok(_) => std::fs::remove_file(&self.resolved_path).map_err(|e| e.to_string()),
                };
                match remove_res {
                    Err(e) => RollbackReport {
                        path: self.path.clone(),
                        change_recorded: true,
                        action_taken: "remove_created_file".to_string(),
                        verified: false,
                        journal_persisted: false,
                        detail: format!("remove failed: {e}"),
                    },
                    Ok(()) => {
                        let absent = matches!(
                            std::fs::symlink_metadata(&self.resolved_path),
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound
                        );
                        RollbackReport {
                            path: self.path.clone(),
                            change_recorded: true,
                            action_taken: "remove_created_file".to_string(),
                            verified: absent,
                            journal_persisted: false,
                            detail: if absent {
                                "confirmed absent".to_string()
                            } else {
                                "path still exists after remove".to_string()
                            },
                        }
                    }
                }
            }
            PreMutationState::File {
                sha256,
                bytes,
                #[cfg(unix)]
                mode,
            } => {
                let write_res = (|| -> Result<(), String> {
                    use std::io::Write;

                    let parent = self
                        .resolved_path
                        .parent()
                        .ok_or_else(|| "snapshot target has no parent".to_string())?;

                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;

                    // Refuse unexpected target types. In particular, never open
                    // a target symlink for writing.
                    match std::fs::symlink_metadata(&self.resolved_path) {
                        Ok(meta) if meta.file_type().is_symlink() => {
                            return Err(
                                "refusing restore: target became a symlink".to_string()
                            );
                        }
                        Ok(meta) if !meta.is_file() => {
                            return Err(
                                "refusing restore: target is no longer a regular file".to_string()
                            );
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e.to_string()),
                        _ => {}
                    }

                    // Write a sibling temporary file, restore original mode, sync it,
                    // then rename it over the target. Rename replaces the directory
                    // entry itself and never follows a target symlink.
                    // Note: parent-directory races still require dirfd-based ops.
                    let nanos = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos();
                    let temp = parent.join(format!(
                        ".afx-rollback-{}-{}-{}.tmp",
                        std::process::id(),
                        &crate::journal::hash_bytes(
                            format!("{:?}", std::thread::current().id()).as_bytes()
                        )[..12],
                        nanos
                    ));

                    let mut f = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&temp)
                        .map_err(|e| e.to_string())?;

                    let result = (|| -> Result<(), String> {
                        f.write_all(bytes).map_err(|e| e.to_string())?;
                        f.flush().map_err(|e| e.to_string())?;
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            f.set_permissions(std::fs::Permissions::from_mode(*mode))
                                .map_err(|e| e.to_string())?;
                        }
                        f.sync_all().map_err(|e| e.to_string())?;
                        drop(f);
                        std::fs::rename(&temp, &self.resolved_path)
                            .map_err(|e| e.to_string())?;

                        #[cfg(unix)]
                        std::fs::File::open(parent)
                            .and_then(|d| d.sync_all())
                            .map_err(|e| e.to_string())?;

                        Ok(())
                    })();

                    if result.is_err() {
                        let _ = std::fs::remove_file(&temp);
                    }

                    result
                })();
                match write_res {
                    Err(e) => RollbackReport {
                        path: self.path.clone(),
                        change_recorded: true,
                        action_taken: "restore_snapshot_bytes".to_string(),
                        verified: false,
                        journal_persisted: false,
                        detail: format!("restore write failed: {e}"),
                    },
                    Ok(()) => match std::fs::read(&self.resolved_path) {
                        Ok(read_back) => {
                            let actual = crate::journal::hash_bytes(&read_back);
                            let hash_ok = actual == *sha256;
                            #[cfg(unix)]
                            let (mode_ok, mode_detail) = {
                                use std::os::unix::fs::PermissionsExt;
                                match std::fs::symlink_metadata(&self.resolved_path) {
                                    Ok(meta) => {
                                        let actual_mode = meta.permissions().mode() & 0o7777;
                                        (
                                            actual_mode == *mode,
                                            format!("mode {:o} (expected {:o})", actual_mode, *mode),
                                        )
                                    }
                                    Err(e) => (false, format!("mode stat failed: {e}")),
                                }
                            };
                            #[cfg(not(unix))]
                            let (mode_ok, mode_detail) = (true, "mode check n/a".to_string());
                            let verified = hash_ok && mode_ok;
                            RollbackReport {
                                path: self.path.clone(),
                                change_recorded: true,
                                action_taken: "restore_snapshot_bytes".to_string(),
                                verified,
                                journal_persisted: false,
                                detail: if verified {
                                    format!("sha256 verified ({}), {}", &actual[..12], mode_detail)
                                } else {
                                    format!(
                                        "hash_ok={} (expected {}, got {}), {}",
                                        hash_ok, sha256, actual, mode_detail
                                    )
                                },
                            }
                        }
                        Err(e) => RollbackReport {
                            path: self.path.clone(),
                            change_recorded: true,
                            action_taken: "restore_snapshot_bytes".to_string(),
                            verified: false,
                            journal_persisted: false,
                            detail: format!("read-back failed: {e}"),
                        },
                    },
                }
            }
            PreMutationState::Symlink { target } => {
                #[cfg(unix)]
                {
                    let _ = std::fs::remove_file(&self.resolved_path);
                    match std::os::unix::fs::symlink(target, &self.resolved_path) {
                        Err(e) => RollbackReport {
                            path: self.path.clone(),
                            change_recorded: true,
                            action_taken: "restore_symlink".to_string(),
                            verified: false,
                            journal_persisted: false,
                            detail: format!("symlink restore failed: {e}"),
                        },
                        Ok(()) => {
                            let verified = std::fs::read_link(&self.resolved_path)
                                .ok()
                                .as_ref()
                                == Some(target);
                            RollbackReport {
                                path: self.path.clone(),
                                change_recorded: true,
                                action_taken: "restore_symlink".to_string(),
                                verified,
                                journal_persisted: false,
                                detail: if verified {
                                    "symlink target verified".to_string()
                                } else {
                                    "symlink target mismatch".to_string()
                                },
                            }
                        }
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = target;
                    RollbackReport {
                        path: self.path.clone(),
                        change_recorded: true,
                        action_taken: "restore_symlink".to_string(),
                        verified: false,
                        journal_persisted: false,
                        detail: "symlink restore unsupported on non-Unix".to_string(),
                    }
                }
            }
        }
    }

    pub fn restore_and_verify(&self) -> RollbackReport {
        let mut report = self.restore_and_verify_no_journal();
        let label = if report.verified {
            "revert:snapshot_verified"
        } else {
            "revert:snapshot_unverified"
        };
        let rec = crate::journal::audit_event_record(
            "revert",
            label,
            "rollback",
            &report.path,
            0.0,
            &format!("{} ({})", report.action_taken, report.detail),
        );
        report.journal_persisted = matches!(
            crate::journal::try_append_global_state(rec),
            crate::journal::PersistState::DurablyPersisted
        );
        report
    }
}

#[cfg(test)]
mod snapshot_rollback_tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn init_repo(name: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("nexus_snap_{}_{}", std::process::id(), name));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("repo");
        fs::create_dir_all(&repo).unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "t@example.com"],
            vec!["config", "user.name", "t"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            let s = Command::new("git").current_dir(&repo).args(&args).status().unwrap();
            assert!(s.success());
        }
        (base, repo)
    }

    #[test]
    fn preserves_unstaged_edits_on_tracked_file() {
        let (base, repo) = init_repo("tracked_unstaged");
        let f = repo.join("a.rs");
        fs::write(&f, "fn main() { /* head */ }\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "a.rs"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-q", "-m", "init"]).status().unwrap().success());

        let unstaged = "fn main() { /* user unstaged */ }\n";
        fs::write(&f, unstaged).unwrap();
        let snap = MutationSnapshot::capture_in(&repo, "a.rs").unwrap();
        fs::write(&f, "fn main() { /* broken agent edit */ }\n").unwrap();

        let rep = snap.restore_and_verify_no_journal();
        assert!(rep.verified, "{rep:?}");
        assert_eq!(fs::read_to_string(&f).unwrap(), unstaged);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn preserves_preexisting_untracked_file() {
        let (base, repo) = init_repo("untracked_preexisting");
        let f = repo.join("notes.txt");
        let prior = "my preexisting untracked note\n";
        fs::write(&f, prior).unwrap();
        let snap = MutationSnapshot::capture_in(&repo, "notes.txt").unwrap();
        fs::write(&f, "overwritten by agent\n").unwrap();

        let rep = snap.restore_and_verify_no_journal();
        assert!(rep.verified, "{rep:?}");
        assert_eq!(fs::read_to_string(&f).unwrap(), prior);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn removes_newly_created_file() {
        let (base, repo) = init_repo("new_file");
        let f = repo.join("created.rs");
        let snap = MutationSnapshot::capture_in(&repo, "created.rs").unwrap();
        fs::write(&f, "broken\n").unwrap();

        let rep = snap.restore_and_verify_no_journal();
        assert!(rep.verified, "{rep:?}");
        assert!(!f.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn refuses_escape_and_git_metadata() {
        let (base, repo) = init_repo("refuse");
        assert!(MutationSnapshot::capture_in(&repo, "../outside.rs").is_err());
        assert!(MutationSnapshot::capture_in(&repo, ".git/config").is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn preserves_unix_file_mode_on_restore() {
        use std::os::unix::fs::PermissionsExt;
        let (base, repo) = init_repo("mode_preserve");
        let f = repo.join("run.sh");
        fs::write(&f, "#!/bin/sh\necho ok\n").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o755)).unwrap();

        let snap = MutationSnapshot::capture_in(&repo, "run.sh").unwrap();
        fs::write(&f, "#!/bin/sh\necho broken\n").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();

        let rep = snap.restore_and_verify_no_journal();
        assert!(rep.verified, "{rep:?}");
        let mode = fs::symlink_metadata(&f).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o755);
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_target_replaced_with_symlink() {
        let (base, repo) = init_repo("symlink_target");
        let f = repo.join("a.rs");
        let victim = base.join("victim.txt");
        fs::write(&f, "original\n").unwrap();
        fs::write(&victim, "keep me\n").unwrap();

        let snap = MutationSnapshot::capture_in(&repo, "a.rs").unwrap();
        fs::remove_file(&f).unwrap();
        std::os::unix::fs::symlink(&victim, &f).unwrap();

        let rep = snap.restore_and_verify_no_journal();
        assert!(!rep.verified, "{rep:?}");
        assert!(rep.detail.contains("symlink"), "{rep:?}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me\n");
        let _ = fs::remove_dir_all(&base);
    }
}
