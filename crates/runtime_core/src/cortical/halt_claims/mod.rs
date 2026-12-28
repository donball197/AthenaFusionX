//! Deterministic check of a HALT report's backticked symbol claims against
//! the evidence the session actually read. Pure: no logging, no I/O.
//!
//! POLICY: bare `fn_name` citations are valid when the symbol appears in
//! the READ_* verification corpus. Only explicit "lines X-Y" claims are
//! required to match the coverage ledger spans.

mod conflicts;
mod outline;
mod pub_claims;
mod substance;
mod symbols;

pub use conflicts::{
    pass_count_conflicts, quoted_signature_conflicts, write_report_claim_conflicts,
};
pub use outline::{
    function_outline, function_spans, range_defects, read_lines, unsupported_absence_paths,
};
pub(crate) use pub_claims::is_grounding_skip_token;
pub use pub_claims::{check_pub_claims_for_objective, wants_pub_items};
pub use substance::{report_defects, report_defects_for_objective, report_text};
pub use symbols::{
    halt_root_cause_conflicts_with_artifact, unverified_symbols_in_halt, verification_corpus,
    write_report_unsupported_absences, write_report_unverified_symbols,
    write_report_unverified_with_suggestions,
};
pub(crate) use symbols::{is_ident, word_present, SKIP};

/// Report-style artifacts only; source files are never gated here.
pub fn is_report_artifact(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".txt") || p.ends_with(".md")
}

/// Strip lineage sections from a composite mission so that
/// `wants_pub_items` only inspects the node's own objective and the
/// root directive — not evidence inherited from sibling/parent nodes
/// (which frequently contains `pub struct` propositions from upstream
/// `[PROPOSITION] ... Defined symbols: pub struct X` lines).
pub(super) fn strip_lineage(text: &str) -> &str {
    let cut = [
        text.find(crate::evidence_markers::tag::DEPENDENCY_LINEAGE_PREFIX),
        text.find(crate::evidence_markers::tag::DAG_LINEAGE_PREFIX),
        text.find("LINEAGE CONTEXT:"),
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(text.len());
    &text[..cut]
}

pub fn halt_defects(report: &str, local_evidence: &str) -> Vec<String> {
    halt_defects_for_objective(report, local_evidence, "")
}

pub fn halt_defects_for_objective(
    report: &str,
    local_evidence: &str,
    objective: &str,
) -> Vec<String> {
    // Symbol verification MUST run against the raw evidence blob, not the
    // read_lines map. read_lines exists for line-number tracking
    // (function_spans); using its values as a symbol corpus drops any file
    // body that truncation, chunk overlap, or line-number gaps prevented
    // read_lines from mapping, producing false "symbol not found" rejections
    // on files that were genuinely read in full (see distributed_scheduler.rs
    // vs. remote_synthesize rejection). verification_corpus already strips
    // [HALT lines and preserves FULL FILE CONTENT / CONTENT blocks verbatim.
    let corpus = verification_corpus(local_evidence, "");
    let lines = read_lines(local_evidence);
    let spans = function_spans(&lines);
    let mut out = Vec::new();
    let obj_clean = strip_lineage(objective);
    let bad: Vec<String> = unverified_symbols_in_halt(report, &corpus)
        .into_iter()
        .filter(|s| !word_present(obj_clean, s))
        .collect();
    if !bad.is_empty() {
        out.push(format!("symbols not found in the file content read: {}", bad.join(", ")));
    }
    out.extend(unsupported_absence_paths(report, local_evidence));
    out.extend(report_defects_for_objective(report, &corpus, obj_clean));
    out.extend(range_defects(report, &spans, 20));
    out
}

pub(in crate::cortical::halt_claims) use symbols::is_word_char;

#[cfg(test)]
pub(super) use symbols::{unsupported_absence_symbols, unverified_symbols};
