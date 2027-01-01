#![allow(clippy::items_after_test_module)]
//! Shared marker predicates over the free-form evidence log.
//! Keep local_evidence as String; query it through these helpers only.

mod framing;
pub(crate) use framing::{defang_markers, own_evidence};
#[cfg(test)]
pub(crate) use framing::is_marker_line;

mod parsers;
pub use parsers::{
    has_read_for_path, has_read_ok_for_path, parse_cmd_ok_command, parse_read_chunk_path,
    parse_read_ok_path, parse_read_path, parse_write_ok_path,
};
mod search;
pub(crate) use search::command_cannot_prove_absence;
pub use search::{search_checked_satisfied, search_term_satisfied};

mod paths;
pub(crate) use paths::looks_like_workspace_path;
pub use paths::{
    has_artifact_write, patch_path_satisfied, read_function_marker_satisfies, write_path_satisfied,
};

/// Successful substrate mutation markers produced by the executor.
/// Inherited DAG-lineage blocks are ignored.
pub fn has_mutation_marker(evidence: &str) -> bool {
    own_evidence(evidence).lines().any(|l| starts_with_any(l, &MUTATION_TAGS))
}

pub fn has_recon_marker(evidence: &str) -> bool {
    evidence.lines().any(|l| RECON_TAGS.iter().any(|m| l.starts_with(m)))
}

/// Returns true when a PATCH_FUNCTION contract has been physically satisfied.
///
/// PATCH_IDEMPOTENT_OK means the requested transformation was already present,
/// so it satisfies the patch contract without representing a new mutation.
pub fn has_patch_satisfied_marker(evidence: &str) -> bool {
    evidence.lines().any(|l| PATCH_SATISFIED_TAGS.iter().any(|m| l.starts_with(m)))
}

