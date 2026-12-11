//! Expression syntax.

use coralc_lexer::token::TokenTree;

use crate::attr::Attribute;
use crate::node::{Ident, Lifetime, Literal, Node};
use crate::path::{ExprPath, GenericArgs};
use crate::statements::Block;
use crate::tags::TagExpr;
use crate::types::Type;

/// Expression.
pub type Expr = Node<ExprKind>;

/// Payload of an [`Expr`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExprKind {
    /// Literal value.
    Literal(Literal),
    /// Path expression.
    Path(ExprPath),
    /// Struct literal.
    Struct {
        /// Struct path.
        path: ExprPath,
        /// Fields in source order.
        fields: Vec<StructExprField>,
    },
    /// Parenthesized expression `(e)`.
    Paren(Box<Expr>),
    /// Tuple expression.
    Tuple {
        /// Element expressions.
        items: Vec<Expr>,
        /// Whether the final element is followed by a comma.
        trailing_comma: bool,
    },
    /// Array expression.
    Array {
        /// Element expressions.
        items: Vec<Expr>,
        /// Whether the final element is followed by a comma.
        trailing_comma: bool,
    },
    /// Array repeat expression `[value; count]`.
    Repeat {
        /// Repeated value.
        value: Box<Expr>,
        /// Repetition count.
        count: Box<Expr>,
    },
    /// Block expression.
    Block(Block),
    /// Conditional expression.
    If {
        /// Condition.
        condition: Box<Expr>,
        /// Then branch.
        then_branch: Block,
        /// Optional else branch.
        else_branch: Option<ElseBranch>,
    },
    /// Match expression.
    Match {
        /// Scrutinee.
        scrutinee: Box<Expr>,
        /// Arms in source order.
        arms: Vec<MatchArm>,
    },
    /// `loop` expression.
    Loop {
        /// Optional loop label.
        label: Option<Lifetime>,
        /// Loop body.
        body: Block,
    },
    /// `while` expression.
    While {
        /// Optional loop label.
        label: Option<Lifetime>,
        /// Condition.
        condition: Box<Expr>,
        /// Loop body.
        body: Block,
    },
    /// `for` expression.
    For {
        /// Optional loop label.
        label: Option<Lifetime>,
        /// Iteration pattern.
        pattern: crate::patterns::Pattern,
        /// Iterator expression.
        iterator: Box<Expr>,
        /// Loop body.
        body: Block,
    },
    /// Closure expression.
    Closure {
        /// Whether the closure captures by move.
        is_move: bool,
        /// Parameters.
        params: Vec<ClosureParam>,
        /// Closure body.
        body: ClosureBody,
    },
    /// `unsafe` block expression.
    Unsafe(Block),
    /// `try` block expression.
    TryBlock(Block),
    /// GPU launch expression.
    Launch {
        /// Kernel path.
        kernel: ExprPath,
        /// Grid dimensions.
        grid: Box<Expr>,
        /// Block dimensions.
        block: Box<Expr>,
        /// Kernel arguments.
        args: Vec<Expr>,
    },
    /// Macro invocation expression.
    MacroCall {
        /// Macro name.
        name: MacroName,
        /// Delimited token tree passed to the macro.
        tree: TokenTree,
    },
    /// `return` expression.
    Return(Option<Box<Expr>>),
    /// `break` expression.
    Break {
        /// Optional loop label.
        label: Option<Lifetime>,
        /// Optional result value.
        value: Option<Box<Expr>>,
    },
    /// `continue` expression.
    Continue {
        /// Optional loop label.
        label: Option<Lifetime>,
    },
    /// Unary operation.
    Unary {
        /// Operator.
        op: UnaryOp,
        /// Operand.
        operand: Box<Expr>,
    },
    /// Binary operation.
    Binary {
        /// Operator.
        op: BinaryOp,
        /// Left operand.
        left: Box<Expr>,
        /// Right operand.
        right: Box<Expr>,
    },
    /// Explicit cast.
    Cast {
        /// Converted expression.
        expr: Box<Expr>,
        /// Target type.
        ty: Type,
    },
    /// Assignment or assignment-like operation.
    Assign {
        /// Assignment operator.
        op: AssignOp,
        /// Assigned place.
        left: Box<Expr>,
        /// Value expression.
        right: Box<Expr>,
    },
    /// Range expression.
    Range {
        /// Optional lower bound.
        start: Option<Box<Expr>>,
        /// Optional upper bound.
        end: Option<Box<Expr>>,
        /// Whether the range is inclusive.
        inclusive: bool,
    },
    /// Field access.
    Field {
        /// Base expression.
        base: Box<Expr>,
        /// Field name.
        field: Ident,
    },
    /// Tuple field access such as `.0`.
    TupleField {
        /// Base expression.
        base: Box<Expr>,
        /// Index literal.
        index: Literal,
    },
    /// Index expression.
    Index {
        /// Indexed expression.
        base: Box<Expr>,
        /// Index expression.
        index: Box<Expr>,
    },
    /// Function call.
    Call {
        /// Callee.
        callee: Box<Expr>,
        /// Arguments.
        args: Vec<Expr>,
    },
    /// Method call.
    MethodCall {
        /// Receiver.
        receiver: Box<Expr>,
        /// Method name.
        method: Ident,
        /// Optional turbofish arguments.
        generics: Option<GenericArgs>,
        /// Arguments.
        args: Vec<Expr>,
    },
    /// `.await` postfix.
    Await {
        /// Awaited expression.
        base: Box<Expr>,
    },
    /// `?` propagation postfix.
    Propagate {
        /// Propagated expression.
        base: Box<Expr>,
    },
    /// Tag check `e#tag`.
    TagCheck {
        /// Checked expression.
        expr: Box<Expr>,
        /// Required tag expression.
        tag: TagExpr,
    },
}

