//! Advanced AST Mutation Strategy system with robust error handling.
//! Uses syn for safe semantic boundary detection, but preserves comments
//! by slicing the original source string rather than unparsing the AST.

mod replace_body;
mod strategies;
#[cfg(test)]
mod tests;
mod types_and_spans;

pub use replace_body::ReplaceFunctionBody;
pub use strategies::{
    all_strategies, get_strategy, ApplySuggestedReplacement, InsertComment, InsertEarlyReturn,
    MakePublic, PolyglotLanguage, PolyglotSplicer, RenameSymbol, ReplacePolyglotFunction,
    TreeSitterParse,
};
pub(crate) use types_and_spans::line_column_to_byte_offset;
pub use types_and_spans::{
    payload_introduces_unknown_crate, MutationError, MutationResult, MutationStrategy,
};
