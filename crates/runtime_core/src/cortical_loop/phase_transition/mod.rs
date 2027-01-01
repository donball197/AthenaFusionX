//! Pure phase-transition decision engine extracted verbatim from
//! `cortical_loop/strategize.rs` (lines 491-999).
//!
//! No `&self`, no `&mut EpistemicSession`, and no direct filesystem access.
//! All side effects are returned explicitly in [`PhaseDecision`].


mod mutation_gates;
mod verification_gates;

#[cfg(test)]
mod tests;

use crate::completion_engine::SubgoalContract;
use crate::contract_status::ContractStatus;
use mutation_gates::{
    try_artifact_veto_rewrite, try_auto_verify_read, try_citation_preflight,
    try_critic_veto_post_progress, try_pytest_inspect_pending, try_unresolved_pytest_repair,
    try_write_phase_ready,
};
use verification_gates::{
    try_compile_remediation, try_completion_halt, try_expected_failure, try_pending_verify_cmd,
};

pub(super) trait FsProbe {
    fn is_file(&self, path: &str) -> bool;
    fn is_dir(&self, path: &str) -> bool;
    fn read_to_string(&self, path: &str) -> std::io::Result<String>;
}

pub(super) struct RealFsProbe;

impl FsProbe for RealFsProbe {
    fn is_file(&self, path: &str) -> bool {
        std::path::Path::new(path).is_file()
    }
    fn is_dir(&self, path: &str) -> bool {
        std::path::Path::new(path).is_dir()
    }
    fn read_to_string(&self, path: &str) -> std::io::Result<String> {
        std::fs::read_to_string(path)
    }
}

pub(super) struct PhaseContext<'a> {
    pub contract: &'a SubgoalContract,
    pub evidence: &'a str,
    pub h_content: &'a str,
    pub status: ContractStatus,
    pub coverage_complete: bool,
    pub has_interior_gap: bool,
    pub has_gap: bool,
    pub unwritten_targets: &'a [String],
    pub recon_ready_for_write: bool,
    pub has_recon_conditions: bool,
    pub pytest_inspect_pending: bool,
    pub pytest_failure_unresolved: bool,
    pub requires_structured_deliverable_early: bool,
    pub unread_source_refs: &'a [String],
    pub command_only_objective: bool,
    pub write_phase_ready: bool,
    pub auto_verify_path: &'a Option<String>,
    pub read_loop_vetoed_since_edit: bool,
    pub stuck_forced_reread_target: &'a Option<String>,
    pub mutation_satisfied: bool,
    pub pending_verify_cmd: &'a Option<String>,
    pub compile_resolved: bool,
}

pub(super) struct PhaseDecision {
    pub active_strategy: String,
    pub logs: Vec<String>,
    pub evidence_notes: Vec<String>,
}

pub(super) fn decide_phase_strategy(ctx: &PhaseContext<'_>, fs: &dyn FsProbe) -> PhaseDecision {
    if let Some(ref reread_path) = ctx.stuck_forced_reread_target {
        let s = format!("read_file:{}", reread_path);
        return PhaseDecision {
            active_strategy: s.clone(),
            logs: vec![format!(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Honoring [STUCK_FORCED_REREAD]; forcing `{}`.",
                s
            )],
            evidence_notes: Vec::new(),
        };
    }
    if ctx.command_only_objective && !ctx.unwritten_targets.is_empty() {
        return PhaseDecision {
            active_strategy: "execute_command".to_string(),
            logs: vec![
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Objective restricts execution to execute_command; forcing `execute_command`.".to_string(),
            ],
            evidence_notes: Vec::new(),
        };
    }
    if let Some(decision) =
        try_pytest_inspect_pending(ctx, fs).or_else(|| try_write_phase_ready(ctx, fs))
    {
        return decision;
    }
    if !ctx.unread_source_refs.is_empty()
        && (ctx.recon_ready_for_write || !ctx.has_recon_conditions)
    {
        let ref_path = &ctx.unread_source_refs[0];
        let s = format!("read_file:{}", ref_path);
        return PhaseDecision {
            active_strategy: s.clone(),
            logs: vec![format!(
                "\x1b[1;35m>> [CORTEX PHASE TRANSITION]\x1b[0m Unread referenced source `{}`; forcing `{}` before write.",
                ref_path, s
            )],
            evidence_notes: Vec::new(),
        };
    }
    try_unresolved_pytest_repair(ctx, fs)
        .or_else(|| try_auto_verify_read(ctx))
        .or_else(|| try_citation_preflight(ctx, fs))
        .or_else(|| try_critic_veto_post_progress(ctx))
        .or_else(|| try_artifact_veto_rewrite(ctx))
        .or_else(|| try_pending_verify_cmd(ctx))
        .or_else(|| try_completion_halt(ctx, fs))
        .or_else(|| try_expected_failure(ctx))
        .or_else(|| try_compile_remediation(ctx, fs))
        .unwrap_or_else(|| PhaseDecision {
            active_strategy: ctx.h_content.to_string(),
            logs: Vec::new(),
            evidence_notes: Vec::new(),
        })
}
