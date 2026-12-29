//! Single owner of marker parsing, read-body stripping, and derived facts.
//!
//! Authenticity contract:
//! - In production, `executor.rs` neutralizes marker lookalikes in all
//!   untrusted tool outputs (`READ_OK`, `READ_CHUNK_OK`, `READ_FUNCTION_OK`,
//!   `CMD_OK` command/stdout/stderr, search snippets, scraped pages, `HALT`
//!   reasoning) via `evidence_markers::defang_markers` (`U+2060` prefix).
//! - As defense in depth (and for raw unit-test strings), `parse_scoped`
//!   strips `FULL FILE CONTENT:` / `CONTENT:` bodies via
//!   `strip_read_bodies_for_markers`, and `ParseScope::OwnOnly` additionally
//!   drops inherited `[DAG LINEAGE INHERITED EVIDENCE ...]` blocks via
//!   `evidence_markers::own_evidence`. (Un-defanged `CMD_OK` `STDOUT:` text
//!   is not body-stripped, matching existing gate behavior.)

mod facts;
mod parser;
mod records;
mod types;

#[cfg(test)]
#[path = "tests.rs"]
mod unit_tests;

pub(crate) use facts::critic_vetoed_non_halt_after_progress;
pub use facts::{derive_facts, parse, parse_scoped, EvidenceLedger, Facts};
pub use records::{
    is_bracket_marker, parse_records, parse_records_scoped, render_records,
    strip_read_bodies_for_markers, EvidenceRecord,
};
pub use types::{ControlSignal, EvidenceEvent, HaltRejectKind, ParseScope, PatchKind};
