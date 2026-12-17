//! Coral lexer: tokens, spans, diagnostics and macro token trees.
//!
//! The lexer expects text that has already been normalized by
//! [`coralc_span::SourceMap`]: valid UTF-8, no BOM and only `\n` line endings.

mod emit;
pub mod lexer;
pub mod token;
pub mod tree;

pub use lexer::{LexOutput, is_module_identifier, lex};
pub use tree::{SYNTAX_NESTING_LIMIT, TreeOutput, build_token_trees};
