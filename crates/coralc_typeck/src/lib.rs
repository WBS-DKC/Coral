//! Type checking for the Coral compiler.
//!
//! This first slice builds the type-level item table, lowers item signatures
//! and other declared types into the checker's type representation, and checks
//! function bodies with bidirectional inference. It reports unknown type or
//! lifetime names, missing `fn` parameter annotations, inference placeholders
//! in signatures, duplicate generic parameters and body-level type mismatches.
//! Trait obligation solving and constant evaluation belong to later stages.

mod body;
mod elision;
mod env;
mod infer;
mod lower;
mod sig;
mod trait_env;
pub mod ty;

use coralc_diag::Diagnostic;
use coralc_hir::hir::{HirCrate, HirId};
use coralc_span::{Sources, Span};

pub use sig::{DeviceAttr, DeviceKind, FENCE_ORDERS, FENCE_SCOPES, ThreadBuiltin};
pub use ty::{
    ConstArgTy, ConstParam, FloatTy, GenericArgTy, GenericParams, IntTy, LocalDefId, Region, Ty,
    TypeParam, UintTy, substitute_type_params,
};

/// Result of checking one crate.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CheckOutput {
    /// Signatures of checked callables in source order.
    pub signatures: Vec<ItemSignature>,
    /// Type-level definition names in creation order.
    pub type_definitions: Vec<String>,
    /// Per-body expression types for later stages such as MIR lowering.
    pub bodies: Vec<TypedBody>,
    /// Signature index of each body-bearing HIR node.
    pub signature_by_hir: std::collections::BTreeMap<HirId, usize>,
    /// Source name of each type definition identity.
    pub def_names: std::collections::BTreeMap<LocalDefId, String>,
    /// Call-site inference templates of every `proc` with omitted annotations,
    /// keyed by signature index.
    pub proc_inference: std::collections::BTreeMap<usize, ProcInference>,
    /// Parsed `#[kernel]`/`#[device]` attributes keyed by signature index.
    pub device: std::collections::BTreeMap<usize, DeviceAttr>,
    /// Type checking diagnostics in production order.
    pub diagnostics: Vec<Diagnostic>,
}

/// Definition-time inference templates of one `proc`.
///
/// A template is the type of an omitted parameter or return as the body left
/// it: concrete when the body constrained it (numeric literals default), or
/// a free inference variable the call site instantiates per call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcInference {
    /// Per-parameter templates aligned with signature order; `None` for
    /// annotated parameters.
    pub params: Vec<Option<Ty>>,
    /// Return template; `None` when the return type is annotated.
    pub ret: Option<Ty>,
}

/// Types recorded for one checked function body.
#[derive(Clone, Debug, PartialEq)]
pub struct TypedBody {
    /// HIR identity of the function, `proc` or method.
    pub hir: HirId,
    /// Source name.
    pub name: String,
    /// Module path of the item; empty for the crate root.
    pub module: Vec<String>,
    /// Span of the item name.
    pub span: Span,
    /// Resolved type of every checked expression, keyed by expression identity.
    pub expr_types: std::collections::BTreeMap<HirId, Ty>,
    /// Copy classification of every checked expression.
    pub copy_classes: std::collections::BTreeMap<HirId, CopyClass>,
    /// Resolved generic type arguments of every generic call expression,
    /// keyed by the callee path expression identity.
    pub call_instantiations: std::collections::BTreeMap<HirId, CallInstantiation>,
    /// Resolved parameter types of every `proc` call expression, keyed by the
    /// callee path expression identity.
    pub proc_instantiations: std::collections::BTreeMap<HirId, Vec<Ty>>,
    /// Direct call targets in call order: signature index and call span.
    pub calls: Vec<(usize, Span)>,
}

/// Generic type arguments resolved for one call expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallInstantiation {
    /// Index of the callee signature in [`CheckOutput::signatures`].
    pub signature: usize,
    /// Resolved type arguments in declaration order.
    pub types: Vec<Ty>,
    /// Span of the callee path.
    pub span: Span,
}

/// How a value may be duplicated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyClass {
    /// Every component is `Copy`; `=` copies bitwise.
    Copy,
    /// Not structurally `Copy` but has a `Clone` implementation; `=` clones.
    Clone,
    /// Neither `Copy` nor `Clone`; `=` reports E-TY-015.
    Move,
}

/// Kind of a callable item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallableKind {
    /// `fn` item.
    Function,
    /// `proc` item.
    Proc,
    /// Trait or impl method.
    Method,
    /// Function declared in an `extern` block.
    ExternFunction,
}

/// Lowered signature of one callable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemSignature {
    /// Source name.
    pub name: String,
    /// Callable kind.
    pub kind: CallableKind,
    /// Whether the callable is declared `async`.
    pub is_async: bool,
    /// Module path of the item; empty for the crate root.
    pub module: Vec<String>,
    /// Span of the item name.
    pub span: Span,
    /// Generic parameters in scope for the signature.
    pub generics: GenericParams,
    /// Parameters in source order.
    pub params: Vec<ParamSignature>,
    /// Return type; `None` only for a `proc` without a declared return type.
    pub ret: Option<Ty>,
}

/// Lowered signature of one parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParamSignature {
    /// Span of the parameter.
    pub span: Span,
    /// Parameter form.
    pub kind: ParamSig,
}

/// Lowered parameter form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParamSig {
    /// Receiver parameter.
    Receiver {
        /// Whether the receiver is borrowed.
        by_ref: bool,
        /// Whether the receiver binding is mutable.
        mutable: bool,
        /// Receiver type, including the implicit `Self` type.
        ty: Ty,
    },
    /// Annotated parameter.
    Typed(Ty),
    /// Parameter without an annotation; only allowed for `proc`.
    Omitted,
}

/// Checks one lowered crate.
#[must_use]
pub fn check_crate<'a>(krate: &HirCrate, sources: impl Into<Sources<'a>>) -> CheckOutput {
    sig::check(krate, sources.into())
}