pub mod tag {
    pub const ACTION_FAILED: &str = "[ACTION FAILED]";
    pub const ACTION_PREFIX: &str = "[ACTION_";
    pub const ACTION_GATE_SECURITY_VIOLATION: &str = "[ACTION_GATE_SECURITY_VIOLATION]";
    pub const ANTI_LOOP: &str = "[ANTI-LOOP]";
    pub const AST_TARGET_STALLED: &str = "[AST_TARGET_STALLED]";
    pub const AST_TARGET_STALLED_PREFIX: &str = "[AST_TARGET_STALLED]:";
    pub const ATOMIC_PATCH_OK: &str = "[ATOMIC_PATCH_OK]";
    pub const AUTO_HALT_REJECT: &str = "[AUTO_HALT_REJECT]";
    pub const ACTION_GATE_BLOCKED: &str = "[ACTION_GATE_BLOCKED]";
    pub const AUTO_VERIFY_READ: &str = "[AUTO_VERIFY_READ]";
    pub const CACHE_HIT: &str = "[CACHE_HIT]";
    pub const CITATION_PREFLIGHT: &str = "[CITATION PREFLIGHT]";
    pub const CMD_ERR: &str = "[CMD_ERR]";
    pub const CMD_FAILED: &str = "[CMD_FAILED]";
    pub const CMD_HASH: &str = "[CMD_HASH]";
    pub const CMD_OK: &str = "[CMD_OK]";
    pub const CMD_PREFIX: &str = "[CMD_";
    pub const CODER_RECOVERY: &str = "[CODER_RECOVERY]";
    pub const COMPILE_FAIL: &str = "[COMPILE_FAIL]";
    pub const COMPILE_OK: &str = "[COMPILE_OK]";
    pub const CONF_STATE_HASH_PREFIX: &str = "[CONF_STATE_HASH:";
    pub const CONF_STATE_PREFIX: &str = "[CONF_STATE_";
    pub const CONF_STATE_REASON_PREFIX: &str = "[CONF_STATE_REASON:";
    pub const CONFORMANCE_EDIT_NOTE: &str = "[CONFORMANCE_EDIT_NOTE]";
    pub const CONFORMANCE_TAG_PREFIX: &str = "[CONFORMANCE";
    pub const CONFORMANCE_FILE_SLICE: &str = "[CONFORMANCE_FILE_SLICE]";
    pub const CONFORMANCE_PASSED: &str = "[CONFORMANCE_PASSED]";
    pub const CONFORMANCE_PROGRESS: &str = "[CONFORMANCE_PROGRESS]";
    pub const CONFORMANCE_PREFIX: &str = "[CONFORMANCE_";
    pub const CONFORMANCE_PROGRESS_STEP: &str = "[CONFORMANCE_PROGRESS_STEP]";
    pub const CONTENT_TRUNCATED_PREFIX: &str = "[CONTENT TRUNCATED";
    pub const CONTENT_TRUNCATED_SAVE_TOKENS: &str = "[CONTENT TRUNCATED TO SAVE TOKENS.";
    pub const CONTRACT_FIRST_FORCED: &str = "[CONTRACT_FIRST_FORCED]";
    pub const COVERAGE_PREFIX: &str = "[COVERAGE";
    pub const CRITIC_EMPTY: &str = "[CRITIC_EMPTY]";
    pub const CRITIC_FACT_OVERRIDE: &str = "[CRITIC_FACT_OVERRIDE]";
    pub const CRITIC_PREFIX: &str = "[CRITIC_";
    pub const CRITIC_REPEAT_VETO: &str = "[CRITIC_REPEAT_VETO]";
    pub const CRITIC_UNAVAILABLE: &str = "[CRITIC_UNAVAILABLE]";
    pub const CRITIC_VETO: &str = "[CRITIC_VETO]";
    pub const CRITIC_VETO_PREFIX: &str = "[CRITIC_VETO";
    pub const CURRENT_FILE_STATE: &str = "[CURRENT_FILE_STATE]";
    pub const DAG_LINEAGE_COMPLETE_EXACT: &str = "[DAG LINEAGE COMPLETE]";
    pub const DAG_LINEAGE_COMPLETE_PREFIX: &str = "[DAG LINEAGE COMPLETE";
    pub const DAG_LINEAGE_INHERITED_EXACT: &str = "[DAG LINEAGE INHERITED EVIDENCE]";
    pub const DAG_LINEAGE_INHERITED_PREFIX: &str = "[DAG LINEAGE INHERITED EVIDENCE";
    pub const DAG_LINEAGE_PREFIX: &str = "[DAG LINEAGE";
    pub const DEPENDENCY_LINEAGE_PREFIX: &str = "[DEPENDENCY LINEAGE FROM";
    pub const DIFF_PATCH_OK: &str = "[DIFF_PATCH_OK]";
    pub const DIFF_PATCH_REJECTED: &str = "[DIFF_PATCH_REJECTED]";
    pub const DIFF_PREFIX: &str = "[DIFF_";
    pub const DIRECTIVE: &str = "[DIRECTIVE]";
    pub const ELLIPSIS_PREFIX: &str = "[... ";
    pub const END_CONFORMANCE_FILE_SLICE: &str = "[END_CONFORMANCE_FILE_SLICE]";
    pub const END_INHERITED_PREFIX: &str = "[END_INHERITED";
    pub const END_PINNED_PREFIX: &str = "[END PINNED";
    pub const EXPECTED_COMPILE_ERROR: &str = "[EXPECTED_COMPILE_ERROR]";
    pub const HALT: &str = "[HALT]";
    pub const HALT_DETERMINISTIC_OK: &str = "[HALT] Deterministic contract is satisfied.";
    pub const HALT_PRE_GATE_HINT: &str = "[HALT_PRE_GATE_HINT]";
    pub const HALT_PREFIX: &str = "[HALT";
    pub const HALT_REJECTED: &str = "[HALT_REJECTED]";
    pub const HALT_REJECTED_PREFIX: &str = "[HALT_REJECTED";
    pub const HALT_REJECTED_REPORT: &str = "[HALT_REJECTED_REPORT]";
    pub const HALT_REJECTED_SUMMARY_MISMATCH: &str = "[HALT_REJECTED_SUMMARY_MISMATCH]";
    pub const HALT_REJECTED_SYMBOLS: &str = "[HALT_REJECTED_SYMBOLS]";
    pub const HALT_REJECTED_VERIFY_READ: &str = "[HALT_REJECTED_VERIFY_READ]";
    pub const INHERITED_EVIDENCE_BODY_PREFIX: &str = "[INHERITED_EVIDENCE_BODY_";
    pub const LEGACY_CMD_PREFIX: &str = "[CMD:";
    pub const LOOP_PREFIX: &str = "[LOOP_";
    pub const LOOP_VETO: &str = "[LOOP_VETO]";
    pub const MIRROR_DELEGATION_PREFIX: &str = "[MIRROR_DELEGATION_";
    pub const MIRROR_DELEGATION_REQUESTED: &str = "[MIRROR_DELEGATION_REQUESTED]";
    pub const MUTATION_REVERTED: &str = "[MUTATION_REVERTED]";
    pub const NODE_PHASE: &str = "[NODE PHASE]";
    pub const OBJECTIVE: &str = "[OBJECTIVE]";
    pub const PARSE_FAULT: &str = "[PARSE_FAULT]";
    pub const PARSE_FAULT_ACTION: &str = "[PARSE_FAULT_ACTION]";
    pub const PARSE_FAULT_HASH_PREFIX: &str = "[PARSE_FAULT_HASH:";
    pub const PARSE_FAULT_ITEM: &str = "[PARSE_FAULT_ITEM]";
    pub const PARSE_FAULT_SCHEMA: &str = "[PARSE_FAULT_SCHEMA]";
    pub const PARSE_PREFIX: &str = "[PARSE_";
    pub const PATCH_FUNCTION_OK: &str = "[PATCH_FUNCTION_OK]";
    pub const PATCH_IDEMPOTENT_OK: &str = "[PATCH_IDEMPOTENT_OK]";
    pub const PATCH_MUTATION_VERIFIED: &str = "[PATCH_MUTATION_VERIFIED]";
    pub const PATCH_OK: &str = "[PATCH_OK]";
    pub const PATH_DOES_NOT_EXIST: &str = "[PATH_DOES_NOT_EXIST]";
    pub const PHYSICAL_SESSION_EVIDENCE: &str = "[PHYSICAL SESSION EVIDENCE]";
    pub const PRIOR_CONFORMANCE_FAILED: &str = "[PRIOR_CONFORMANCE_FAILED]";
    pub const PRIOR_PARSE_FAULT: &str = "[PRIOR_PARSE_FAULT]";
    pub const PRIOR_PREFIX: &str = "[PRIOR_";
    pub const PROPOSITION: &str = "[PROPOSITION]";
    pub const READ_CHUNK_OK: &str = "[READ_CHUNK_OK]";
    pub const READ_FUNCTION_OK: &str = "[READ_FUNCTION_OK]";
    pub const READ_OK: &str = "[READ_OK]";
    pub const READ_ONLY_VIOLATION: &str = "[READ_ONLY_VIOLATION]";
    pub const READ_PREFIX: &str = "[READ_";
    pub const RECON_REQUESTED: &str = "[RECON_REQUESTED]";
    pub const REFUSAL_HALT_EMITTED: &str = "[REFUSAL_HALT_EMITTED]";
    pub const REPLACE_LINES_OK: &str = "[REPLACE_LINES_OK]";
    pub const REPLACE_LINES_REJECTED: &str = "[REPLACE_LINES_REJECTED]";
    pub const REPLACE_PREFIX: &str = "[REPLACE_";
    pub const RUN_TESTS_OK: &str = "[RUN_TESTS_OK]";
    pub const SEARCH_CHECKED_OK: &str = "[SEARCH_CHECKED_OK]";
    pub const SEARCH_CODE_ERROR: &str = "[SEARCH_CODE_ERROR]";
    pub const SEARCH_CODE_OK: &str = "[SEARCH_CODE_OK]";
    pub const SEARCH_MEMORY_EMPTY: &str = "[SEARCH_MEMORY_EMPTY]";
    pub const SEARCH_MEMORY_OK: &str = "[SEARCH_MEMORY_OK]";
    pub const SEARCH_OK: &str = "[SEARCH_OK]";
    pub const SEARCH_PREFIX: &str = "[SEARCH_";
    pub const STRATEGY_PREFIX: &str = "[STRATEGY_";
    pub const STRATEGY_VIOLATION: &str = "[STRATEGY_VIOLATION]";
    pub const STUCK_FORCED_REREAD: &str = "[STUCK_FORCED_REREAD]";
    pub const STUCK_HALT_INJECTED: &str = "[STUCK_HALT_INJECTED]";
    pub const TEST_FAILED: &str = "[TEST_FAILED]";
    pub const TEST_OK: &str = "[TEST_OK]";
    pub const TIMEOUT: &str = "[TIMEOUT]";
    pub const VERIFY_OK: &str = "[VERIFY_OK]";
    pub const VERIFY_PREFIX: &str = "[VERIFY_";
    pub const VERIFY_READ_PENDING: &str = "[VERIFY_READ_PENDING]";
    pub const VERIFY_CMD_PHASE: &str = "[VERIFY_CMD_PHASE]";
    pub const VERIFY_CMD_PHASE_TAG: &str = "VERIFY_CMD_PHASE";
    pub const VERIFY_READ_PREFIX: &str = "[VERIFY_READ";
    pub const WRITE_ACCEPTED: &str = "[WRITE_ACCEPTED]";
    pub const WRITE_CONFORMANCE_FAILED: &str = "[WRITE_CONFORMANCE_FAILED]";
    pub const WRITE_CONFORMANCE_PREFIX: &str = "[WRITE_CONFORMANCE_";
    pub const WRITE_NOOP: &str = "[WRITE_NOOP]";
    pub const WRITE_OK: &str = "[WRITE_OK]";
    pub const WRITE_REWRITE_REQUIRED: &str = "[WRITE_REWRITE_REQUIRED]";
    pub const WRITE_PREFIX: &str = "[WRITE_";
    pub const WRITE_TRUNCATION: &str = "[WRITE_TRUNCATION]";
}

