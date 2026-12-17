//! MIR data model shared by construction, verification and dumping.
//!
//! The shapes follow the compiler design §7.2. This first slice carries the
//! parts needed for straight-line code, calls and structured control flow;
//! drop flags, unwind edges and tensor descriptors gain content in later
//! slices.

use coralc_ast::expressions::{BinaryOpKind, UnaryOpKind};
use coralc_ast::tags::TagExpr;
use coralc_hir::hir::HirId;
use coralc_span::Span;
use coralc_typeck::Ty;

/// Index of a local declaration.
pub type Local = usize;

/// Index of a basic block.
pub type BlockId = usize;

/// One lowered function body.
#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    /// HIR identity of the item this body was lowered from.
    pub hir: HirId,
    /// Source name.
    pub name: String,
    /// Module path of the item; empty for the crate root.
    pub module: Vec<String>,
    /// Span of the item name.
    pub span: Span,
    /// Local declarations; index zero is the return local.
    pub locals: Vec<LocalDecl>,
    /// Basic blocks in creation order.
    pub blocks: Vec<BasicBlock>,
    /// Whether the body belongs to an `async` callable.
    pub is_async: bool,
    /// Number of leading locals that are parameters.
    pub arg_count: usize,
    /// Local receiving the returned value.
    pub return_local: Local,
    /// Drop flag of each parameter in declaration order; `None` when the
    /// parameter is bitwise-copyable. Inlining reads this to re-establish
    /// parameter initialization flags at the call site.
    pub param_flags: Vec<Option<u32>>,
}

/// Declaration of one local.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalDecl {
    /// Static type.
    pub ty: Ty,
    /// Source name when one exists.
    pub name: Option<String>,
    /// Whether the local may be assigned.
    pub mutable: bool,
    /// Role of the local.
    pub storage: Storage,
    /// How the local is destroyed.
    pub drop_kind: DropKind,
    /// Source span of the binding or expression that created the local.
    pub span: Span,
}

/// Role of a local.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage {
    /// Function parameter.
    Param,
    /// `let` or pattern binding.
    Local,
    /// Compiler-generated temporary.
    Temp,
    /// Return slot.
    Return,
}

/// Destruction behavior of a local.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropKind {
    /// Bitwise-copyable; no drop glue.
    Copy,
    /// Needs drop glue from monomorphization.
    Drop,
}

/// One basic block.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BasicBlock {
    /// Statements in order.
    pub statements: Vec<Statement>,
    /// Terminator; `None` only while construction is in progress.
    pub terminator: Option<Terminator>,
}

/// One statement with its source location.
#[derive(Clone, Debug, PartialEq)]
pub struct Statement {
    /// Statement form.
    pub kind: StatementKind,
    /// Source span the statement was lowered from.
    pub span: Span,
}

/// Statement forms.
#[derive(Clone, Debug, PartialEq)]
pub enum StatementKind {
    /// A local becomes live.
    StorageLive(Local),
    /// A local becomes dead.
    StorageDead(Local),
    /// Assigns the rvalue to a place.
    Assign(Place, Rvalue),
    /// Conditional drop flag update.
    SetDropFlag(u32, bool),
    /// Suspension point of an `async` body. The value is the state id in
    /// lowering order; the skeleton records the point without splitting
    /// the block, and later slices turn it into resume machinery.
    Await(u32),
    /// Compile-time tag check `e#tag`; a pure check on the place's state.
    TagCheck {
        /// Checked place.
        place: Place,
        /// Required tag expression.
        tag: TagExpr,
    },
    /// `trust place: tag;` claims tag knowledge the compiler records.
    Trust {
        /// Trusted place.
        place: Place,
        /// Claimed tag expression.
        tag: TagExpr,
    },
    /// No operation; placeholder for constructs owned by later slices.
    Nop,
}

/// Right-hand side values.
#[derive(Clone, Debug, PartialEq)]
pub enum Rvalue {
    /// Reads an operand.
    Use(Operand),
    /// Creates a reference to a place.
    Ref(Place, Mutability),
    /// Bitwise copy of a place.
    Copy(Place),
    /// Ownership transfer out of a place.
    Move(Place),
    /// Binary operation.
    BinaryOp(BinaryOpKind, Operand, Operand),
    /// Unary operation.
    UnaryOp(UnaryOpKind, Operand),
    /// Aggregate construction.
    Aggregate(AggregateKind, Vec<Operand>),
    /// Numeric or pointer cast.
    Cast(Operand, Ty),
    /// Array or slice length.
    Len(Place),
    /// Enum discriminant read.
    Discriminant(Place),
    /// Drop flag read; a flag is false until its local is initialized.
    DropFlag(u32),
    /// Array repeat construction.
    Repeat(Operand, String),
    /// Built-in tensor operation.
    TensorOp(TensorOpKind, Vec<Operand>),
}

