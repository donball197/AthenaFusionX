//! Recovery gates, veto pivot checks, and auto-halt synthesis
//! for `CorticalLoop::handle_strategize`.

pub(crate) use crate::evidence_ledger::strip_read_bodies_for_markers;

#[path = "../recovery/mod.rs"]
mod recovery;
pub use self::recovery::auto_halt_report::auto_halt_report_aggregated;
pub(crate) use self::recovery::auto_halt_report::auto_halt_report_gate_pass;

mod halt_gates;
mod leak_and_target_gates;
mod veto_gates;

#[cfg(test)]
mod tests;

pub(in crate::cortical_loop) use halt_gates::{
    artifact_vetoed_after_last_write, critic_veto_demands_halt, halt_rejected_since_last_evidence,
    halt_rejected_since_last_write, halt_rejection_count, rejection_requests_more_evidence,
    should_reforce_halt_after_rejection,
};
pub(crate) use halt_gates::critic_vetoed_halt_reasoning_only;
pub(in crate::cortical_loop) use halt_gates::artifact_rewrite_available;

pub(in crate::cortical_loop) use leak_and_target_gates::{
    is_locked_artifact_verify_read, leaked_execute_command, should_recover_leaked_execute_command,
};
pub(crate) use leak_and_target_gates::{
    is_allowed_deliverable_target, is_citation_verify_recon_action,
};

pub(in crate::cortical_loop) use veto_gates::{
    action_tool_and_target, artifact_denied_by_policy, is_dir_child_read,
    strategy_violation_count,
};
pub(crate) use veto_gates::{veto_mandated_pivot_ok, veto_pivot_strategy};
