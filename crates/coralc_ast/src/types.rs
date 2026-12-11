//! Type syntax.

use crate::expressions::Expr;
use crate::generics::Bound;
use crate::node::{Lifetime, Node};
use crate::path::TypePath;
use crate::tags::TagClause;

/// Type with an optional outer tag clause.
pub type Type = Node<TypeKind>;

/// Payload of a [`Type`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeKind {
    /// Base type.
    pub base: BaseType,
    /// Tag clause attached to the complete type.
    pub tag_clause: Option<TagClause>,
}

/// Base type production.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BaseType {
    /// Shared or mutable reference.
    Reference {
        /// Optional explicit lifetime.
        lifetime: Option<Lifetime>,
        /// Whether the reference is mutable.
        mutable: bool,
        /// Referenced type.
        inner: Box<Type>,
    },
    /// Raw pointer.
    Pointer {
        /// Whether the pointer is mutable.
        mutable: bool,
        /// Pointee type.
        inner: Box<Type>,
    },
    /// Fixed-size array.
    Array {
        /// Element type.
        element: Box<Type>,
        /// Array length expression.
        length: Box<Expr>,
    },
    /// Slice.
    Slice(Box<Type>),
    /// Tuple, including the unit type.
    Tuple(Vec<Type>),
    /// Function pointer.
    Function {
        /// Parameter types.
        params: Vec<Type>,
        /// Optional return type.
        ret: Option<Box<Type>>,
    },
    /// Trait object.
    Dyn(Vec<Bound>),
    /// Opaque `impl Trait` type.
    ImplTrait(Vec<Bound>),
    /// Never type `!`.
    Never,
    /// Inferred type `_`.
    Infer,
    /// Named type path.
    Path(TypePath),
    /// Parenthesized type.
    Paren(Box<Type>),
}
