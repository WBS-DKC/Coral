//! Compile-time tag expressions.

use crate::node::{Ident, Node};

/// Tag expression used by tag clauses, contracts and `#` checks.
pub type TagExpr = Node<TagExprKind>;

/// Payload of a [`TagExpr`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TagExprKind {
    /// An atomic tag name.
    Atom(Ident),
    /// Logical negation `!expr`.
    Not(Box<TagExpr>),
    /// Difference `left - right`.
    Diff(Box<TagExpr>, Box<TagExpr>),
    /// Conjunction `left & right`.
    And(Box<TagExpr>, Box<TagExpr>),
    /// Disjunction `left | right`.
    Or(Box<TagExpr>, Box<TagExpr>),
    /// Parenthesized expression.
    Paren(Box<TagExpr>),
}

/// Tag clause attached to a complete type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagClause {
    /// Whether the clause uses `with` (`true`) or `without` (`false`).
    pub positive: bool,
    /// Required tag expression.
    pub tag: TagExpr,
}
