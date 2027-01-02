//! Deterministic verdict for Rust writes, ahead of the LLM critic.

#[derive(Debug, PartialEq)]
pub enum Gate {
    Approve,
    Reject(&'static str),
    AskCritic,
}

pub enum Proposal {
    /// Full-file write to the .rs target.
    Write { parses: bool, changed: bool },
    /// Function patch to the .rs target.
    Patch { disk_parses: bool },
    /// Anything else, including multi-action batches.
    Other,
}

pub fn compile_gate(compile_failing: bool, p: Proposal) -> Gate {
    match p {
        Proposal::Write { parses: false, .. } => Gate::Reject("content does not parse"),
        Proposal::Write { changed: false, .. } if compile_failing => {
            Gate::Reject("content is unchanged")
        }
        Proposal::Write { .. } if compile_failing => Gate::Approve,
        Proposal::Patch { disk_parses: false } => {
            Gate::Reject("file is unparseable: use write_file")
        }
        _ => Gate::AskCritic,
    }
}

/// None if rustfmt could not be run.
pub fn rust_parses(src: &str) -> Option<bool> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("rustfmt")
        .args(["--edition", "2021", "--emit", "stdout"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(src.as_bytes()).ok()?;
    Some(child.wait().ok()?.success())
}

pub fn rust_parse_error(src: &str) -> Option<String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("rustfmt")
        .args(["--edition", "2021", "--emit", "stdout"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(src.as_bytes()).ok()?;
    let out = child.wait_with_output().ok()?;
    if out.status.success() {
        return None;
    }
    let err = String::from_utf8_lossy(&out.stderr);
    Some(err.lines().take(8).collect::<Vec<_>>().join("\n"))
}

/// Parse error for a .toml or .json write; None if valid or not checked.
pub fn data_parse_error(path: &str, content: &str) -> Option<String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.starts_with("tsconfig") || name.starts_with("jsconfig") || path.contains(".vscode/") {
        return None;
    }
    if path.ends_with(".toml") {
        toml::from_str::<toml::Table>(content).err().map(|e| e.to_string())
    } else if path.ends_with(".json") {
        serde_json::from_str::<serde_json::Value>(content).err().map(|e| e.to_string())
    } else {
        None
    }
}

/// True for a full write to an already-written file that still owes a patch.
pub fn rewrites_patch_target(
    conditions: &[crate::completion_engine::CompletionCondition],
    evidence: &str,
    path: &str,
) -> bool {
    use crate::completion_engine::CompletionCondition as C;
    let Some(target) = conditions.iter().find_map(|c| match c {
        C::PatchPathAcquired { path: p, .. }
            if crate::evidence_paths::paths_equivalent(p, path)
                && !crate::cortical::contract_advance::condition_is_met(c, evidence) =>
        {
            Some(p)
        }
        _ => None,
    }) else {
        return false;
    };
    let written = format!("{} {target}", crate::evidence_markers::tag::WRITE_OK);
    evidence.rfind(&written).is_some_and(|i| !evidence[i..].contains("WRITE_CONFORMANCE_FAILED"))
}

/// Fenced block listed for `path` under "Initial contents" in the objective.
fn declared_initial(objective: &str, path: &str) -> Option<String> {
    let label = format!("`{}`", path.rsplit('/').next()?);
    let (_, after) = objective.split_once("Initial contents")?;
    let mut lines = after.lines();
    lines.find(|l| l.trim() == label)?;
    let mut lines = lines.skip_while(|l| l.trim().is_empty());
    if !lines.next()?.trim_start().starts_with("```") {
        return None;
    }
    let mut body = Vec::new();
    for line in lines {
        if line.trim_start().starts_with("```") {
            return Some(body.join("\n"));
        }
        body.push(line);
    }
    None
}

/// The required content, when the first write of a patch target differs from it.
pub fn wrong_initial_content(
    conditions: &[crate::completion_engine::CompletionCondition],
    evidence: &str,
    objective: &str,
    path: &str,
    content: &str,
) -> Option<String> {
    use crate::completion_engine::CompletionCondition as C;
    let target = conditions.iter().find_map(|c| match c {
        C::PatchPathAcquired { path: p, .. }
            if crate::evidence_paths::paths_equivalent(p, path) =>
        {
            Some(p)
        }
        _ => None,
    })?;
    let written = format!("{} {target}", crate::evidence_markers::tag::WRITE_OK);
    if evidence.contains(&written) {
        return None;
    }
    declared_initial(objective, path).filter(|want| want.trim() != content.trim())
}

#[cfg(test)]
mod tests {
    #[test]
    fn second_full_write_to_patch_target_is_flagged() {
        let conds = [crate::completion_engine::CompletionCondition::PatchPathAcquired {
            kind: "ANY_PATCH".to_string(),
            path: "a/c.json".to_string(),
            function_name: None,
        }];
        let hit = |ev: &str| rewrites_patch_target(&conds, ev, "a/c.json");
        assert!(!hit(""));
        assert!(hit("[WRITE_OK] a/c.json\n"));
        assert!(!hit("[WRITE_OK] a/c.json\n[WRITE_CONFORMANCE_FAILED] x\n"));
        assert!(!hit("[WRITE_OK] a/c.json\n[DIFF_PATCH_OK] Applied changes to a/c.json\n"));
    }

    #[test]
    fn markdown_report_is_not_toml() {
        let report = "# Report\n\n## 1. Summary\n- Created with `retries = 3`.\n";
        assert!(data_parse_error("a/config.toml", report).is_some());
        assert!(data_parse_error("a/config.toml", "retries = 3\n").is_none());
        assert!(data_parse_error("a/config.json", "{\"retries\": 3}").is_none());
    }

    use super::*;

    #[test]
    fn rustfmt_detects_truncation() {
        assert_eq!(rust_parses("pub fn f() {"), Some(false));
        assert_eq!(rust_parses("pub fn f() {}"), Some(true));
    }

    #[test]
    fn repair_write_skips_critic() {
        let p = Proposal::Write { parses: true, changed: true };
        assert_eq!(compile_gate(true, p), Gate::Approve);
    }

    #[test]
    fn truncated_first_write_is_rejected() {
        let p = Proposal::Write { parses: false, changed: true };
        assert!(matches!(compile_gate(false, p), Gate::Reject(_)));
    }

    #[test]
    fn patch_on_broken_file_is_rejected() {
        let p = Proposal::Patch { disk_parses: false };
        assert!(matches!(compile_gate(true, p), Gate::Reject(_)));
    }

    #[test]
    fn healthy_write_still_reviewed() {
        let p = Proposal::Write { parses: true, changed: true };
        assert_eq!(compile_gate(false, p), Gate::AskCritic);
    }
}

#[cfg(test)]
mod initial_content_tests {
    use super::wrong_initial_content;

    #[test]
    fn first_write_must_match_initial_block() {
        let conds = [crate::completion_engine::CompletionCondition::PatchPathAcquired {
            kind: "ANY_PATCH".to_string(),
            path: "a/config.json".to_string(),
            function_name: None,
        }];
        let obj = "Initial contents:\n\n`config.json`\n```json\n{\"retries\": 3}\n```\n";
        let check = |ev: &str, body: &str| {
            wrong_initial_content(&conds, ev, obj, "a/config.json", body)
        };
        assert!(check("", "{\"retries\": 5}").is_some());
        assert!(check("", "{\"retries\": 3}\n").is_none());
        assert!(check("[WRITE_OK] a/config.json\n", "{\"retries\": 5}").is_none());
    }
}
