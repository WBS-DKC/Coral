//! Item syntax.

use coralc_lexer::token::TokenTree;

use crate::attr::{Attribute, Field, TupleField, Visibility};
use crate::expressions::Expr;
use crate::generics::{Bounds, Contract, Generics, WhereClause};
use crate::node::{Ident, Lifetime, Literal, Node};
use crate::path::{ExprPath, SimplePath, TypePath};
use crate::statements::Block;
use crate::tags::TagExpr;
use crate::types::Type;

/// Source file.
pub type File = Node<FileKind>;

/// Payload of a [`File`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileKind {
    /// Items and inner attributes in source order.
    pub items: Vec<Item>,
}

/// Item at module level or inside a block.
pub type Item = Node<ItemKind>;

/// Payload of an [`Item`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// `fn` item.
    Function(Function),
    /// `proc` item.
    Proc(Proc),
    /// `struct` item.
    Struct(Struct),
    /// `enum` item.
    Enum(Enum),
    /// `union` item.
    Union(Union),
    /// `trait` item.
    Trait(Trait),
    /// `impl` item.
    Impl(Impl),
    /// `type` alias.
    TypeAlias(TypeAlias),
    /// `const` item.
    Const(Const),
    /// `static` item.
    Static(Static),
    /// `tag` definition.
    Tag(Tag),
    /// `mod` item.
    Module(Module),
    /// `use` item.
    Use(Use),
    /// `extern` block.
    ExternBlock(ExternBlock),
    /// `macro_rules!` definition.
    MacroDef(MacroDef),
    /// Item-position macro invocation.
    MacroInvocation(MacroInvocation),
    /// Inner attribute.
    InnerAttribute(Attribute),
}

/// Qualifiers written before `fn`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FnQualifiers {
    /// `async`
    pub is_async: bool,
    /// `const`
    pub is_const: bool,
    /// `extern` with an optional ABI string.
    pub extern_abi: Option<Option<Literal>>,
}

/// `fn` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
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
    /// Body, absent for trait-style declarations.
    pub body: Option<Block>,
}

/// `proc` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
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
    pub body: Block,
}

/// Parameter of a function or procedure.
pub type Param = Node<ParamKind>;

/// Payload of a [`Param`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParamKind {
    /// Receiver parameter.
    Receiver(SelfReceiver),
    /// Ordinary pattern parameter.
    Typed {
        /// Parameter pattern.
        pattern: Box<crate::patterns::Pattern>,
        /// Optional type.
        ty: Option<Type>,
    },
}

/// Receiver parameter such as `&mut self`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelfReceiver {
    /// Whether the receiver is borrowed.
    pub by_ref: bool,
    /// Optional borrow lifetime.
    pub lifetime: Option<Lifetime>,
    /// Whether the receiver binding is mutable.
    pub mutable: bool,
}

/// `struct` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Struct {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Struct name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Option<Generics>,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
    /// Field list form.
    pub kind: StructKind,
}

/// Shape of a struct declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StructKind {
    /// Named-field struct.
    Named(Vec<Field>),
    /// Tuple struct.
    Tuple(Vec<TupleField>),
    /// Unit struct.
    Unit,
}

/// `enum` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Enum {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Enum name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Option<Generics>,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
    /// Variants.
    pub variants: Vec<Variant>,
}

/// One enum variant.
pub type Variant = Node<VariantKind>;

/// Payload of a [`Variant`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariantKind {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Variant visibility.
    pub visibility: Option<Visibility>,
    /// Variant name.
    pub name: Ident,
    /// Variant fields.
    pub fields: VariantFields,
}

/// Fields carried by an enum variant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VariantFields {
    /// Unit variant.
    Unit,
    /// Tuple variant.
    Tuple(Vec<TupleField>),
    /// Struct variant.
    Struct(Vec<Field>),
}

/// `union` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Union {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Union name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Option<Generics>,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
    /// Fields.
    pub fields: Vec<Field>,
}

/// `trait` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trait {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Trait name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Option<Generics>,
    /// Supertraits written after `:`.
    pub supertraits: Option<Bounds>,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
    /// Associated items.
    pub items: Vec<TraitItem>,
}

/// Associated item of a trait.
pub type TraitItem = Node<TraitItemKind>;

/// Payload of a [`TraitItem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TraitItemKind {
    /// Method with a default body.
    Method(TraitMethod),
    /// Method signature without a body.
    Signature(TraitSignature),
    /// Associated type declaration.
    AssocType(AssocTypeDecl),
}

/// Trait method with a default body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraitMethod {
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
    pub body: Block,
}

/// Trait method signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraitSignature {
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
}

