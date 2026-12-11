//! Recursive-descent and Pratt parser for the Coral language.
//!
//! The parser consumes the token stream produced by [`coralc_lexer`] and
//! returns a full [`coralc_ast::items::File`] even when diagnostics were
//! emitted. Recovery is best-effort; callers must check
//! [`ParseOutput::has_errors`] before trusting the tree.

mod parser;

pub use parser::{
    FragmentOutput, ParseOutput, parse, parse_expression_fragment, parse_pattern_fragment,
    parse_statement_fragment, parse_type_fragment,
};
