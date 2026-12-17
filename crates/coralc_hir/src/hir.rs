//! HIR data model and AST-to-HIR lowering.
//!
//! The HIR keeps the language structure and performs only semantic-free
//! desugaring: `do { ... } while cond;` becomes
//! `loop { body; if !cond { break; } }` with every `continue` that targets
//! the loop rewritten to re-evaluate the condition, so the condition is
//! evaluated in the body's lexical scope, while operators,
//! `try` blocks, closures, `async` structure, tag checks and `trust`
//! statements are preserved. Configuration pruning happens before lowering, so
//! excluded items never appear here.
//!
//! Types, patterns, paths and generic signatures are shared with the AST;
//! expressions, statements, blocks and item bodies are lowered into the HIR
//! node type below. Every HIR node has a deterministic [`HirId`] and points
//! back to its AST span.

use coralc_ast::attr::{Attribute, Visibility};
use coralc_ast::expressions::{
    AssignOpKind, BinaryOpKind, ClosureParam, ElseBranchKind, MacroName, UnaryOpKind,
};
use coralc_ast::generics::{Bounds, Contract, Generics, WhereClause};
use coralc_ast::items::{
    AssocTypeDecl, AssocTypeDef, Enum, ExternBlock, FnQualifiers, Function, ImplMethod, Item,
    ItemKind, MacroDef, Param, Proc, Struct, Tag, Trait, TraitSignature, TypeAlias, Union, Use,
};
use coralc_ast::node::{Ident, Lifetime, Literal, Node, NodeId};
use coralc_ast::path::{ExprPath, ExprPathKind};
use coralc_ast::patterns::Pattern;
use coralc_ast::statements::{Block, LetOp};
use coralc_ast::tags::TagExpr;
use coralc_ast::types::Type;
use coralc_diag::{Diagnostic, DiagnosticBudget, messages};
use coralc_lexer::SYNTAX_NESTING_LIMIT;
use coralc_lexer::token::TokenTree;
use coralc_span::{SourceFile, Span};

use crate::cfg::{self, CfgSet};

coralc_span::id_type! {
    /// Stable identity of one HIR node within a single lowering.
    HirId
}

impl std::fmt::Display for HirId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "h{}", self.0)
    }
}

/// One HIR node with identity, source span and payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirNode<K> {
    /// Deterministic HIR identity.
    pub id: HirId,
    /// Byte span in the normalized source file.
    pub span: Span,
    /// Node payload.
    pub kind: K,
}

/// Lowered crate body: the items of one source file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HirCrate {
    /// Lowered items in source order, with cfg-excluded items removed.
    pub items: Vec<HirItem>,
}

/// Lowered item.
pub type HirItem = HirNode<HirItemKind>;

/// Payload of a [`HirItem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HirItemKind {
    /// `fn` item.
    Function(HirFunction),
    /// `proc` item.
    Proc(HirProc),
    /// `struct` item; bodies contain no expressions.
    Struct(Struct),
    /// `enum` item.
    Enum(Enum),
    /// `union` item.
    Union(Union),
    /// `trait` item.
    Trait(HirTrait),
    /// `impl` item.
    Impl(HirImpl),
    /// `type` alias.
    TypeAlias(TypeAlias),
    /// `const` item.
    Const(HirConst),
    /// `static` item.
    Static(HirStatic),
    /// `tag` definition.
    Tag(Tag),
    /// `mod` item.
    Module(HirModule),
    /// `use` item.
    Use(Use),
    /// `extern` block.
    ExternBlock(ExternBlock),
    /// Declarative macro definition retained for metadata and tooling.
    MacroDef(MacroDef),
    /// Inner attribute retained after configuration processing.
    InnerAttribute(Attribute),
}

/// Lowered `fn` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirFunction {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Qualifiers.
    pub qualifiers: FnQualifiers,
    /// Function name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Option<Generics>,
    /// Parameters.
    pub params: Vec<Param>,
    /// Return type.
    pub ret: Option<Type>,
    /// Contract block.
    pub contract: Option<Contract>,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
    /// Body; absent for trait-style declarations.
    pub body: Option<HirBlock>,
}

/// Lowered `proc` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirProc {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Procedure name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Option<Generics>,
    /// Parameters.
    pub params: Vec<Param>,
    /// Return type.
    pub ret: Option<Type>,
    /// Contract block.
    pub contract: Option<Contract>,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
    /// Body.
    pub body: HirBlock,
}

/// Lowered `trait` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirTrait {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Trait name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Option<Generics>,
    /// Supertraits.
    pub supertraits: Option<Bounds>,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
    /// Associated items.
    pub items: Vec<HirTraitItem>,
}

/// Lowered associated item of a trait.
pub type HirTraitItem = HirNode<HirTraitItemKind>;

/// Payload of a [`HirTraitItem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HirTraitItemKind {
    /// Method with a default body.
    Method(HirTraitMethod),
    /// Method signature without a body.
    Signature(TraitSignature),
    /// Associated type declaration.
    AssocType(AssocTypeDecl),
}

/// Lowered trait method with a default body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirTraitMethod {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Method name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Option<Generics>,
    /// Parameters.
    pub params: Vec<Param>,
    /// Return type.
    pub ret: Option<Type>,
    /// Contract block.
    pub contract: Option<Contract>,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
    /// Body.
    pub body: HirBlock,
}

/// Lowered `impl` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirImpl {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Generic parameters.
    pub generics: Option<Generics>,
    /// Implemented trait.
    pub trait_path: Option<coralc_ast::path::TypePath>,
    /// Self type.
    pub self_ty: Type,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
    /// Associated items.
    pub items: Vec<HirImplItem>,
}

/// Lowered associated item of an impl block.
pub type HirImplItem = HirNode<HirImplItemKind>;

/// Payload of a [`HirImplItem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HirImplItemKind {
    /// Method definition.
    Method(Box<HirImplMethod>),
    /// Associated type definition.
    AssocType(Box<AssocTypeDef>),
}

/// Lowered method defined in an impl block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirImplMethod {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Qualifiers.
    pub qualifiers: FnQualifiers,
    /// Method name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Option<Generics>,
    /// Parameters.
    pub params: Vec<Param>,
    /// Return type.
    pub ret: Option<Type>,
    /// Contract block.
    pub contract: Option<Contract>,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
    /// Body.
    pub body: HirBlock,
}

/// Lowered `mod` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirModule {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Module name.
    pub name: Ident,
    /// Body form.
    pub body: HirModuleBody,
}

/// Body of a lowered module declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HirModuleBody {
    /// External file module.
    External,
    /// Inline module.
    Inline(Vec<HirItem>),
}

/// Lowered `const` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirConst {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Constant name.
    pub name: Ident,
    /// Declared type.
    pub ty: Type,
    /// Lowered initializer.
    pub value: HirExpr,
}

/// Lowered `static` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirStatic {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Whether the static is mutable.
    pub mutable: bool,
    /// Static name.
    pub name: Ident,
    /// Declared type.
    pub ty: Type,
    /// Lowered initializer.
    pub value: HirExpr,
}