pub const MUTATION_TAGS: [&str; 4] =
    [tag::WRITE_OK, tag::PATCH_FUNCTION_OK, tag::REPLACE_LINES_OK, tag::DIFF_PATCH_OK];

pub const WRITE_OR_PATCH_TAGS: [&str; 5] = [
    tag::WRITE_OK,
    tag::WRITE_NOOP,
    tag::DIFF_PATCH_OK,
    tag::REPLACE_LINES_OK,
    tag::PATCH_FUNCTION_OK,
];

pub const PATCH_SATISFIED_TAGS: [&str; 4] =
    [tag::PATCH_FUNCTION_OK, tag::PATCH_IDEMPOTENT_OK, tag::DIFF_PATCH_OK, tag::REPLACE_LINES_OK];

pub const RECON_TAGS: [&str; 5] =
    [tag::READ_OK, tag::READ_FUNCTION_OK, tag::READ_CHUNK_OK, tag::SEARCH_CODE_OK, tag::CMD_OK];

pub const READ_TAGS: [&str; 3] = [tag::READ_OK, tag::READ_CHUNK_OK, tag::READ_FUNCTION_OK];

pub const SOURCE_RECON_TAGS: [&str; 5] = [
    tag::READ_OK,
    tag::READ_CHUNK_OK,
    tag::READ_FUNCTION_OK,
    tag::SEARCH_CODE_OK,
    tag::SEARCH_MEMORY_OK,
];

pub const LINEAGE_KEEP_TAGS: [&str; 10] = [
    tag::READ_OK,
    tag::READ_CHUNK_OK,
    tag::SEARCH_CODE_OK,
    tag::CMD_OK,
    tag::WRITE_OK,
    tag::WRITE_NOOP,
    tag::PATCH_FUNCTION_OK,
    tag::PATCH_IDEMPOTENT_OK,
    tag::DIFF_PATCH_OK,
    tag::REPLACE_LINES_OK,
];

const READ_BODY_RESET_TAGS: [&str; 6] = [
    tag::PROPOSITION,
    tag::READ_OK,
    tag::READ_CHUNK_OK,
    tag::WRITE_OK,
    tag::CMD_OK,
    tag::SEARCH_CODE_OK,
];

#[inline]
pub fn starts_with_any(line: &str, tags: &[&str]) -> bool {
    let t = line.trim_start();
    tags.iter().any(|m| t.starts_with(m))
}

#[cfg(test)]
mod tests;
