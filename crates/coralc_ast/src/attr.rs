//! Attributes and visibility.

use coralc_lexer::token::TokenTree;

use crate::node::{Ident, Literal, Node};
use crate::path::SimplePath;

/// Visibility qualifier.
pub type Visibility = Node<VisibilityKind>;

/// Payload of a [`Visibility`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisibilityKind {
    /// Restriction written inside `pub(...)`; `None` means unrestricted `pub`.
    pub restriction: Option<Restriction>,
}

/// Visibility restriction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restriction {
    /// `pub(crate)`.
    Crate,
    /// `pub(super)`.
    Super,
    /// `pub(self)`.
    SelfValue,
}

/// Attribute, including doc comments desugared to `#[doc = "..."]`.
pub type Attribute = Node<AttributeKind>;

/// Payload of an [`Attribute`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttributeKind {
    /// Whether this is an inner attribute (`#![...]`).
    pub inner: bool,
    /// Attribute path.
    pub path: SimplePath,
    /// Optional attribute input.
    pub input: Option<AttributeInput>,
}

/// Input of an attribute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttributeInput {
    /// Parenthesized token trees, as in `#[derive(Clone)]`.
    Paren(Vec<TokenTree>),
    /// Literal value, as in `#[doc = "..."]`.
    Eq(Literal),
    /// Braced token trees.
    Brace(Vec<TokenTree>),
}

/// Named struct field.
pub type Field = Node<FieldKind>;

/// Payload of a [`Field`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldKind {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Field visibility.
    pub visibility: Option<Visibility>,
    /// Field name.
    pub name: Ident,
    /// Field type.
    pub ty: crate::types::Type,
}

/// Tuple struct or tuple variant field.
pub type TupleField = Node<TupleFieldKind>;

/// Payload of a [`TupleField`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TupleFieldKind {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Field visibility.
    pub visibility: Option<Visibility>,
    /// Field type.
    pub ty: crate::types::Type,
}
