//! Automated Self-Audit, External Pattern Adoption, and Shadow Worktree Gate.
//!
//! Provides three deterministic subsystems:
//! 1. `audit_mission_diagnostics`: mines runtime logs, `.athena/episodes.jsonl`,
//!    and workspace Rust sources for recurring faults and semantic stubs.
//! 2. `examine_external_repo`: safely inspects local or HTTPS GitHub repos
//!    (Rust + Python), maps symbols to AthenaFusionX crates, and emits an
//!    adoption report plus runnable mission directive.
//! 3. `verify_in_shadow_worktree`: creates an isolated `git worktree` under
//!    `/tmp`, enforces semantic stub checks, runs cargo checks/tests, and
//!    always cleans up via RAII `Drop`.

#[cfg(test)]
use crate::episodic::{contract_signature, Episode, EpisodeOutcome};

mod audit;
mod repo_examiner;
mod semantic_scanner;
mod shadow_verify;
mod types;

#[cfg(test)]
mod tests;

pub use audit::{audit_mission_diagnostics, audit_mission_diagnostics_to};
pub use repo_examiner::{examine_external_repo, examine_external_repo_with_roots};
pub use semantic_scanner::scan_rust_semantic_defects;
pub use shadow_verify::verify_in_shadow_worktree;
pub use types::*;

pub(super) const DEFAULT_RESEARCH_DIR: &str = "/root/athena-research";
pub(super) const MAX_LOG_TAIL_LINES: usize = 2500;
pub(super) const MAX_SCAN_FILES: usize = 2000;
pub(super) const MAX_FILE_BYTES: u64 = 512 * 1024;
pub(super) const SKIP_DIRS: &[&str] = &[
    "target",
    ".git",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    ".nexus",
    ".surgical_backup",
    ".athena",
];
