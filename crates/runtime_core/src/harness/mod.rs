//! Typed evidence + completion contract harness.
//!
//! This module provides structured evidence tracking and a completion
//! gate that prevents tasks from being marked done without meeting
//! their declared evidence requirements.
//!
//! PR 1: Foundation types and pure verification.
//! PR 2: Wire one real flow through `try_complete`.
//! PR 3: Typed `NodeResult` for DAG inter-node communication.
//! PR 4: Mission-level contract on the DAG plan.

pub mod complete;
pub mod contract;
pub mod evidence;
pub mod task;
pub mod verifier;

// Re-export the key types for convenience.
pub use complete::try_complete;
pub use contract::{CompletionContract, EvidenceRequirement, RiskTier};
pub use evidence::{detect_repetition, EvidenceKind, EvidenceRecord, Freshness};
pub use task::{Task, TaskId, TaskStatus};
pub use verifier::verify;
