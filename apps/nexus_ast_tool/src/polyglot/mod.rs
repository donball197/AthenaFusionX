//! Polyglot Language Engine & Universal Symbol Discovery
//! Enforcing Zero Fragmentation (Strict 0.23.x ABI)

mod language;
mod patch_verify;
mod scanner;
mod write_validation;

pub use language::{
    PolyglotSymbol, SecurityFinding, SecurityRule, SupportedLanguage, TreeSitterParseStatus,
};
pub use scanner::{extract_query_var, find_concat_assignment};
pub use write_validation::validate_code_write;

pub struct PolyglotScanner;
