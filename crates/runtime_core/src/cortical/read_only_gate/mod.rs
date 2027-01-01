//! READ-ONLY mission enforcement helpers (pure, no `self`).
//!
//! An allowlist screen for shell commands. It narrows what a read-only
//! mission can run; it is NOT a sandbox (see the PodmanShield note).

mod command_safety;
mod mission_intent;
#[cfg(test)]
mod tests;

pub(crate) use command_safety::{
    is_read_only_safe_command, is_required_report_write, violates_read_only,
};
pub(crate) use mission_intent::{has_unscoped_negated_phrase, mission_read_only_intent};
#[cfg(test)]
pub(crate) use mission_intent::{
    contains_word_start, mission_declares_read_only, negated_mutation_sentence,
};
