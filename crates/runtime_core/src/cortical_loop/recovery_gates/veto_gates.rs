use super::halt_gates::critic_vetoed_halt_reasoning_only;
use super::leak_and_target_gates::is_locked_artifact_verify_read;
use super::strip_read_bodies_for_markers;
use crate::cortical_loop::*;

/// Count real strategy-violation observations, ignoring text quoted inside
/// READ_OK bodies (this file contains the marker literally).
pub(in crate::cortical_loop) fn strategy_violation_count(evidence: &str) -> usize {
    strip_read_bodies_for_markers(evidence)
        .lines()
        .filter(|l| l.trim_start().starts_with(crate::evidence_markers::tag::STRATEGY_VIOLATION))
        .count()
}

pub(in crate::cortical_loop) fn artifact_denied_by_policy(evidence: &str, path: &str) -> bool {
    let target = path.trim();
    evidence.lines().any(|l| {
        let t = l.trim_start();
        if let Some(rest) = t
            .strip_prefix(crate::evidence_markers::tag::ACTION_FAILED)
            .and_then(|r| r.strip_prefix(" path="))
        {
            let denied_path = rest.split(" OS rejected action").next().unwrap_or("").trim();
            t.contains("PATH_TRAVERSAL_DENIED")
                && (denied_path == target
                    || crate::evidence_paths::paths_equivalent(denied_path, target))
        } else {
            false
        }
    })
}

pub(super) fn active_critic_veto_text(session: &EpistemicSession) -> Option<String> {
    let stripped = strip_read_bodies_for_markers(&session.local_evidence);
    let veto_pos = stripped.rfind(crate::evidence_markers::tag::CRITIC_VETO)?;
    const PROGRESS_MARKERS: [&str; 11] = [
        crate::evidence_markers::tag::READ_OK,
        crate::evidence_markers::tag::READ_CHUNK_OK,
        crate::evidence_markers::tag::SEARCH_CODE_OK,
        crate::evidence_markers::tag::SEARCH_CHECKED_OK,
        crate::evidence_markers::tag::SEARCH_MEMORY_OK,
        crate::evidence_markers::tag::WRITE_OK,
        crate::evidence_markers::tag::WRITE_NOOP,
        crate::evidence_markers::tag::PATCH_FUNCTION_OK,
        crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK,
        crate::evidence_markers::tag::DIFF_PATCH_OK,
        crate::evidence_markers::tag::REPLACE_LINES_OK,
    ];
    let last_progress = PROGRESS_MARKERS.iter().filter_map(|m| stripped.rfind(m)).max();
    if session.last_critic_rejected_actions.is_some() || last_progress.is_none_or(|p| veto_pos > p)
    {
        Some(stripped[veto_pos..].to_string())
    } else {
        None
    }
}

pub(crate) fn veto_pivot_strategy(active_strategy: &str, session: &EpistemicSession) -> String {
    // Once all reconnaissance is complete and a required deliverable is active,
    // keep `write_file:<target>` forced even after a critic/content veto so
    // the strategist rewrites the deliverable with defect feedback rather than
    // pivoting into stale recon loops that never clear `last_critic_rejected_actions`.
    if let Some(target) = active_strategy.strip_prefix("write_file:") {
        let is_required_artifact = session
            .contract
            .required_artifact_paths
            .iter()
            .any(|a| crate::evidence_paths::paths_equivalent(&a.path, target.trim()));
        if is_required_artifact
            && crate::completion_engine::SubgoalCompletionEngine::reconnaissance_complete(
                &session.contract,
                &session.local_evidence,
                1.0,
            )
        {
            return active_strategy.to_string();
        }
    }
    if is_locked_artifact_verify_read(active_strategy, session) {
        return active_strategy.to_string();
    }
    if active_strategy == "halt" && critic_vetoed_halt_reasoning_only(&session.local_evidence) {
        return active_strategy.to_string();
    }
    // A chunk read that closes an outstanding ledger gap is never a pivot target:
    // the critic bypasses it deterministically, so the strategist must keep it.
    if active_strategy.starts_with("read_file_chunk:")
        && session
            .coverage
            .largest_interior_gap()
            .or_else(|| session.coverage.largest_gap())
            .is_some()
    {
        return active_strategy.to_string();
    }
    if session.last_critic_rejected_actions.is_some()
        && crate::tools::schema::native_tool_name_for_strategy(active_strategy).is_some()
    {
        return format!(
            "pivot from `{}` to address [CRITIC_VETO] with a different action",
            active_strategy
        );
    }
    active_strategy.to_string()
}

