//! Node identity and leaf nodes shared by the Coral AST.

use std::fmt;

use coralc_lexer::token::LiteralKind as LexicalLiteralKind;
use coralc_span::Span;

/// Stable identity of one AST node within a single parse.
///
/// Identifiers are assigned deterministically by the parser; the same input
/// always produces the same identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(u32);

impl NodeId {
    /// Creates a node identifier from its raw value.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the raw value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "#{}", self.0)
    }
}

/// One AST node with its identity, source span and payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node<K> {
    /// Stable node identity.
    pub id: NodeId,
    /// Byte span in the normalized source file.
    pub span: Span,
    /// Node payload.
    pub kind: K,
}

impl<K> Node<K> {
    /// Creates a node.
    #[must_use]
    pub const fn new(id: NodeId, span: Span, kind: K) -> Self {
        Self { id, span, kind }
    }
}

/// Identifier.
pub type Ident = Node<IdentKind>;

/// Payload of an [`Ident`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IdentKind {
    /// Source spelling.
    pub name: String,
}

/// Lifetime such as `'a`, `'static` or `'_`.
pub type Lifetime = Node<LifetimeKind>;

/// Payload of a [`Lifetime`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LifetimeKind {
    /// Name without the leading apostrophe.
    pub name: String,
}

/// Loop label such as `'outer:`.
pub type Label = Node<LabelKind>;

/// Payload of a [`Label`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LabelKind {
    /// Name without the leading apostrophe.
    pub name: String,
}

/// Literal expression or pattern.
pub type Literal = Node<LiteralKind>;

/// Payload of a [`Literal`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiteralKind {
    /// Lexical category and suffix details; absent for synthesized booleans.
    pub lexical: Option<LexicalLiteralKind>,
    /// Source spelling, including quotes and suffixes.
    pub text: String,
}