/// Associated type declaration in a trait.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssocTypeDecl {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Associated type name.
    pub name: Ident,
    /// Bounds written after `:`.
    pub bounds: Option<Bounds>,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
}

/// `impl` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Impl {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Generic parameters.
    pub generics: Option<Generics>,
    /// Implemented trait, absent for inherent impls.
    pub trait_path: Option<TypePath>,
    /// Self type.
    pub self_ty: Type,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
    /// Associated items.
    pub items: Vec<ImplItem>,
}

/// Associated item of an impl block.
pub type ImplItem = Node<ImplItemKind>;

/// Payload of an [`ImplItem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImplItemKind {
    /// Method definition.
    Method(Box<ImplMethod>),
    /// Associated type definition.
    AssocType(Box<AssocTypeDef>),
}

/// Method defined in an impl block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImplMethod {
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
    pub body: Block,
}

/// Associated type definition in an impl block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssocTypeDef {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Associated type name.
    pub name: Ident,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
    /// Defined type.
    pub ty: Type,
}

/// `type` alias.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeAlias {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Alias name.
    pub name: Ident,
    /// Generic parameters.
    pub generics: Option<Generics>,
    /// Where clause.
    pub where_clause: Option<WhereClause>,
    /// Aliased type.
    pub ty: Type,
}

/// `const` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Const {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Constant name.
    pub name: Ident,
    /// Declared type.
    pub ty: Type,
    /// Initializer.
    pub value: Expr,
}

/// `static` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Static {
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
    /// Initializer.
    pub value: Expr,
}

/// `tag` definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Tag name.
    pub name: Ident,
    /// Whether the tag is fragile.
    pub fragile: bool,
    /// Whether the tag is infectious.
    pub infectious: bool,
    /// Optional set definition after `=`.
    pub definition: Option<TagExpr>,
}

/// `mod` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Module name.
    pub name: Ident,
    /// Body form.
    pub body: ModuleBody,
}

/// Body of a module declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModuleBody {
    /// External file module.
    External,
    /// Inline module.
    Inline(ModuleItems),
}

/// Items of an inline module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleItems {
    /// Items and inner attributes in source order.
    pub items: Vec<Item>,
}

/// `use` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Use {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Import tree.
    pub tree: UseTree,
}

/// Node of a `use` tree.
pub type UseTree = Node<UseTreeKind>;

/// Payload of a [`UseTree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UseTreeKind {
    /// Path written before the final tree segment.
    pub prefix: Option<SimplePath>,
    /// Final tree segment.
    pub segment: UseSegment,
}

/// Final segment of a `use` tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UseSegment {
    /// `*`
    Glob,
    /// `{ ... }`
    Group(Vec<UseTree>),
    /// Named import with optional alias.
    Name {
        /// Imported name.
        name: Ident,
        /// Optional alias.
        alias: Option<UseAlias>,
    },
}

/// Alias of a named import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UseAlias {
    /// `as name`
    Ident(Ident),
    /// `as _`
    Underscore,
}

/// `extern` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternBlock {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// ABI string.
    pub abi: Option<Literal>,
    /// Declarations.
    pub items: Vec<ExternItem>,
}

/// Declaration inside an `extern` block.
pub type ExternItem = Node<ExternItemKind>;

/// Payload of an [`ExternItem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternItemKind {
    /// Inner attribute.
    InnerAttribute(Attribute),
    /// Foreign function.
    Function(ExternFunction),
    /// Foreign static.
    Static(ExternStatic),
}

/// Function declared in an `extern` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternFunction {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Function name.
    pub name: Ident,
    /// Parameters.
    pub params: Vec<Param>,
    /// Return type.
    pub ret: Option<Type>,
    /// Contract block.
    pub contract: Option<Contract>,
}

/// Static declared in an `extern` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternStatic {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Whether the static is mutable.
    pub mutable: bool,
    /// Static name.
    pub name: Ident,
    /// Declared type.
    pub ty: Type,
}

/// `macro_rules!` definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacroDef {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Macro name.
    pub name: Ident,
    /// Arms.
    pub arms: Vec<MacroArm>,
}

/// One `macro_rules!` arm.
pub type MacroArm = Node<MacroArmKind>;

/// Payload of a [`MacroArm`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacroArmKind {
    /// Matcher.
    pub matcher: TokenTree,
    /// Transcriber after `=>`.
    pub transcriber: TokenTree,
}

/// Item-position macro invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacroInvocation {
    /// Outer attributes.
    pub attrs: Vec<Attribute>,
    /// Macro path.
    pub path: ExprPath,
    /// Delimited arguments.
    pub tree: TokenTree,
    /// Whether a terminating `;` was written.
    pub semi: bool,
}