impl ExprKind {
    /// Returns whether this expression may stand as a statement without `;`.
    #[must_use]
    pub fn is_block_like(&self) -> bool {
        matches!(
            self,
            Self::Block(_)
                | Self::If { .. }
                | Self::Match { .. }
                | Self::Loop { .. }
                | Self::While { .. }
                | Self::For { .. }
                | Self::Unsafe(_)
                | Self::TryBlock(_)
        )
    }
}

/// Else branch of an `if` expression.
pub type ElseBranch = Node<ElseBranchKind>;

/// Payload of an [`ElseBranch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ElseBranchKind {
    /// `else if ...`.
    If(Box<Expr>),
    /// `else { ... }`.
    Block(Block),
}

/// One field in a struct literal.
pub type StructExprField = Node<StructExprFieldKind>;

/// Payload of a [`StructExprField`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructExprFieldKind {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Field content.
    pub field: StructExprFieldValue,
}

/// Struct literal field content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StructExprFieldValue {
    /// Shorthand `name`.
    Shorthand(Ident),
    /// Explicit `name: value`.
    Explicit {
        /// Field name.
        name: Ident,
        /// Field value.
        value: Box<Expr>,
    },
}

/// One `match` arm.
pub type MatchArm = Node<MatchArmKind>;

/// Payload of a [`MatchArm`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchArmKind {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Arm pattern.
    pub pattern: crate::patterns::Pattern,
    /// Optional guard.
    pub guard: Option<Expr>,
    /// Arm body.
    pub body: Expr,
    /// Whether a trailing comma was written.
    pub comma: bool,
}

/// One closure parameter.
pub type ClosureParam = Node<ClosureParamKind>;

/// Payload of a [`ClosureParam`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosureParamKind {
    /// Parameter pattern.
    pub pattern: crate::patterns::Pattern,
    /// Optional parameter type.
    pub ty: Option<Type>,
}

/// Closure body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClosureBody {
    /// Expression body.
    Expr(Box<Expr>),
    /// Explicit return type and block body.
    Block {
        /// Declared return type.
        ret: Type,
        /// Body block.
        block: Block,
    },
}

/// Macro name used at an invocation site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MacroName {
    /// Ordinary path.
    Path(ExprPath),
    /// The keyword special case `assert!`.
    Assert,
}

/// Unary operator.
pub type UnaryOp = Node<UnaryOpKind>;

/// Payload of a [`UnaryOp`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOpKind {
    /// Arithmetic negation.
    Neg,
    /// Logical or bitwise negation.
    Not,
    /// Dereference.
    Deref,
    /// Borrow.
    Ref {
        /// Whether the borrow is mutable.
        mutable: bool,
    },
    /// Ownership move prefix.
    Move,
}

/// Binary operator.
pub type BinaryOp = Node<BinaryOpKind>;

/// Payload of a [`BinaryOp`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOpKind {
    /// Exponentiation.
    Pow,
    /// Multiplication.
    Mul,
    /// Division.
    Div,
    /// Remainder.
    Rem,
    /// Matrix multiplication.
    MatMul,
    /// Addition.
    Add,
    /// Subtraction.
    Sub,
    /// Shift left.
    Shl,
    /// Shift right.
    Shr,
    /// Bitwise and.
    BitAnd,
    /// Bitwise xor.
    BitXor,
    /// Bitwise or.
    BitOr,
    /// Equality.
    Eq,
    /// Inequality.
    Ne,
    /// Less than.
    Lt,
    /// Less than or equal.
    Le,
    /// Greater than.
    Gt,
    /// Greater than or equal.
    Ge,
    /// Short-circuit and.
    And,
    /// Short-circuit or.
    Or,
}

impl BinaryOpKind {
    /// Returns whether the operator is a comparison.
    #[must_use]
    pub const fn is_comparison(self) -> bool {
        matches!(
            self,
            Self::Eq | Self::Ne | Self::Lt | Self::Le | Self::Gt | Self::Ge
        )
    }
}

/// Assignment operator.
pub type AssignOp = Node<AssignOpKind>;

/// Payload of an [`AssignOp`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOpKind {
    /// Deep-copy assignment `=`.
    Assign,
    /// Ownership move assignment `<-`.
    Move,
    /// `+=`.
    Add,
    /// `-=`.
    Sub,
    /// `*=`.
    Mul,
    /// `/=`.
    Div,
    /// `%=`.
    Rem,
    /// `**=`.
    Pow,
    /// `@=`.
    MatMul,
    /// `&=`.
    BitAnd,
    /// `|=`.
    BitOr,
    /// `^=`.
    BitXor,
    /// `<<=`.
    Shl,
    /// `>>=`.
    Shr,
}
