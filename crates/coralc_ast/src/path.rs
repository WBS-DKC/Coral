//! Paths, path segments and generic arguments.

use crate::expressions::Expr;
use crate::node::{Ident, Lifetime, Node};
use crate::types::Type;

/// One identifier inside a path, including path keywords.
pub type PathIdent = Node<PathIdentKind>;

/// Payload of a [`PathIdent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathIdentKind {
    /// Ordinary identifier.
    Ident(String),
    /// `self`.
    SelfValue,
    /// `Self`.
    SelfType,
    /// `super`.
    Super,
    /// `crate`.
    Crate,
}

impl PathIdentKind {
    /// Returns the identifier text this name or path keyword spells.
    #[must_use]
    pub fn as_name(&self) -> &str {
        match self {
            PathIdentKind::Ident(name) => name,
            PathIdentKind::SelfValue => "self",
            PathIdentKind::SelfType => "Self",
            PathIdentKind::Super => "super",
            PathIdentKind::Crate => "crate",
        }
    }
}

/// Simple path used by attributes and `use` trees.
pub type SimplePath = Node<SimplePathKind>;

/// Payload of a [`SimplePath`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimplePathKind {
    /// Whether the path begins with `::`.
    pub leading_colon: bool,
    /// Path segments.
    pub segments: Vec<PathIdent>,
}

/// Path segment in type position.
pub type TypeSegment = Node<TypeSegmentKind>;

/// Payload of a [`TypeSegment`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeSegmentKind {
    /// Segment identifier.
    pub ident: PathIdent,
    /// Generic arguments written directly as `<...>`.
    pub args: Option<GenericArgs>,
    /// Parenthesized arguments such as `Fn(i32) -> i32`.
    pub parenthesized: Option<ParenthesizedArgs>,
}

/// Parenthesized generic arguments of a function-like trait.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParenthesizedArgs {
    /// Parameter types.
    pub params: Vec<Type>,
    /// Optional return type.
    pub ret: Option<Type>,
}

/// Path in type position.
pub type TypePath = Node<TypePathKind>;

/// Payload of a [`TypePath`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypePathKind {
    /// Ordinary path.
    Plain {
        /// Whether the path begins with `::`.
        leading_colon: bool,
        /// Path segments.
        segments: Vec<TypeSegment>,
    },
    /// Qualified path of the form `<Type as Trait>::Segment...`.
    Qualified {
        /// Qualifying type.
        ty: Box<Type>,
        /// Optional trait path after `as`.
        trait_path: Option<Box<TypePath>>,
        /// Segments after `>::`.
        segments: Vec<TypeSegment>,
    },
}

/// Path segment in expression position.
pub type ExprSegment = Node<ExprSegmentKind>;

/// Payload of an [`ExprSegment`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExprSegmentKind {
    /// Segment identifier.
    pub ident: PathIdent,
    /// Turbofish arguments written as `::<...>`.
    pub generics: Option<GenericArgs>,
}

/// Path in expression position.
pub type ExprPath = Node<ExprPathKind>;

/// Payload of an [`ExprPath`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExprPathKind {
    /// Ordinary path.
    Plain {
        /// Whether the path begins with `::`.
        leading_colon: bool,
        /// Path segments.
        segments: Vec<ExprSegment>,
    },
    /// Qualified path of the form `<Type as Trait>::Segment...`.
    Qualified {
        /// Qualifying type.
        ty: Box<Type>,
        /// Optional trait path after `as`.
        trait_path: Option<Box<TypePath>>,
        /// Segments after `>::`.
        segments: Vec<ExprSegment>,
    },
}

/// Generic argument list.
pub type GenericArgs = Node<GenericArgsKind>;

/// Payload of a [`GenericArgs`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenericArgsKind {
    /// Arguments in source order.
    pub args: Vec<GenericArg>,
}

/// One generic argument.
pub type GenericArg = Node<GenericArgKind>;

/// Payload of a [`GenericArg`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GenericArgKind {
    /// Lifetime argument.
    Lifetime(Lifetime),
    /// Type argument.
    Type(Type),
    /// Constant argument.
    Const(ConstArg),
    /// Associated type binding such as `Item = i32`.
    Assoc {
        /// Associated type name.
        name: Ident,
        /// Bound type.
        ty: Type,
    },
}

/// Constant generic argument.
pub type ConstArg = Node<ConstArgKind>;

/// Payload of a [`ConstArg`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstArgKind {
    /// Literal constant.
    Literal(crate::node::Literal),
    /// Constant path.
    Path(ExprPath),
    /// Shape list such as `[B, C, H, W]`.
    Shape(Vec<ConstArg>),
    /// Braced constant expression.
    Block(Box<Expr>),
}
