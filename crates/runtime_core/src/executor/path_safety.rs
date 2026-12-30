use anyhow::{anyhow, Result};
use std::path::{Path, PathBuf};
// HARDENING: PathEvidence (crates/runtime_core/src/cortical/path_gate.rs)
// Before returning PATH_NOT_FOUND, consult a plan-scoped PathEvidence.
// if !path_evidence.is_known(&path) { return Err(anyhow!(PathEvidence::reject_unknown(&path))); }
// On every successful resolve, call path_evidence.record_ok(&resolved);

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            _ => normalized.push(component),
        }
    }
    normalized
}

fn canonicalize_existing_ancestor(p: &Path) -> Result<PathBuf> {
    let mut curr = p;
    loop {
        match std::fs::symlink_metadata(curr) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                curr = curr.parent().ok_or_else(|| {
                    anyhow!("PATH_TRAVERSAL_DENIED: {} has no existing ancestor", p.display())
                })?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    let ancestor_canon = std::fs::canonicalize(curr)?;
    let suffix = p.strip_prefix(curr)?;
    Ok(normalize_lexically(&ancestor_canon.join(suffix)))
}

fn canonicalize_or_parent(p: &Path) -> Result<PathBuf> {
    if let Ok(c) = std::fs::canonicalize(p) {
        return Ok(c);
    }
    let first_pass = canonicalize_existing_ancestor(p)?;
    canonicalize_existing_ancestor(&first_pass)
}

pub(super) fn resolve_workspace_root() -> Result<PathBuf> {
    std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .map_err(|e| anyhow!("PATH_TRAVERSAL_DENIED: could not resolve workspace root ({})", e))
}

fn authorized_external_roots() -> Vec<PathBuf> {
    let mut raw_roots = vec![PathBuf::from("/root/athena-research")];
    if let Ok(extra) = std::env::var("NEXUS_EXTRA_ALLOWED_ROOTS") {
        for entry in extra.split(':').filter(|s| !s.trim().is_empty()) {
            raw_roots.push(PathBuf::from(entry.trim()));
        }
    }
    raw_roots
        .into_iter()
        .map(|r| canonicalize_or_parent(&r).unwrap_or_else(|_| normalize_lexically(&r)))
        .collect()
}

fn is_authorized_path_with_roots(
    workspace_root: &Path,
    resolved: &Path,
    raw: &Path,
    extra_roots: &[PathBuf],
) -> bool {
    if resolved.starts_with(workspace_root) {
        return true;
    }
    if !raw.is_absolute() || raw.components().any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    extra_roots.iter().any(|root| resolved.starts_with(root))
}

fn is_authorized_path(workspace_root: &Path, resolved: &Path, raw: &Path) -> bool {
    is_authorized_path_with_roots(workspace_root, resolved, raw, &authorized_external_roots())
}

pub(crate) fn is_authorized_external_path_str(path: &str) -> bool {
    let raw = Path::new(path.trim());
    if !raw.is_absolute() || raw.components().any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    let resolved = canonicalize_or_parent(raw).unwrap_or_else(|_| normalize_lexically(raw));
    authorized_external_roots().iter().any(|root| resolved.starts_with(root))
}

pub(crate) fn resolve_write_path_in(workspace_root: &Path, path: &str) -> Result<PathBuf> {
    if path.chars().any(|c| c.is_control()) {
        return Err(anyhow!("PATH_TRAVERSAL_DENIED: control characters in path"));
    }
    let raw_path = Path::new(path);
    let target =
        if raw_path.is_absolute() { raw_path.to_path_buf() } else { workspace_root.join(raw_path) };
    let safe_path =
        canonicalize_or_parent(&target).map_err(|_| anyhow!("PATH_TRAVERSAL_DENIED: {}", path))?;
    if !is_authorized_path(workspace_root, &safe_path, raw_path) {
        return Err(anyhow!("PATH_TRAVERSAL_DENIED: {} resolves outside the workspace root", path));
    }
    Ok(safe_path)
}

pub fn sanitize(path: &str) -> Result<PathBuf> {
    let workspace_root = resolve_workspace_root()?;
    sanitize_in(&workspace_root, path)
}

pub(crate) fn sanitize_in(workspace_root: &Path, path: &str) -> Result<PathBuf> {
    if path.chars().any(|c| c.is_control()) {
        return Err(anyhow!("PATH_TRAVERSAL_DENIED: control characters in path"));
    }
    let mut normalized_path = match Path::new(path).strip_prefix(workspace_root) {
        Ok(rel) => rel.to_string_lossy().into_owned(),
        Err(_) => path.to_string(),
    };

    if !Path::new(&normalized_path).is_absolute() {
        if normalized_path.starts_with("src/") {
            normalized_path = format!("crates/runtime_core/{}", normalized_path);
        } else if normalized_path.starts_with("runtime_core/")
            || normalized_path.starts_with("nexus_substrate/")
            || normalized_path.starts_with("nexus_model_hub/")
            || normalized_path.starts_with("nexus_search/")
            || normalized_path.starts_with("memory_graph/")
            || normalized_path.starts_with("protocol/")
            || normalized_path.starts_with("executive_cortex/")
        {
            normalized_path = format!("crates/{}", normalized_path);
        } else if normalized_path.starts_with("ide_backend/")
            || normalized_path.starts_with("cli/")
            || normalized_path.starts_with("node/")
        {
            normalized_path = format!("bins/{}", normalized_path);
        }
    }

    let p = Path::new(&normalized_path);
    let target = if p.is_absolute() { p.to_path_buf() } else { workspace_root.join(p) };

    let resolved_target =
        canonicalize_or_parent(&target).map_err(|_| anyhow!("PATH_TRAVERSAL_DENIED: {}", path))?;
    if !is_authorized_path(workspace_root, &resolved_target, p) {
        return Err(anyhow!("PATH_TRAVERSAL_DENIED: {} resolves outside the workspace root", path));
    }

    let chosen = if target.exists() {
        target
    } else if !p.is_absolute() {
        let crate_fallback = workspace_root.join("crates/runtime_core/src").join(p);
        if crate_fallback.exists() {
            crate_fallback
        } else if let Some(filename) = p.file_name().and_then(|f| f.to_str()) {
            let lower = filename.to_lowercase();
            let mut matched = None;
            if let Ok(entries) = std::fs::read_dir(workspace_root) {
                for entry in entries.flatten() {
                    if entry.file_name().to_string_lossy().to_lowercase() == lower {
                        matched = Some(entry.path());
                        break;
                    }
                }
            }
            match matched {
                Some(m) => m,
                None => {
                    let module_dir = [target.as_path(), crate_fallback.as_path()]
                        .iter()
                        .filter(|t| t.extension().is_some_and(|e| e == "rs"))
                        .map(|t| t.with_extension(""))
                        .find(|d| d.is_dir());
                    if let Some(dir) = module_dir {
                        let mut files: Vec<String> = std::fs::read_dir(&dir)
                            .map(|rd| {
                                rd.flatten()
                                    .map(|e| e.file_name().to_string_lossy().into_owned())
                                    .collect()
                            })
                            .unwrap_or_default();
                        files.sort();
                        return Err(anyhow!(
                            "PATH_IS_MODULE_DIR: {} is a directory module. Read a file inside {}: {}",
                            path,
                            dir.display(),
                            files.join(", ")
                        ));
                    }
                    return Err(anyhow!(
                        "PATH_NOT_FOUND: {} does not exist in the workspace (tried {}, crate-relative, and filename search)",
                        path,
                        target.display()
                    ));
                }
            }
        } else {
            return Err(anyhow!(
                "PATH_NOT_FOUND: {} does not exist in the workspace (tried {})",
                path,
                target.display()
            ));
        }
    } else {
        return Err(anyhow!("PATH_NOT_FOUND: {} does not exist in the workspace", path));
    };

    let canonical =
        std::fs::canonicalize(&chosen).map_err(|_| anyhow!("PATH_TRAVERSAL_DENIED: {}", path))?;

    if !is_authorized_path(workspace_root, &canonical, p) {
        return Err(anyhow!("PATH_TRAVERSAL_DENIED: {} resolves outside the workspace root", path));
    }

    Ok(canonical)
}

/// Best-effort detection of a shell command's write target for `>`/`>>` file
/// redirection (including heredoc forms like `cat > path << 'EOF'`). Used to
/// synthesize a [WRITE_OK] marker for ExecuteCommand actions that mutate the
/// filesystem via shell redirection instead of a native WriteFile action --
/// previously these produced only [CMD_OK], which the deterministic
/// completion contract (outcome_verifier.rs) never recognizes as satisfying
/// a WriteMarkerAcquired condition, causing correct writes to loop forever
/// on rejected HALT proposals.
///
/// Heuristic and conservative: only fires on a literal `>`/`>>` token with a
/// following non-empty, non-fd-duplication target that `sanitize()` confirms
/// actually exists inside the workspace root. Call this only after the
/// command has already executed successfully, since sanitize() requires the
/// path to exist.
pub fn detect_shell_write_target(command: &str) -> Option<String> {
    redirect_targets(command).into_iter().find(|t| sanitize(t).is_ok())
}

/// `>`/`>>` targets, joined onto any preceding `cd DIR` in the same command.
fn redirect_targets(command: &str) -> Vec<String> {
    let clean = |s: &str| s.trim_matches(|c| matches!(c, '\\' | '"' | '\'' | ';')).to_string();
    let mut cwd = std::path::PathBuf::new();
    let mut found = Vec::new();
    let mut tokens = command.split_whitespace();
    while let Some(tok) = tokens.next() {
        if tok == "cd" {
            if let Some(dir) = tokens.next() {
                cwd.push(clean(dir));
            }
        } else if tok == ">" || tok == ">>" {
            let Some(target) = tokens.next() else { break };
            let target = clean(target);
            if !target.is_empty() && !target.starts_with('&') {
                found.push(cwd.join(target).to_string_lossy().into_owned());
            }
        }
    }
    found
}

#[cfg(test)]
mod redirect_target_tests {
    use super::redirect_targets;

    #[test]
    fn joins_cd_prefix() {
        let got = redirect_targets("cd tmp/stress/a8 && python3 count.py > result.txt");
        assert_eq!(got, vec!["tmp/stress/a8/result.txt"]);
    }

    #[test]
    fn plain_redirect_unchanged() {
        assert_eq!(redirect_targets("echo 3 >> out.txt 2>&1"), vec!["out.txt"]);
    }
}

/// Rejects queries that cannot be searched safely or unambiguously.
/// Extracted so executor tests can exercise the guard without
/// constructing a full RoboticExecutor (which needs episode state,
/// broadcast channel, and action cache).
pub(crate) fn validate_search_query(query: &str) -> anyhow::Result<()> {
    if query.trim().is_empty() || query.contains('\n') || query.contains('\r') {
        return Err(anyhow::anyhow!(
            "SEARCH_FAILED: query must be non-empty and contain no line breaks"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod search_query_validator_tests {
    use super::validate_search_query;

    #[test]
    fn empty_query_is_err() {
        assert!(validate_search_query("").is_err());
    }

    #[test]
    fn whitespace_only_query_is_err() {
        assert!(validate_search_query("   \t  ").is_err());
    }

    #[test]
    fn newline_in_query_is_err() {
        assert!(validate_search_query("foo\nbar").is_err());
    }

    #[test]
    fn carriage_return_in_query_is_err() {
        assert!(validate_search_query("foo\rbar").is_err());
    }

    #[test]
    fn normal_query_is_ok() {
        assert!(validate_search_query("unimplemented!").is_ok());
        assert!(validate_search_query("fn main").is_ok());
    }
}

#[cfg(test)]
mod path_containment_tests {
    use super::{resolve_write_path_in, sanitize_in};

    #[test]
    fn sanitize_rejects_tmp_traversal_and_absolute_outside() {
        let dir = tempfile::tempdir().expect("temp workspace");
        let root = std::fs::canonicalize(dir.path()).expect("canonical root");
        let outside = tempfile::NamedTempFile::new().expect("outside file");

        assert!(sanitize_in(&root, "/tmp/../etc/passwd").is_err());
        assert!(sanitize_in(&root, outside.path().to_str().unwrap()).is_err());
    }

    #[test]
    fn sanitize_rejects_crate_fallback_traversal() {
        let dir = tempfile::tempdir().expect("temp workspace");
        let root = std::fs::canonicalize(dir.path()).expect("canonical root");
        std::fs::create_dir_all(root.join("crates/runtime_core/src/cortical")).unwrap();

        let err = sanitize_in(&root, "cortical/../../../../../../etc/passwd").unwrap_err();
        assert!(err.to_string().contains("PATH_TRAVERSAL_DENIED"), "got: {err}");
    }

    #[cfg(unix)]
    #[test]
    fn sanitize_rejects_root_symlink_filename_fallback() {
        let parent = tempfile::tempdir().expect("parent");
        let workspace = parent.path().join("ws");
        std::fs::create_dir(&workspace).unwrap();
        let root = std::fs::canonicalize(&workspace).unwrap();
        let outside = parent.path().join("secret.txt");
        std::fs::write(&outside, "secret").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("secret.txt")).unwrap();

        let err = sanitize_in(&root, "nested/secret.txt").unwrap_err();
        assert!(err.to_string().contains("PATH_TRAVERSAL_DENIED"), "got: {err}");
    }

    #[cfg(unix)]
    #[test]
    fn resolve_write_rejects_dangling_symlink_and_missing_parent_symlink_escape() {
        let parent = tempfile::tempdir().expect("parent");
        let workspace = parent.path().join("ws");
        let outside = parent.path().join("outside");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let root = std::fs::canonicalize(&workspace).unwrap();

        let dangling_target = outside.join("dangling.txt");
        std::os::unix::fs::symlink(&dangling_target, root.join("dangling.txt")).unwrap();
        assert!(resolve_write_path_in(&root, "dangling.txt").is_err());

        std::os::unix::fs::symlink(&outside, root.join("escape_dir")).unwrap();
        assert!(resolve_write_path_in(&root, "missing/../escape_dir/pwn.txt").is_err());
        assert!(resolve_write_path_in(&root, "missing/../../escape.txt").is_err());

        let ok = resolve_write_path_in(&root, "nested/deliverable.md").unwrap();
        assert_eq!(ok, root.join("nested/deliverable.md"));
    }

    #[test]
    fn authorized_external_research_root_allows_absolute_non_traversing_paths() {
        let dir = tempfile::tempdir().expect("workspace");
        let research = tempfile::tempdir().expect("research");
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let research_root = std::fs::canonicalize(research.path()).unwrap();
        let extra = vec![research_root.clone()];

        let report = research_root.join("REPORT.md");
        assert!(super::is_authorized_path_with_roots(&root, &report, &report, &extra));

        let with_parent = research_root.join("../etc/passwd");
        assert!(!super::is_authorized_path_with_roots(
            &root,
            std::path::Path::new("/etc/passwd"),
            &with_parent,
            &extra
        ));
        assert!(!super::is_authorized_path_with_roots(
            &root,
            &report,
            std::path::Path::new("../research/REPORT.md"),
            &extra
        ));
    }
}