/// Lowered block.
pub type HirBlock = HirNode<HirBlockKind>;

/// Payload of a [`HirBlock`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirBlockKind {
    /// Statements in source order.
    pub statements: Vec<HirStmt>,
    /// Tail expression without `;`.
    pub tail: Option<Box<HirExpr>>,
}

/// Lowered statement.
pub type HirStmt = HirNode<HirStmtKind>;

/// Payload of a [`HirStmt`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HirStmtKind {
    /// A lone `;`.
    Empty,
    /// `let` statement; `=` and `<-` remain distinct.
    Let {
        /// Bound pattern.
        pattern: Pattern,
        /// Optional type annotation.
        ty: Option<Type>,
        /// Initializer.
        init: HirLetInitializer,
    },
    /// Compile-time `assert`.
    CompileAssert(HirExpr),
    /// `trust` statement.
    Trust {
        /// Trusted place.
        place: HirPlace,
        /// Required tag expression.
        tag: TagExpr,
    },
    /// Item nested in a block.
    Item(HirItem),
    /// Expression statement.
    Expr {
        /// Outer attributes.
        attrs: Vec<Attribute>,
        /// Lowered expression.
        expr: HirExpr,
        /// Whether the statement ends with `;`.
        semi: bool,
    },
    /// Inner attribute at the start of a block.
    InnerAttribute(Attribute),
}

/// Initializer of a lowered `let` statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirLetInitializer {
    /// `=` deep copy or `<-` ownership move.
    pub op: LetOp,
    /// Lowered initializer expression.
    pub value: HirExpr,
}

/// Lowered place expression.
pub type HirPlace = HirNode<HirPlaceKind>;

/// Payload of a [`HirPlace`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HirPlaceKind {
    /// Named place.
    Path(ExprPath),
    /// Field projection.
    Field {
        /// Projected place.
        base: Box<HirPlace>,
        /// Field name.
        field: Ident,
    },
    /// Index projection.
    Index {
        /// Projected place.
        base: Box<HirPlace>,
        /// Index expression.
        index: Box<HirExpr>,
    },
    /// Dereference projection.
    Deref(Box<HirPlace>),
}

/// Lowered expression.
pub type HirExpr = HirNode<HirExprKind>;

/// Payload of a [`HirExpr`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HirExprKind {
    /// Literal value.
    Literal(Literal),
    /// Path expression.
    Path(ExprPath),
    /// Struct literal.
    Struct {
        /// Struct path.
        path: ExprPath,
        /// Fields in source order.
        fields: Vec<HirStructExprField>,
    },
    /// Parenthesized expression.
    Paren(Box<HirExpr>),
    /// Tuple expression.
    Tuple {
        /// Element expressions.
        items: Vec<HirExpr>,
        /// Whether the final element is followed by a comma.
        trailing_comma: bool,
    },
    /// Array expression.
    Array {
        /// Element expressions.
        items: Vec<HirExpr>,
        /// Whether the final element is followed by a comma.
        trailing_comma: bool,
    },
    /// Array repeat expression.
    Repeat {
        /// Repeated value.
        value: Box<HirExpr>,
        /// Repetition count.
        count: Box<HirExpr>,
    },
    /// Block expression.
    Block(HirBlock),
    /// Conditional expression.
    If {
        /// Condition.
        condition: Box<HirExpr>,
        /// Then branch.
        then_branch: HirBlock,
        /// Optional else branch.
        else_branch: Option<HirElseBranch>,
    },
    /// Match expression.
    Match {
        /// Scrutinee.
        scrutinee: Box<HirExpr>,
        /// Arms in source order.
        arms: Vec<HirMatchArm>,
    },
    /// `loop` expression.
    Loop {
        /// Optional loop label.
        label: Option<Lifetime>,
        /// Loop body.
        body: HirBlock,
    },
    /// `while` expression.
    While {
        /// Optional loop label.
        label: Option<Lifetime>,
        /// Condition.
        condition: Box<HirExpr>,
        /// Loop body.
        body: HirBlock,
    },
    /// `for` expression.
    For {
        /// Optional loop label.
        label: Option<Lifetime>,
        /// Iteration pattern.
        pattern: Pattern,
        /// Iterator expression.
        iterator: Box<HirExpr>,
        /// Loop body.
        body: HirBlock,
    },
    /// Closure expression; its [`HirId`] is the anonymous item identity.
    Closure {
        /// Whether the closure captures by move.
        is_move: bool,
        /// Parameters.
        params: Vec<ClosureParam>,
        /// Closure body.
        body: HirClosureBody,
    },
    /// `unsafe` block expression.
    Unsafe(HirBlock),
    /// `try` block expression.
    TryBlock(HirBlock),
    /// GPU launch expression.
    Launch {
        /// Kernel path.
        kernel: ExprPath,
        /// Grid dimensions.
        grid: Box<HirExpr>,
        /// Block dimensions.
        block: Box<HirExpr>,
        /// Kernel arguments.
        args: Vec<HirExpr>,
    },
    /// Remaining macro invocation, such as a built-in runtime assertion.
    MacroCall {
        /// Macro name.
        name: MacroName,
        /// Delimited arguments.
        tree: TokenTree,
    },
    /// `return` expression.
    Return(Option<Box<HirExpr>>),
    /// `break` expression.
    Break {
        /// Optional loop label.
        label: Option<Lifetime>,
        /// Optional result value.
        value: Option<Box<HirExpr>>,
    },
    /// `continue` expression.
    Continue {
        /// Optional loop label.
        label: Option<Lifetime>,
    },
    /// Unary operation.
    Unary {
        /// Operator.
        op: UnaryOpKind,
        /// Operand.
        operand: Box<HirExpr>,
    },
    /// Binary operation.
    Binary {
        /// Operator.
        op: BinaryOpKind,
        /// Left operand.
        left: Box<HirExpr>,
        /// Right operand.
        right: Box<HirExpr>,
    },
    /// Explicit cast.
    Cast {
        /// Converted expression.
        expr: Box<HirExpr>,
        /// Target type.
        ty: Type,
    },
    /// Assignment or assignment-like operation.
    Assign {
        /// Assignment operator.
        op: AssignOpKind,
        /// Assigned place.
        left: Box<HirExpr>,
        /// Value expression.
        right: Box<HirExpr>,
    },
    /// Range expression.
    Range {
        /// Optional lower bound.
        start: Option<Box<HirExpr>>,
        /// Optional upper bound.
        end: Option<Box<HirExpr>>,
        /// Whether the range is inclusive.
        inclusive: bool,
    },
    /// Field access.
    Field {
        /// Base expression.
        base: Box<HirExpr>,
        /// Field name.
        field: Ident,
    },
    /// Tuple field access.
    TupleField {
        /// Base expression.
        base: Box<HirExpr>,
        /// Index literal.
        index: Literal,
    },
    /// Index expression.
    Index {
        /// Indexed expression.
        base: Box<HirExpr>,
        /// Index expression.
        index: Box<HirExpr>,
    },
    /// Function call.
    Call {
        /// Callee.
        callee: Box<HirExpr>,
        /// Arguments.
        args: Vec<HirExpr>,
    },
    /// Method call.
    MethodCall {
        /// Receiver.
        receiver: Box<HirExpr>,
        /// Method name.
        method: Ident,
        /// Optional turbofish arguments.
        generics: Option<coralc_ast::path::GenericArgs>,
        /// Arguments.
        args: Vec<HirExpr>,
    },
    /// `.await` postfix.
    Await {
        /// Awaited expression.
        base: Box<HirExpr>,
    },
    /// `?` propagation postfix.
    Propagate {
        /// Propagated expression.
        base: Box<HirExpr>,
    },
    /// Tag check `e#tag`, preserved for tag analysis.
    TagCheck {
        /// Checked expression.
        expr: Box<HirExpr>,
        /// Required tag expression.
        tag: TagExpr,
    },
}

