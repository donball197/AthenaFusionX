use super::strip_read_bodies_for_markers;
use crate::cortical_loop::*;

/// Extract the command from a leaked native tool-call tail of the form
/// `... to=execute_command ... name="command">CMD`. Works on the raw JSON text
/// (escaped quotes and `\n` sequences) as well as on decoded text. A leading
/// `cd <cwd> && ` is dropped, since commands already run in the workspace.
pub(in crate::cortical_loop) fn should_recover_leaked_execute_command(
    read_only: bool,
    active_strategy: &str,
    actions: &[AgentAction],
) -> bool {
    if !read_only {
        return false;
    }
    let valid_forced_read = active_strategy.starts_with("read_file:")
        && actions.iter().any(|a| {
            matches!(a, AgentAction::ReadFile { .. } | AgentAction::ReadFileChunk { .. })
                && crate::cortical::strategy_match::action_matches_strategy(active_strategy, a)
        });
    !valid_forced_read
}

pub(in crate::cortical_loop) fn leaked_execute_command(raw: &str) -> Option<String> {
    let start = raw.rfind("to=execute_command")?;
    let tail = &raw[start..];
    let marker_end = ["name=\\\"command\\\">", "name=\"command\">"]
        .iter()
        .filter_map(|m| tail.find(m).map(|p| p + m.len()))
        .min()?;
    let body = &tail[marker_end..];
    let body = body.split("</rfl:parameter>").next().unwrap_or(body);
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => break,
            },
            '"' => break,
            _ => out.push(c),
        }
    }
    let cmd = out.trim().to_string();
    if cmd.is_empty() {
        return None;
    }
    if let Ok(cwd) = std::env::current_dir() {
        let prefix = format!("cd {} && ", cwd.display());
        if let Some(rest) = cmd.strip_prefix(prefix.as_str()) {
            return Some(rest.trim().to_string());
        }
    }
    Some(cmd)
}

pub(crate) fn is_allowed_deliverable_target(session: &EpistemicSession, path: &str) -> bool {
    !session.contract.read_only
        || session
            .contract
            .required_artifact_paths
            .iter()
            .any(|a| crate::evidence_paths::paths_equivalent(&a.path, path))
}

pub(crate) fn is_citation_verify_recon_action(
    active_strategy: &str,
    verify_read_locked: bool,
    session: &EpistemicSession,
    action: &AgentAction,
) -> bool {
    if !active_strategy.starts_with("write_file:") || verify_read_locked {
        return false;
    }
    let cleaned = strip_read_bodies_for_markers(&session.local_evidence);
    let since = cleaned.rfind(crate::evidence_markers::tag::WRITE_OK).unwrap_or(0);
    let tail = &cleaned[since..];
    let has_fb = tail.contains(crate::evidence_markers::tag::WRITE_TRUNCATION)
        || tail.contains(crate::evidence_markers::tag::CRITIC_VETO);
    has_fb
        && match action {
            AgentAction::ReadFile { _thought_process: None, .. }
            | AgentAction::ReadFileChunk { _thought_process: None, .. }
            | AgentAction::ReadFunction { _thought_process: None, .. }
            | AgentAction::SearchCode { _thought_process: None, .. } => true,
            AgentAction::ExecuteCommand { _thought_process: None, command, .. } => {
                let cmd = command.trim();
                let lc = cmd.to_ascii_lowercase();
                crate::cortical::read_only_gate::is_read_only_safe_command(cmd)
                    && (lc.contains("grep ")
                        || lc.starts_with("rg ")
                        || lc.contains(" rg ")
                        || lc.starts_with("nl ")
                        || lc.starts_with("sed -n"))
            }
            _ => false,
        }
}

pub(in crate::cortical_loop) fn is_locked_artifact_verify_read(
    active_strategy: &str,
    session: &EpistemicSession,
) -> bool {
    let Some(target) = active_strategy.strip_prefix("read_file:").map(str::trim) else {
        return false;
    };
    let is_required_artifact = session
        .contract
        .required_artifact_paths
        .iter()
        .any(|a| crate::evidence_paths::paths_equivalent(&a.path, target));
    if !is_required_artifact {
        return false;
    }
    let stripped = strip_read_bodies_for_markers(&session.local_evidence);
    let last_write = stripped
        .lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            let t = line.trim_start();
            let p = crate::evidence_markers::parse_write_ok_path(t)?;
            if crate::evidence_paths::paths_equivalent(p, target) {
                Some(idx)
            } else {
                None
            }
        })
        .max();
    let Some(w) = last_write else {
        return false;
    };
    let has_read_since_write = stripped.lines().skip(w + 1).any(|line| {
        crate::evidence_markers::parse_read_ok_path(line)
            .is_some_and(|p| crate::evidence_paths::paths_equivalent(p, target))
    });
    !has_read_since_write
        && (stripped.contains(crate::evidence_markers::tag::VERIFY_READ_PENDING)
            || target.ends_with(".md")
            || target.ends_with(".txt"))
}