pub(in crate::cortical_loop) fn action_tool_and_target(action: &AgentAction) -> (&'static str, Option<&str>) {
    match action {
        AgentAction::ReadFile { path, .. } => ("read_file", Some(path.as_str())),
        AgentAction::ReadFileChunk { path, .. } => ("read_file_chunk", Some(path.as_str())),
        AgentAction::ReadFunction { path, .. } => ("read_function", Some(path.as_str())),
        AgentAction::SearchCode { path, .. } => ("search_code", Some(path.as_str())),
        AgentAction::SearchMemory { query, .. } => ("search_memory", Some(query.as_str())),
        AgentAction::ExecuteCommand { command, .. } => ("execute_command", Some(command.as_str())),
        AgentAction::WriteFile { path, .. } => ("write_file", Some(path.as_str())),
        AgentAction::PatchFile { path, .. } => ("patch_file", Some(path.as_str())),
        AgentAction::PatchFunction { path, .. } => ("patch_function", Some(path.as_str())),
        AgentAction::DiffPatch { path, .. } => ("diff_patch", Some(path.as_str())),
        AgentAction::ReplaceLines { path, .. } => ("replace_lines", Some(path.as_str())),
        AgentAction::SynthesizeReport { output_path, .. } => {
            ("synthesize_report", Some(output_path.as_str()))
        }
        AgentAction::RunTests { test_target, .. } => ("run_tests", Some(test_target.as_str())),
        AgentAction::AtomicPatch { .. } => ("atomic_patch", None),
        AgentAction::VmoCreate { .. } => ("vmo_create", None),
        AgentAction::CalculateEntropy { handle, .. } => {
            ("calculate_entropy", Some(handle.as_str()))
        }
        AgentAction::LazarusSnapshot { path, .. } => ("lazarus_snapshot", Some(path.as_str())),
        AgentAction::ExportReport { title, .. } => ("export_report", Some(title.as_str())),
        AgentAction::FetchUiSnapshot { .. } => ("fetch_ui_snapshot", None),
        AgentAction::ScrapeUrl { url, .. } => ("scrape_url", Some(url.as_str())),
        AgentAction::GitRollback { .. } => ("git_rollback", None),
        AgentAction::SpawnSubagent { .. } => ("spawn_subagent", None),
        AgentAction::DelegateTask { .. } => ("delegate_task", None),
        AgentAction::Halt { .. } => ("halt", None),
    }
}

pub(crate) fn veto_mandated_pivot_ok(action: &AgentAction, session: &EpistemicSession) -> bool {
    let Some(veto_text) = active_critic_veto_text(session) else {
        return false;
    };

    // Never re-admit the exact rejected action batch under the pivot exemption.
    let key = crate::cortical::action_identity::action_key(action);
    if session.last_critic_rejected_actions.as_ref().is_some_and(|rejected| rejected.contains(&key))
    {
        return false;
    }

    let is_safe_recon = match action {
        AgentAction::ReadFile { .. }
        | AgentAction::ReadFileChunk { .. }
        | AgentAction::ReadFunction { .. }
        | AgentAction::SearchCode { .. }
        | AgentAction::SearchMemory { .. } => true,
        AgentAction::ExecuteCommand { command, .. } => {
            crate::cortical::read_only_gate::is_read_only_safe_command(command)
        }
        _ => false,
    };

    if is_safe_recon {
        return true;
    }

    if session.contract.read_only {
        return false;
    }

    // For mutating or shell actions on non-read-only missions, admit when the
    // active critic veto explicitly names the proposed tool or target.
    let veto_lower = veto_text.to_ascii_lowercase();
    let (tool_name, target) = action_tool_and_target(action);
    let tool_named = veto_lower.contains(tool_name)
        || (tool_name == "execute_command"
            && (veto_lower.contains("cargo ")
                || veto_lower.contains("run ")
                || veto_lower.contains("pytest")
                || veto_lower.contains("python")));
    let target_named = target.is_some_and(|t| {
        let t_norm = t.trim().to_ascii_lowercase();
        !t_norm.is_empty() && veto_lower.contains(&t_norm)
    });

    tool_named || target_named
}

pub(in crate::cortical_loop) fn is_dir_child_read(strategy: &str, action: &AgentAction) -> bool {
    let Some(dir) = strategy.strip_prefix("read_file:") else {
        return false;
    };
    let child = match action {
        AgentAction::ReadFile { _thought_process: None, path, .. }
        | AgentAction::ReadFileChunk { _thought_process: None, path, .. } => path.trim(),
        _ => return false,
    };
    let dir_path = std::path::Path::new(dir.trim());
    let child_path = std::path::Path::new(child);
    dir_path.is_dir()
        && child_path != dir_path
        && child_path.starts_with(dir_path)
        && !child_path.components().any(|c| matches!(c, std::path::Component::ParentDir))
}