/// Aggregate constructors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AggregateKind {
    /// Tuple value.
    Tuple,
    /// Array value.
    Array,
    /// Struct value, named by its source name.
    Struct(String),
    /// Enum variant value.
    Enum(String, u32),
    /// Anonymous closure struct.
    Closure,
}

/// Built-in tensor operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TensorOpKind {
    /// Matrix multiplication written `a @ b`.
    MatMul,
}

/// Operands.
#[derive(Clone, Debug, PartialEq)]
pub enum Operand {
    /// Bitwise copy from a place.
    Copy(Place),
    /// Ownership transfer from a place.
    Move(Place),
    /// Literal or constant value rendered as source text.
    Constant(String),
    /// Reference to a function item.
    FnRef(String),
}

/// A local plus a projection chain.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// Base local.
    pub local: Local,
    /// Projections applied from left to right.
    pub projections: Vec<Projection>,
}

impl Place {
    /// Creates a place for a plain local.
    #[must_use]
    pub fn local(local: Local) -> Self {
        Self {
            local,
            projections: Vec::new(),
        }
    }
}

/// Projection elements.
#[derive(Clone, Debug, PartialEq)]
pub enum Projection {
    /// Named struct field.
    Field(String),
    /// Tuple or tuple-struct field.
    TupleField(u32),
    /// Index into an array, slice or container.
    Index(Box<Operand>),
    /// Dereference of a reference or pointer.
    Deref,
    /// Enum variant downcast.
    Downcast(u32),
}

/// Mutability of a borrow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mutability {
    /// Shared borrow.
    Shared,
    /// Exclusive borrow.
    Mutable,
}

/// Block terminators with their source location.
#[derive(Clone, Debug, PartialEq)]
pub struct Terminator {
    /// Terminator form.
    pub kind: TerminatorKind,
    /// Source span the terminator was lowered from.
    pub span: Span,
}

/// Terminator forms.
#[derive(Clone, Debug, PartialEq)]
pub enum TerminatorKind {
    /// Unconditional jump.
    Goto(BlockId),
    /// Integer switch.
    SwitchInt {
        /// Scrutinee.
        operand: Operand,
        /// Value-to-target pairs in source order.
        targets: Vec<(i128, BlockId)>,
        /// Fallback target.
        otherwise: BlockId,
    },
    /// Function or method call.
    Call {
        /// Call target.
        callee: Callee,
        /// Arguments in order.
        args: Vec<Operand>,
        /// Destination place.
        dest: Place,
        /// Continuation on success.
        target: BlockId,
        /// Cleanup target; absent until drop glue exists.
        unwind: Option<BlockId>,
    },
    /// Destructor call.
    Drop {
        /// Dropped place.
        place: Place,
        /// Continuation.
        target: BlockId,
    },
    /// Function return.
    Return,
    /// Unreachable program point.
    Unreachable,
}

/// Call targets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Callee {
    /// Known function item.
    Function {
        /// Module path.
        module: Vec<String>,
        /// Source name.
        name: String,
        /// Resolved generic type arguments; empty for monomorphic callees.
        type_args: Vec<Ty>,
        /// Resolved parameter types of a `proc` call, used by inlining to
        /// instantiate omitted parameter and return annotations.
        params: Option<Vec<Ty>>,
    },
    /// Imported or otherwise opaque function.
    External(String),
    /// Dynamic or unresolved method call.
    Method(String),
    /// Compiler intrinsic such as `Clone::clone`.
    Intrinsic(String),
}

/// Prefix of an `External` name standing for a call through a function value;
/// no backend may link against it, and the verifier rejects every body using it.
const INDIRECT_CALLEE_PREFIX: &str = "<indirect:";

impl Callee {
    /// Marks a call whose callee is a value in a local rather than an item.
    #[must_use]
    pub fn indirect(name: &str) -> Self {
        Self::External(format!("{INDIRECT_CALLEE_PREFIX}{name}"))
    }

    /// Recovers the callee name of a marked indirect call.
    #[must_use]
    pub fn as_indirect(&self) -> Option<&str> {
        match self {
            Self::External(name) => name.strip_prefix(INDIRECT_CALLEE_PREFIX),
            _ => None,
        }
    }
}
