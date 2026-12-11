//! Pattern syntax.

use crate::attr::Attribute;
use crate::node::{Ident, Literal, Node};
use crate::path::{ExprPath, GenericArgs, PathIdent, TypePath};

/// Pattern.
pub type Pattern = Node<PatternKind>;

/// Payload of a [`Pattern`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatternKind {
    /// Numeric, boolean, character, byte or string literal pattern.
    Literal {
        /// Whether the literal is negated.
        negative: bool,
        /// Literal payload.
        literal: Literal,
    },
    /// Binding pattern with an optional subpattern.
    Ident {
        /// Whether the binding is mutable.
        mutable: bool,
        /// Binding name.
        name: Ident,
        /// Subpattern after `@`.
        subpattern: Option<Box<Pattern>>,
    },
    /// `_` pattern.
    Wildcard,
    /// `..` rest pattern.
    Rest,
    /// Parenthesized pattern such as `(a)`.
    Paren(Box<Pattern>),
    /// Tuple pattern.
    Tuple {
        /// Element patterns.
        items: Vec<Pattern>,
        /// Whether the final element is followed by a comma.
        trailing_comma: bool,
    },
    /// Struct pattern.
    Struct {
        /// Struct path.
        path: TypePath,
        /// Field patterns.
        fields: Vec<StructPatternField>,
    },
    /// Tuple struct pattern.
    TupleStruct {
        /// Struct path.
        path: TypePath,
        /// Element patterns.
        items: Vec<Pattern>,
        /// Whether the final element is followed by a comma.
        trailing_comma: bool,
    },
    /// Slice pattern.
    Slice {
        /// Element patterns.
        items: Vec<Pattern>,
        /// Whether the final element is followed by a comma.
        trailing_comma: bool,
    },
    /// Range pattern.
    Range {
        /// Lower bound.
        start: RangeBound,
        /// Upper bound.
        end: RangeBound,
        /// Whether the range is inclusive.
        inclusive: bool,
    },
    /// Path pattern such as `None`.
    Path(PathPattern),
    /// Or-pattern.
    Or {
        /// Whether a leading `|` was written.
        leading_pipe: bool,
        /// Alternatives.
        patterns: Vec<Pattern>,
    },
}

/// One field in a struct pattern.
pub type StructPatternField = Node<StructPatternFieldKind>;

/// Payload of a [`StructPatternField`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructPatternFieldKind {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Field content.
    pub field: StructPatternFieldValue,
}

/// Struct pattern field content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StructPatternFieldValue {
    /// `..` rest entry.
    Rest,
    /// Named field with an optional subpattern.
    Named {
        /// Field name.
        name: Ident,
        /// Subpattern after `:`.
        pattern: Option<Box<Pattern>>,
    },
}

/// Bound of a range pattern.
pub type RangeBound = Node<RangeBoundKind>;

/// Payload of a [`RangeBound`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RangeBoundKind {
    /// Numeric literal, optionally negated.
    Literal {
        /// Whether the literal is negated.
        negative: bool,
        /// Literal payload.
        literal: Literal,
    },
    /// Constant path.
    Path(ExprPath),
}

/// Path pattern.
pub type PathPattern = Node<PathPatternKind>;

/// Payload of a [`PathPattern`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathPatternKind {
    /// Whether the path begins with `::`.
    pub leading_colon: bool,
    /// Path segments.
    pub segments: Vec<PathIdent>,
    /// Optional trailing `::<...>` arguments.
    pub generics: Option<GenericArgs>,
}
