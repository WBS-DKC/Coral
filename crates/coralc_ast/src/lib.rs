//! Abstract syntax tree for the Coral language.
//!
//! Every node carries a deterministic [`NodeId`] and a [`coralc_span::Span`].
//! Node identifiers are assigned deterministically by the parser.
//!
//! [`dump`] renders the tree in a deterministic, human-readable debug format
//! used by `coralc --emit=ast` and snapshot tests. The format is not stable.

pub mod attr;
pub mod expressions;
pub mod generics;
pub mod inline_asm;
pub mod items;
pub mod node;
pub mod path;
pub mod patterns;
pub mod statements;
pub mod tags;
pub mod types;

pub use node::{Ident, Label, Lifetime, Literal, Node, NodeId};

/// Renders an AST in the deterministic debug format.
#[must_use]
pub fn dump(file: &items::File) -> String {
    format!("{file:#?}\n")
}