/// Lowered else branch.
pub type HirElseBranch = HirNode<HirElseBranchKind>;

/// Payload of a [`HirElseBranch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HirElseBranchKind {
    /// `else if ...`.
    If(Box<HirExpr>),
    /// `else { ... }`.
    Block(HirBlock),
}

/// Lowered struct literal field.
pub type HirStructExprField = HirNode<HirStructExprFieldKind>;

/// Payload of a [`HirStructExprField`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirStructExprFieldKind {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Field content.
    pub field: HirStructExprFieldValue,
}

/// Lowered struct literal field content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HirStructExprFieldValue {
    /// Shorthand `name`.
    Shorthand(Ident),
    /// Explicit `name: value`.
    Explicit {
        /// Field name.
        name: Ident,
        /// Field value.
        value: Box<HirExpr>,
    },
}

/// Lowered match arm.
pub type HirMatchArm = HirNode<HirMatchArmKind>;

/// Payload of a [`HirMatchArm`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HirMatchArmKind {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Arm pattern.
    pub pattern: Pattern,
    /// Optional guard.
    pub guard: Option<HirExpr>,
    /// Arm body.
    pub body: HirExpr,
    /// Whether a trailing comma was written.
    pub comma: bool,
}

/// Lowered closure body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HirClosureBody {
    /// Expression body.
    Expr(Box<HirExpr>),
    /// Explicit return type and block body.
    Block {
        /// Declared return type.
        ret: Type,
        /// Body block.
        block: HirBlock,
    },
}

/// Syntax nesting the lowering pass accepts.
///
/// Each macro fragment is parsed with a fresh parser budget, so the lowered
/// graph can nest deeper than any single parse; the bound is a small multiple
/// of the shared syntax limit so such programs are reported instead of
/// overflowing the stack.
const MAX_LOWER_DEPTH: u32 = SYNTAX_NESTING_LIMIT * 4;

/// Result of lowering one file.
#[derive(Clone, Debug, Default)]
pub struct LowerOutput {
    /// Lowered crate body.
    pub krate: HirCrate,
    /// Configuration diagnostics encountered while pruning.
    pub diagnostics: Vec<Diagnostic>,
    /// Number of HIR ids this lowering allocated.
    pub node_count: u32,
}

/// Lowers a configuration-pruned AST into the HIR.
#[must_use]
pub fn lower(file: &coralc_ast::items::File, cfg: &CfgSet, source: &SourceFile) -> LowerOutput {
    lower_from(file, cfg, source, 0)
}

/// Lowers with the id space starting at `base`.
///
/// Units spliced into one crate must not reuse ids: type-checking tables key
/// items by [`HirId`] across the whole crate, so the loader threads the
/// running node count through every unit.
#[must_use]
pub fn lower_from(
    file: &coralc_ast::items::File,
    cfg: &CfgSet,
    source: &SourceFile,
    base: u32,
) -> LowerOutput {
    let mut lowerer = Lowerer {
        cfg,
        source,
        next_id: base,
        next_node_id: u32::MAX,
        diagnostics: DiagnosticBudget::new(),
        depth: 0,
        depth_reported: false,
    };
    let items = lowerer.lower_items(&file.kind.items);
    LowerOutput {
        krate: HirCrate { items },
        diagnostics: lowerer.diagnostics.finish(),
        node_count: lowerer.next_id - base,
    }
}

struct Lowerer<'a> {
    cfg: &'a CfgSet,
    source: &'a SourceFile,
    next_id: u32,
    next_node_id: u32,
    diagnostics: DiagnosticBudget,
    depth: u32,
    depth_reported: bool,
}

