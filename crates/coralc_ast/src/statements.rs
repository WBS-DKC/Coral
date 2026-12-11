//! Statement and block syntax.

use crate::attr::Attribute;
use crate::expressions::Expr;
use crate::items::Item;
use crate::node::{Ident, Lifetime, Node};
use crate::path::ExprPath;
use crate::patterns::Pattern;
use crate::tags::TagExpr;
use crate::types::Type;

/// Braced block with statements and an optional tail expression.
pub type Block = Node<BlockKind>;

/// Payload of a [`Block`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockKind {
    /// Statements in source order, including inner attributes.
    pub statements: Vec<Stmt>,
    /// Tail expression without `;`.
    pub tail: Option<Box<Expr>>,
}

/// Statement.
pub type Stmt = Node<StmtKind>;

/// Payload of a [`Stmt`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StmtKind {
    /// A lone `;`.
    Empty,
    /// `let` statement.
    Let {
        /// Bound pattern.
        pattern: Pattern,
        /// Optional type annotation.
        ty: Option<Type>,
        /// Initializer.
        init: LetInitializer,
    },
    /// `assert` statement evaluated at compile time.
    CompileAssert(Expr),
    /// `trust` statement.
    Trust {
        /// Trusted place.
        place: Place,
        /// Required tag expression.
        tag: TagExpr,
    },
    /// `do { ... } while condition;`
    DoWhile {
        /// Optional loop label.
        label: Option<Lifetime>,
        /// Body block.
        body: Block,
        /// Loop condition.
        condition: Expr,
    },
    /// Item nested in a block.
    Item(Item),
    /// Expression statement.
    Expr {
        /// Outer attributes.
        attrs: Vec<Attribute>,
        /// Expression.
        expr: Expr,
        /// Whether the statement ends with `;`.
        semi: bool,
    },
    /// Inner attribute at the start of a block.
    InnerAttribute(Attribute),
}

/// Initializer of a `let` statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LetInitializer {
    /// `=` deep copy or `<-` ownership move.
    pub op: LetOp,
    /// Initializer expression.
    pub value: Expr,
}

/// Assignment-like operator of a `let` initializer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LetOp {
    /// `=`
    Copy,
    /// `<-`
    Move,
}

/// Place expression accepted by `trust`.
pub type Place = Node<PlaceKind>;

/// Payload of a [`Place`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaceKind {
    /// Named place.
    Path(ExprPath),
    /// Field projection.
    Field {
        /// Projected place.
        base: Box<Place>,
        /// Field name.
        field: Ident,
    },
    /// Index projection.
    Index {
        /// Projected place.
        base: Box<Place>,
        /// Index expression.
        index: Box<Expr>,
    },
    /// Dereference projection.
    Deref(Box<Place>),
}
