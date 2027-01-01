mod matching;
#[cfg(test)]
mod tests;
mod write_checks;

pub(in crate::cortical::halt_claims) use matching::is_word_char;
pub(crate) use matching::{is_ident, word_present, SKIP};
pub use matching::verification_corpus;
#[cfg(test)]
pub use matching::{unsupported_absence_symbols, unverified_symbols};
pub use write_checks::{
    halt_root_cause_conflicts_with_artifact, unverified_symbols_in_halt,
    write_report_unsupported_absences, write_report_unverified_symbols,
    write_report_unverified_with_suggestions,
};