impl Lowerer<'_> {
    fn node<K>(&mut self, span: Span, kind: K) -> HirNode<K> {
        let id = HirId(self.next_id);
        self.next_id += 1;
        HirNode { id, span, kind }
    }

    /// Reserves one nesting level; past the budget it reports and recovers.
    fn enter_depth(&mut self, span: Span) -> bool {
        if self.depth >= MAX_LOWER_DEPTH {
            if !self.depth_reported {
                self.depth_reported = true;
                let diagnostic =
                    Diagnostic::error(messages::PARSE_CODE, messages::PARSE_RECURSION_LIMIT, span)
                        .with_arg("limit", i64::from(MAX_LOWER_DEPTH));
                self.diagnostics.push(diagnostic);
            }
            return false;
        }
        self.depth = self.depth.saturating_add(1);
        true
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// Placeholder for an expression subtree below the nesting budget.
    fn dummy_expr(&mut self, span: Span) -> HirExpr {
        self.node(
            span,
            HirExprKind::Break {
                label: None,
                value: None,
            },
        )
    }

    /// Placeholder for a place subtree below the nesting budget.
    fn dummy_place(&mut self, span: Span) -> HirPlace {
        let path = Node::new(
            self.synthetic_node_id(),
            span,
            ExprPathKind::Plain {
                leading_colon: false,
                segments: Vec::new(),
            },
        );
        self.node(span, HirPlaceKind::Path(path))
    }

    /// Ids for synthesized nodes; the parser counts up from zero.
    fn synthetic_node_id(&mut self) -> NodeId {
        self.next_node_id = self.next_node_id.saturating_sub(1);
        NodeId::new(self.next_node_id)
    }

    /// Placeholder for a block below the nesting budget.
    fn dummy_block(&mut self, span: Span) -> HirBlock {
        self.node(
            span,
            HirBlockKind {
                statements: Vec::new(),
                tail: None,
            },
        )
    }

    fn attrs_enabled(&mut self, attrs: &[Attribute]) -> bool {
        match cfg::when_enabled(attrs, self.cfg, self.source) {
            Ok(enabled) => enabled,
            Err(diagnostics) => {
                self.diagnostics.extend(diagnostics);
                false
            }
        }
    }

    fn lower_items(&mut self, items: &[Item]) -> Vec<HirItem> {
        let mut lowered = Vec::new();
        for item in items {
            if let Some(item) = self.lower_item(item) {
                lowered.push(item);
            }
        }
        lowered
    }

    fn lower_item(&mut self, item: &Item) -> Option<HirItem> {
        if !self.enter_depth(item.span) {
            return None;
        }
        let lowered = self.lower_item_inner(item);
        self.leave_depth();
        lowered
    }

    fn lower_item_inner(&mut self, item: &Item) -> Option<HirItem> {
        if let Some(attrs) = cfg::item_attributes(item)
            && !self.attrs_enabled(attrs)
        {
            return None;
        }
        let kind = match &item.kind {
            ItemKind::Function(function) => HirItemKind::Function(self.lower_function(function)),
            ItemKind::Proc(proc) => HirItemKind::Proc(self.lower_proc(proc)),
            ItemKind::Struct(item) => HirItemKind::Struct(item.clone()),
            ItemKind::Enum(item) => HirItemKind::Enum(item.clone()),
            ItemKind::Union(item) => HirItemKind::Union(item.clone()),
            ItemKind::Trait(item) => HirItemKind::Trait(self.lower_trait(item)),
            ItemKind::Impl(item) => HirItemKind::Impl(self.lower_impl(item)),
            ItemKind::TypeAlias(item) => HirItemKind::TypeAlias(item.clone()),
            ItemKind::Const(item) => HirItemKind::Const(self.lower_const(item)),
            ItemKind::Static(item) => HirItemKind::Static(self.lower_static(item)),
            ItemKind::Tag(item) => HirItemKind::Tag(item.clone()),
            ItemKind::Module(item) => HirItemKind::Module(self.lower_module(item)),
            ItemKind::Use(item) => HirItemKind::Use(item.clone()),
            ItemKind::ExternBlock(item) => HirItemKind::ExternBlock(item.clone()),
            ItemKind::MacroDef(item) => HirItemKind::MacroDef(item.clone()),
            ItemKind::InnerAttribute(attribute) => HirItemKind::InnerAttribute(attribute.clone()),
            ItemKind::MacroInvocation(_) => return None,
        };
        Some(self.node(item.span, kind))
    }

    fn lower_function(&mut self, function: &Function) -> HirFunction {
        HirFunction {
            attrs: function.attrs.clone(),
            visibility: function.visibility.clone(),
            qualifiers: function.qualifiers.clone(),
            name: function.name.clone(),
            generics: function.generics.clone(),
            params: function.params.clone(),
            ret: function.ret.clone(),
            contract: function.contract.clone(),
            where_clause: function.where_clause.clone(),
            body: function.body.as_ref().map(|block| self.lower_block(block)),
        }
    }

    fn lower_proc(&mut self, proc: &Proc) -> HirProc {
        HirProc {
            attrs: proc.attrs.clone(),
            visibility: proc.visibility.clone(),
            name: proc.name.clone(),
            generics: proc.generics.clone(),
            params: proc.params.clone(),
            ret: proc.ret.clone(),
            contract: proc.contract.clone(),
            where_clause: proc.where_clause.clone(),
            body: self.lower_block(&proc.body),
        }
    }

    fn lower_trait(&mut self, item: &Trait) -> HirTrait {
        let mut items = Vec::new();
        for trait_item in &item.items {
            if !self.attrs_enabled(trait_item_attrs(&trait_item.kind)) {
                continue;
            }
            let kind = match &trait_item.kind {
                coralc_ast::items::TraitItemKind::Method(method) => {
                    HirTraitItemKind::Method(self.lower_trait_method(method))
                }
                coralc_ast::items::TraitItemKind::Signature(signature) => {
                    HirTraitItemKind::Signature(signature.clone())
                }
                coralc_ast::items::TraitItemKind::AssocType(declaration) => {
                    HirTraitItemKind::AssocType(declaration.clone())
                }
            };
            items.push(self.node(trait_item.span, kind));
        }
        HirTrait {
            attrs: item.attrs.clone(),
            visibility: item.visibility.clone(),
            name: item.name.clone(),
            generics: item.generics.clone(),
            supertraits: item.supertraits.clone(),
            where_clause: item.where_clause.clone(),
            items,
        }
    }

    fn lower_trait_method(&mut self, method: &coralc_ast::items::TraitMethod) -> HirTraitMethod {
        HirTraitMethod {
            attrs: method.attrs.clone(),
            name: method.name.clone(),
            generics: method.generics.clone(),
            params: method.params.clone(),
            ret: method.ret.clone(),
            contract: method.contract.clone(),
            where_clause: method.where_clause.clone(),
            body: self.lower_block(&method.body),
        }
    }

    fn lower_impl(&mut self, item: &coralc_ast::items::Impl) -> HirImpl {
        let mut items = Vec::new();
        for impl_item in &item.items {
            if !self.attrs_enabled(impl_item_attrs(&impl_item.kind)) {
                continue;
            }
            let kind = match &impl_item.kind {
                coralc_ast::items::ImplItemKind::Method(method) => {
                    HirImplItemKind::Method(Box::new(self.lower_impl_method(method)))
                }
                coralc_ast::items::ImplItemKind::AssocType(definition) => {
                    HirImplItemKind::AssocType(definition.clone())
                }
            };
            items.push(self.node(impl_item.span, kind));
        }
        HirImpl {
            attrs: item.attrs.clone(),
            generics: item.generics.clone(),
            trait_path: item.trait_path.clone(),
            self_ty: item.self_ty.clone(),
            where_clause: item.where_clause.clone(),
            items,
        }
    }

    fn lower_impl_method(&mut self, method: &ImplMethod) -> HirImplMethod {
        HirImplMethod {
            attrs: method.attrs.clone(),
            visibility: method.visibility.clone(),
            qualifiers: method.qualifiers.clone(),
            name: method.name.clone(),
            generics: method.generics.clone(),
            params: method.params.clone(),
            ret: method.ret.clone(),
            contract: method.contract.clone(),
            where_clause: method.where_clause.clone(),
            body: self.lower_block(&method.body),
        }
    }

    fn lower_const(&mut self, item: &coralc_ast::items::Const) -> HirConst {
        HirConst {
            attrs: item.attrs.clone(),
            visibility: item.visibility.clone(),
            name: item.name.clone(),
            ty: item.ty.clone(),
            value: self.lower_expr(&item.value),
        }
    }

    fn lower_static(&mut self, item: &coralc_ast::items::Static) -> HirStatic {
        HirStatic {
            attrs: item.attrs.clone(),
            visibility: item.visibility.clone(),
            mutable: item.mutable,
            name: item.name.clone(),
            ty: item.ty.clone(),
            value: self.lower_expr(&item.value),
        }
    }

    fn lower_module(&mut self, item: &coralc_ast::items::Module) -> HirModule {
        let body = match &item.body {
            coralc_ast::items::ModuleBody::External => HirModuleBody::External,
            coralc_ast::items::ModuleBody::Inline(items) => {
                HirModuleBody::Inline(self.lower_items(&items.items))
            }
        };
        HirModule {
            attrs: item.attrs.clone(),
            visibility: item.visibility.clone(),
            name: item.name.clone(),
            body,
        }
    }

    fn lower_block(&mut self, block: &Block) -> HirBlock {
        if !self.enter_depth(block.span) {
            return self.dummy_block(block.span);
        }
        let lowered = self.lower_block_inner(block);
        self.leave_depth();
        lowered
    }

    fn lower_block_inner(&mut self, block: &Block) -> HirBlock {
        let mut statements = Vec::new();
        for statement in &block.kind.statements {
            if let Some(statement) = self.lower_stmt(statement) {
                statements.push(statement);
            }
        }
        let tail = block
            .kind
            .tail
            .as_ref()
            .map(|expr| Box::new(self.lower_expr(expr)));
        self.node(block.span, HirBlockKind { statements, tail })
    }

    fn lower_stmt(&mut self, statement: &coralc_ast::statements::Stmt) -> Option<HirStmt> {
        if !self.enter_depth(statement.span) {
            return None;
        }
        let lowered = self.lower_stmt_inner(statement);
        self.leave_depth();
        lowered
    }

    fn lower_stmt_inner(&mut self, statement: &coralc_ast::statements::Stmt) -> Option<HirStmt> {
        let kind = match &statement.kind {
            coralc_ast::statements::StmtKind::Empty => HirStmtKind::Empty,
            coralc_ast::statements::StmtKind::Let { pattern, ty, init } => HirStmtKind::Let {
                pattern: pattern.clone(),
                ty: ty.clone(),
                init: HirLetInitializer {
                    op: init.op,
                    value: self.lower_expr(&init.value),
                },
            },
            coralc_ast::statements::StmtKind::CompileAssert(expr) => {
                HirStmtKind::CompileAssert(self.lower_expr(expr))
            }
            coralc_ast::statements::StmtKind::Trust { place, tag } => HirStmtKind::Trust {
                place: self.lower_place(place),
                tag: tag.clone(),
            },
            coralc_ast::statements::StmtKind::DoWhile {
                label,
                body,
                condition,
            } => self.lower_do_while(statement.span, label, body, condition),
            coralc_ast::statements::StmtKind::Item(item) => {
                HirStmtKind::Item(self.lower_item(item)?)
            }
            coralc_ast::statements::StmtKind::Expr { attrs, expr, semi } => {
                if !self.attrs_enabled(attrs) {
                    return None;
                }
                HirStmtKind::Expr {
                    attrs: attrs.clone(),
                    expr: self.lower_expr(expr),
                    semi: *semi,
                }
            }
            coralc_ast::statements::StmtKind::InnerAttribute(attribute) => {
                HirStmtKind::InnerAttribute(attribute.clone())
            }
        };
        Some(self.node(statement.span, kind))
    }

    fn lower_do_while(
        &mut self,
        span: Span,
        label: &Option<Lifetime>,
        body: &Block,
        condition: &coralc_ast::expressions::Expr,
    ) -> HirStmtKind {
        // `do { body } while cond;` becomes `loop { body; if !cond { break; } }`
        // and every `continue` that targets this loop is rewritten to
        // `{ if !cond { break; } continue; }`. The condition is lowered at the
        // end of the loop body, so body locals stay in scope for it
        // (草案 §语法：条件在 body 的词法作用域内求值), and `continue`
        // re-evaluates the condition before the next iteration, as in C.
        let mut lowered_body = self.lower_block(body);
        self.rewrite_do_while_continues(&mut lowered_body, label, condition);
        let mut statements = lowered_body.kind.statements;
        if let Some(tail) = lowered_body.kind.tail {
            statements.push(self.node(
                tail.span,
                HirStmtKind::Expr {
                    attrs: Vec::new(),
                    expr: *tail,
                    semi: true,
                },
            ));
        }
        let negated = self.lower_negated_condition(condition);
        let break_expr = self.node(
            span,
            HirExprKind::Break {
                label: label.clone(),
                value: None,
            },
        );
        let break_stmt = self.node(
            span,
            HirStmtKind::Expr {
                attrs: Vec::new(),
                expr: break_expr,
                semi: true,
            },
        );
        let then_branch = self.node(
            span,
            HirBlockKind {
                statements: vec![break_stmt],
                tail: None,
            },
        );
        let check = self.node(
            span,
            HirExprKind::If {
                condition: Box::new(negated),
                then_branch,
                else_branch: None,
            },
        );
        statements.push(self.node(
            span,
            HirStmtKind::Expr {
                attrs: Vec::new(),
                expr: check,
                semi: true,
            },
        ));
        let loop_body = self.node(
            span,
            HirBlockKind {
                statements,
                tail: None,
            },
        );
        let loop_expr = self.node(
            span,
            HirExprKind::Loop {
                label: label.clone(),
                body: loop_body,
            },
        );
        HirStmtKind::Expr {
            attrs: Vec::new(),
            expr: loop_expr,
            semi: true,
        }
    }

    fn lower_negated_condition(&mut self, condition: &coralc_ast::expressions::Expr) -> HirExpr {
        let condition = self.lower_expr(condition);
        let span = condition.span;
        self.node(
            span,
            HirExprKind::Unary {
                op: UnaryOpKind::Not,
                operand: Box::new(condition),
            },
        )
    }

    fn rewrite_do_while_continues(
        &mut self,
        block: &mut HirBlock,
        label: &Option<Lifetime>,
        condition: &coralc_ast::expressions::Expr,
    ) {
        self.rewrite_continues_in_block(block, label, condition, &mut Vec::new());
    }

    fn rewrite_continues_in_block(
        &mut self,
        block: &mut HirBlock,
        do_while_label: &Option<Lifetime>,
        condition: &coralc_ast::expressions::Expr,
        loops: &mut Vec<Option<String>>,
    ) {
        if !self.enter_depth(block.span) {
            return;
        }
        self.rewrite_continues_in_block_inner(block, do_while_label, condition, loops);
        self.leave_depth();
    }

    fn rewrite_continues_in_block_inner(
        &mut self,
        block: &mut HirBlock,
        do_while_label: &Option<Lifetime>,
        condition: &coralc_ast::expressions::Expr,
        loops: &mut Vec<Option<String>>,
    ) {
        for statement in &mut block.kind.statements {
            self.rewrite_continues_in_stmt(statement, do_while_label, condition, loops);
        }
        if let Some(tail) = &mut block.kind.tail {
            self.rewrite_continues_in_expr(tail, do_while_label, condition, loops);
        }
    }

    fn rewrite_continues_in_stmt(
        &mut self,
        statement: &mut HirStmt,
        do_while_label: &Option<Lifetime>,
        condition: &coralc_ast::expressions::Expr,
        loops: &mut Vec<Option<String>>,
    ) {
        if !self.enter_depth(statement.span) {
            return;
        }
        self.rewrite_continues_in_stmt_inner(statement, do_while_label, condition, loops);
        self.leave_depth();
    }

    fn rewrite_continues_in_stmt_inner(
        &mut self,
        statement: &mut HirStmt,
        do_while_label: &Option<Lifetime>,
        condition: &coralc_ast::expressions::Expr,
        loops: &mut Vec<Option<String>>,
    ) {
        match &mut statement.kind {
            HirStmtKind::Empty | HirStmtKind::Item(_) | HirStmtKind::InnerAttribute(_) => {}
            HirStmtKind::Let { init, .. } => {
                self.rewrite_continues_in_expr(&mut init.value, do_while_label, condition, loops);
            }
            HirStmtKind::CompileAssert(expr) => {
                self.rewrite_continues_in_expr(expr, do_while_label, condition, loops);
            }
            HirStmtKind::Trust { place, .. } => {
                self.rewrite_continues_in_place(place, do_while_label, condition, loops);
            }
            HirStmtKind::Expr { expr, .. } => {
                self.rewrite_continues_in_expr(expr, do_while_label, condition, loops);
            }
        }
    }

    fn rewrite_continues_in_place(
        &mut self,
        place: &mut HirPlace,
        do_while_label: &Option<Lifetime>,
        condition: &coralc_ast::expressions::Expr,
        loops: &mut Vec<Option<String>>,
    ) {
        if !self.enter_depth(place.span) {
            return;
        }
        self.rewrite_continues_in_place_inner(place, do_while_label, condition, loops);
        self.leave_depth();
    }

    fn rewrite_continues_in_place_inner(
        &mut self,
        place: &mut HirPlace,
        do_while_label: &Option<Lifetime>,
        condition: &coralc_ast::expressions::Expr,
        loops: &mut Vec<Option<String>>,
    ) {
        match &mut place.kind {
            HirPlaceKind::Path(_) => {}
            HirPlaceKind::Field { base, .. } | HirPlaceKind::Deref(base) => {
                self.rewrite_continues_in_place(base, do_while_label, condition, loops);
            }
            HirPlaceKind::Index { base, index } => {
                self.rewrite_continues_in_place(base, do_while_label, condition, loops);
                self.rewrite_continues_in_expr(index, do_while_label, condition, loops);
            }
        }
    }

    fn rewrite_continues_in_expr(
        &mut self,
        expr: &mut HirExpr,
        do_while_label: &Option<Lifetime>,
        condition: &coralc_ast::expressions::Expr,
        loops: &mut Vec<Option<String>>,
    ) {
        if !self.enter_depth(expr.span) {
            return;
        }
        self.rewrite_continues_in_expr_inner(expr, do_while_label, condition, loops);
        self.leave_depth();
    }

    fn rewrite_continues_in_expr_inner(
        &mut self,
        expr: &mut HirExpr,
        do_while_label: &Option<Lifetime>,
        condition: &coralc_ast::expressions::Expr,
        loops: &mut Vec<Option<String>>,
    ) {
        if let HirExprKind::Continue { label } = &expr.kind {
            if continue_targets_do_while(label, do_while_label, loops) {
                let span = expr.span;
                let check = self.lower_continue_check(span, do_while_label, condition);
                expr.kind = HirExprKind::Block(check);
            }
            return;
        }
        match &mut expr.kind {
            HirExprKind::Literal(_) | HirExprKind::Path(_) | HirExprKind::MacroCall { .. } => {}
            HirExprKind::Struct { fields, .. } => {
                for field in fields {
                    if let HirStructExprFieldValue::Explicit { value, .. } = &mut field.kind.field {
                        self.rewrite_continues_in_expr(value, do_while_label, condition, loops);
                    }
                }
            }
            HirExprKind::Paren(inner) => {
                self.rewrite_continues_in_expr(inner, do_while_label, condition, loops);
            }
            HirExprKind::Tuple { items, .. } | HirExprKind::Array { items, .. } => {
                for item in items {
                    self.rewrite_continues_in_expr(item, do_while_label, condition, loops);
                }
            }
            HirExprKind::Repeat { value, count } => {
                self.rewrite_continues_in_expr(value, do_while_label, condition, loops);
                self.rewrite_continues_in_expr(count, do_while_label, condition, loops);
            }
            HirExprKind::Block(block)
            | HirExprKind::Unsafe(block)
            | HirExprKind::TryBlock(block) => {
                self.rewrite_continues_in_block(block, do_while_label, condition, loops);
            }
            HirExprKind::If {
                condition: if_condition,
                then_branch,
                else_branch,
            } => {
                self.rewrite_continues_in_expr(if_condition, do_while_label, condition, loops);
                self.rewrite_continues_in_block(then_branch, do_while_label, condition, loops);
                if let Some(else_branch) = else_branch {
                    match &mut else_branch.kind {
                        HirElseBranchKind::If(inner) => {
                            self.rewrite_continues_in_expr(inner, do_while_label, condition, loops);
                        }
                        HirElseBranchKind::Block(block) => {
                            self.rewrite_continues_in_block(
                                block,
                                do_while_label,
                                condition,
                                loops,
                            );
                        }
                    }
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.rewrite_continues_in_expr(scrutinee, do_while_label, condition, loops);
                for arm in arms {
                    if let Some(guard) = &mut arm.kind.guard {
                        self.rewrite_continues_in_expr(guard, do_while_label, condition, loops);
                    }
                    self.rewrite_continues_in_expr(
                        &mut arm.kind.body,
                        do_while_label,
                        condition,
                        loops,
                    );
                }
            }
            HirExprKind::Loop {
                label: loop_label,
                body,
            } => {
                loops.push(loop_label.as_ref().map(|label| label.kind.name.clone()));
                self.rewrite_continues_in_block(body, do_while_label, condition, loops);
                loops.pop();
            }
            HirExprKind::While {
                label: loop_label,
                condition: loop_condition,
                body,
            } => {
                loops.push(loop_label.as_ref().map(|label| label.kind.name.clone()));
                self.rewrite_continues_in_expr(loop_condition, do_while_label, condition, loops);
                self.rewrite_continues_in_block(body, do_while_label, condition, loops);
                loops.pop();
            }
            HirExprKind::For {
                label: loop_label,
                iterator,
                body,
                ..
            } => {
                self.rewrite_continues_in_expr(iterator, do_while_label, condition, loops);
                loops.push(loop_label.as_ref().map(|label| label.kind.name.clone()));
                self.rewrite_continues_in_block(body, do_while_label, condition, loops);
                loops.pop();
            }
            HirExprKind::Closure { .. } => {
                // `continue` never crosses a closure boundary.
            }
            HirExprKind::Launch {
                grid,
                block: block_dim,
                args,
                ..
            } => {
                self.rewrite_continues_in_expr(grid, do_while_label, condition, loops);
                self.rewrite_continues_in_expr(block_dim, do_while_label, condition, loops);
                for arg in args {
                    self.rewrite_continues_in_expr(arg, do_while_label, condition, loops);
                }
            }
            HirExprKind::Return(value) | HirExprKind::Break { value, .. } => {
                if let Some(value) = value {
                    self.rewrite_continues_in_expr(value, do_while_label, condition, loops);
                }
            }
            HirExprKind::Continue { .. } => {}
            HirExprKind::Unary { operand, .. }
            | HirExprKind::Cast { expr: operand, .. }
            | HirExprKind::Await { base: operand }
            | HirExprKind::Propagate { base: operand }
            | HirExprKind::Field { base: operand, .. }
            | HirExprKind::TupleField { base: operand, .. }
            | HirExprKind::TagCheck { expr: operand, .. } => {
                self.rewrite_continues_in_expr(operand, do_while_label, condition, loops);
            }
            HirExprKind::Binary { left, right, .. } | HirExprKind::Assign { left, right, .. } => {
                self.rewrite_continues_in_expr(left, do_while_label, condition, loops);
                self.rewrite_continues_in_expr(right, do_while_label, condition, loops);
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(start) = start {
                    self.rewrite_continues_in_expr(start, do_while_label, condition, loops);
                }
                if let Some(end) = end {
                    self.rewrite_continues_in_expr(end, do_while_label, condition, loops);
                }
            }
            HirExprKind::Index { base, index } => {
                self.rewrite_continues_in_expr(base, do_while_label, condition, loops);
                self.rewrite_continues_in_expr(index, do_while_label, condition, loops);
            }
            HirExprKind::Call { callee, args } => {
                self.rewrite_continues_in_expr(callee, do_while_label, condition, loops);
                for arg in args {
                    self.rewrite_continues_in_expr(arg, do_while_label, condition, loops);
                }
            }
            HirExprKind::MethodCall { receiver, args, .. } => {
                self.rewrite_continues_in_expr(receiver, do_while_label, condition, loops);
                for arg in args {
                    self.rewrite_continues_in_expr(arg, do_while_label, condition, loops);
                }
            }
        }
    }

    fn lower_continue_check(
        &mut self,
        span: Span,
        do_while_label: &Option<Lifetime>,
        condition: &coralc_ast::expressions::Expr,
    ) -> HirBlock {
        let negated = self.lower_negated_condition(condition);
        let break_expr = self.node(
            span,
            HirExprKind::Break {
                label: do_while_label.clone(),
                value: None,
            },
        );
        let break_stmt = self.node(
            span,
            HirStmtKind::Expr {
                attrs: Vec::new(),
                expr: break_expr,
                semi: true,
            },
        );
        let then_branch = self.node(
            span,
            HirBlockKind {
                statements: vec![break_stmt],
                tail: None,
            },
        );
        let check = self.node(
            span,
            HirExprKind::If {
                condition: Box::new(negated),
                then_branch,
                else_branch: None,
            },
        );
        let continue_expr = self.node(
            span,
            HirExprKind::Continue {
                label: do_while_label.clone(),
            },
        );
        let check_stmt = self.node(
            span,
            HirStmtKind::Expr {
                attrs: Vec::new(),
                expr: check,
                semi: true,
            },
        );
        let continue_stmt = self.node(
            span,
            HirStmtKind::Expr {
                attrs: Vec::new(),
                expr: continue_expr,
                semi: true,
            },
        );
        self.node(
            span,
            HirBlockKind {
                statements: vec![check_stmt, continue_stmt],
                tail: None,
            },
        )
    }

    fn lower_place(&mut self, place: &coralc_ast::statements::Place) -> HirPlace {
        if !self.enter_depth(place.span) {
            return self.dummy_place(place.span);
        }
        let lowered = self.lower_place_inner(place);
        self.leave_depth();
        lowered
    }

    fn lower_place_inner(&mut self, place: &coralc_ast::statements::Place) -> HirPlace {
        let kind = match &place.kind {
            coralc_ast::statements::PlaceKind::Path(path) => HirPlaceKind::Path(path.clone()),
            coralc_ast::statements::PlaceKind::Field { base, field } => HirPlaceKind::Field {
                base: Box::new(self.lower_place(base)),
                field: field.clone(),
            },
            coralc_ast::statements::PlaceKind::Index { base, index } => HirPlaceKind::Index {
                base: Box::new(self.lower_place(base)),
                index: Box::new(self.lower_expr(index)),
            },
            coralc_ast::statements::PlaceKind::Deref(base) => {
                HirPlaceKind::Deref(Box::new(self.lower_place(base)))
            }
        };
        self.node(place.span, kind)
    }

    fn lower_expr(&mut self, expr: &coralc_ast::expressions::Expr) -> HirExpr {
        if !self.enter_depth(expr.span) {
            return self.dummy_expr(expr.span);
        }
        let lowered = self.lower_expr_inner(expr);
        self.leave_depth();
        lowered
    }

    fn lower_expr_inner(&mut self, expr: &coralc_ast::expressions::Expr) -> HirExpr {
        use coralc_ast::expressions::ExprKind;
        let kind = match &expr.kind {
            ExprKind::Literal(literal) => HirExprKind::Literal(literal.clone()),
            ExprKind::Path(path) => HirExprKind::Path(path.clone()),
            ExprKind::Struct { path, fields } => HirExprKind::Struct {
                path: path.clone(),
                fields: fields
                    .iter()
                    .map(|field| self.lower_struct_field(field))
                    .collect(),
            },
            ExprKind::Paren(inner) => HirExprKind::Paren(Box::new(self.lower_expr(inner))),
            ExprKind::Tuple {
                items,
                trailing_comma,
            } => HirExprKind::Tuple {
                items: self.lower_exprs(items),
                trailing_comma: *trailing_comma,
            },
            ExprKind::Array {
                items,
                trailing_comma,
            } => HirExprKind::Array {
                items: self.lower_exprs(items),
                trailing_comma: *trailing_comma,
            },
            ExprKind::Repeat { value, count } => HirExprKind::Repeat {
                value: Box::new(self.lower_expr(value)),
                count: Box::new(self.lower_expr(count)),
            },
            ExprKind::Block(block) => HirExprKind::Block(self.lower_block(block)),
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => HirExprKind::If {
                condition: Box::new(self.lower_expr(condition)),
                then_branch: self.lower_block(then_branch),
                else_branch: else_branch.as_ref().map(|branch| self.lower_else(branch)),
            },
            ExprKind::Match { scrutinee, arms } => HirExprKind::Match {
                scrutinee: Box::new(self.lower_expr(scrutinee)),
                arms: arms.iter().map(|arm| self.lower_arm(arm)).collect(),
            },
            ExprKind::Loop { label, body } => HirExprKind::Loop {
                label: label.clone(),
                body: self.lower_block(body),
            },
            ExprKind::While {
                label,
                condition,
                body,
            } => HirExprKind::While {
                label: label.clone(),
                condition: Box::new(self.lower_expr(condition)),
                body: self.lower_block(body),
            },
            ExprKind::For {
                label,
                pattern,
                iterator,
                body,
            } => HirExprKind::For {
                label: label.clone(),
                pattern: pattern.clone(),
                iterator: Box::new(self.lower_expr(iterator)),
                body: self.lower_block(body),
            },
            ExprKind::Closure {
                is_move,
                params,
                body,
            } => HirExprKind::Closure {
                is_move: *is_move,
                params: params.clone(),
                body: self.lower_closure_body(body),
            },
            ExprKind::Unsafe(block) => HirExprKind::Unsafe(self.lower_block(block)),
            ExprKind::TryBlock(block) => HirExprKind::TryBlock(self.lower_block(block)),
            ExprKind::Launch {
                kernel,
                grid,
                block,
                args,
            } => HirExprKind::Launch {
                kernel: kernel.clone(),
                grid: Box::new(self.lower_expr(grid)),
                block: Box::new(self.lower_expr(block)),
                args: self.lower_exprs(args),
            },
            ExprKind::MacroCall { name, tree } => HirExprKind::MacroCall {
                name: name.clone(),
                tree: tree.clone(),
            },
            ExprKind::Return(value) => {
                HirExprKind::Return(value.as_ref().map(|value| Box::new(self.lower_expr(value))))
            }
            ExprKind::Break { label, value } => HirExprKind::Break {
                label: label.clone(),
                value: value.as_ref().map(|value| Box::new(self.lower_expr(value))),
            },
            ExprKind::Continue { label } => HirExprKind::Continue {
                label: label.clone(),
            },
            ExprKind::Unary { op, operand } => HirExprKind::Unary {
                op: op.kind,
                operand: Box::new(self.lower_expr(operand)),
            },
            ExprKind::Binary { op, left, right } => HirExprKind::Binary {
                op: op.kind,
                left: Box::new(self.lower_expr(left)),
                right: Box::new(self.lower_expr(right)),
            },
            ExprKind::Cast { expr, ty } => HirExprKind::Cast {
                expr: Box::new(self.lower_expr(expr)),
                ty: ty.clone(),
            },
            ExprKind::Assign { op, left, right } => HirExprKind::Assign {
                op: op.kind,
                left: Box::new(self.lower_expr(left)),
                right: Box::new(self.lower_expr(right)),
            },
            ExprKind::Range {
                start,
                end,
                inclusive,
            } => HirExprKind::Range {
                start: start.as_ref().map(|start| Box::new(self.lower_expr(start))),
                end: end.as_ref().map(|end| Box::new(self.lower_expr(end))),
                inclusive: *inclusive,
            },
            ExprKind::Field { base, field } => HirExprKind::Field {
                base: Box::new(self.lower_expr(base)),
                field: field.clone(),
            },
            ExprKind::TupleField { base, index } => HirExprKind::TupleField {
                base: Box::new(self.lower_expr(base)),
                index: index.clone(),
            },
            ExprKind::Index { base, index } => HirExprKind::Index {
                base: Box::new(self.lower_expr(base)),
                index: Box::new(self.lower_expr(index)),
            },
            ExprKind::Call { callee, args } => HirExprKind::Call {
                callee: Box::new(self.lower_expr(callee)),
                args: self.lower_exprs(args),
            },
            ExprKind::MethodCall {
                receiver,
                method,
                generics,
                args,
            } => HirExprKind::MethodCall {
                receiver: Box::new(self.lower_expr(receiver)),
                method: method.clone(),
                generics: generics.clone(),
                args: self.lower_exprs(args),
            },
            ExprKind::Await { base } => HirExprKind::Await {
                base: Box::new(self.lower_expr(base)),
            },
            ExprKind::Propagate { base } => HirExprKind::Propagate {
                base: Box::new(self.lower_expr(base)),
            },
            ExprKind::TagCheck { expr, tag } => HirExprKind::TagCheck {
                expr: Box::new(self.lower_expr(expr)),
                tag: tag.clone(),
            },
        };
        self.node(expr.span, kind)
    }

    fn lower_exprs(&mut self, exprs: &[coralc_ast::expressions::Expr]) -> Vec<HirExpr> {
        exprs.iter().map(|expr| self.lower_expr(expr)).collect()
    }

    fn lower_struct_field(
        &mut self,
        field: &coralc_ast::expressions::StructExprField,
    ) -> HirStructExprField {
        use coralc_ast::expressions::StructExprFieldValue;
        let kind = HirStructExprFieldKind {
            attrs: field.kind.attrs.clone(),
            field: match &field.kind.field {
                StructExprFieldValue::Shorthand(name) => {
                    HirStructExprFieldValue::Shorthand(name.clone())
                }
                StructExprFieldValue::Explicit { name, value } => {
                    HirStructExprFieldValue::Explicit {
                        name: name.clone(),
                        value: Box::new(self.lower_expr(value)),
                    }
                }
            },
        };
        self.node(field.span, kind)
    }

    fn lower_else(&mut self, branch: &coralc_ast::expressions::ElseBranch) -> HirElseBranch {
        let kind = match &branch.kind {
            ElseBranchKind::If(expr) => HirElseBranchKind::If(Box::new(self.lower_expr(expr))),
            ElseBranchKind::Block(block) => HirElseBranchKind::Block(self.lower_block(block)),
        };
        self.node(branch.span, kind)
    }

    fn lower_arm(&mut self, arm: &coralc_ast::expressions::MatchArm) -> HirMatchArm {
        let kind = HirMatchArmKind {
            attrs: arm.kind.attrs.clone(),
            pattern: arm.kind.pattern.clone(),
            guard: arm.kind.guard.as_ref().map(|guard| self.lower_expr(guard)),
            body: self.lower_expr(&arm.kind.body),
            comma: arm.kind.comma,
        };
        self.node(arm.span, kind)
    }

    fn lower_closure_body(
        &mut self,
        body: &coralc_ast::expressions::ClosureBody,
    ) -> HirClosureBody {
        match body {
            coralc_ast::expressions::ClosureBody::Expr(expr) => {
                HirClosureBody::Expr(Box::new(self.lower_expr(expr)))
            }
            coralc_ast::expressions::ClosureBody::Block { ret, block } => HirClosureBody::Block {
                ret: ret.clone(),
                block: self.lower_block(block),
            },
        }
    }
}

fn trait_item_attrs(kind: &coralc_ast::items::TraitItemKind) -> &[Attribute] {
    match kind {
        coralc_ast::items::TraitItemKind::Method(method) => &method.attrs,
        coralc_ast::items::TraitItemKind::Signature(signature) => &signature.attrs,
        coralc_ast::items::TraitItemKind::AssocType(declaration) => &declaration.attrs,
    }
}

fn impl_item_attrs(kind: &coralc_ast::items::ImplItemKind) -> &[Attribute] {
    match kind {
        coralc_ast::items::ImplItemKind::Method(method) => &method.attrs,
        coralc_ast::items::ImplItemKind::AssocType(definition) => &definition.attrs,
    }
}

/// Whether a `continue` resolves to the `do`-`while` loop being desugared,
/// given the labels of the loops nesting the `continue` site inside the body.
fn continue_targets_do_while(
    label: &Option<Lifetime>,
    do_while_label: &Option<Lifetime>,
    loops: &[Option<String>],
) -> bool {
    match label {
        None => loops.is_empty(),
        Some(label) => {
            let name = label.kind.name.as_str();
            let shadowed = loops
                .iter()
                .rev()
                .any(|outer| outer.as_deref() == Some(name));
            !shadowed
                && do_while_label
                    .as_ref()
                    .is_some_and(|own| own.kind.name == label.kind.name)
        }
    }
}
