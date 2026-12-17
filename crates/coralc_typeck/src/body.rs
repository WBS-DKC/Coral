//! Function body checking: bidirectional expression inference over the HIR.
//!
//! Bodies are checked after the signature pass, so calls may target functions
//! declared later and forward references never change results. Imports remain
//! opaque: calls into imported modules produce unknown types instead of
//! guesses, keeping the checker free of false positives until trait solving
//! and `coralc_resolve` integration arrive.

use std::collections::{BTreeMap, BTreeSet};

use coralc_ast::expressions::{AssignOpKind, BinaryOpKind, ClosureParam, MacroName, UnaryOpKind};
use coralc_ast::generics::Bound;
use coralc_ast::inline_asm;
use coralc_ast::node::Literal;
use coralc_ast::path::{ExprPath, ExprPathKind, GenericArgKind, GenericArgs, PathIdentKind};
use coralc_ast::patterns::{PathPattern, Pattern, PatternKind};
use coralc_ast::statements::LetOp;
use coralc_ast::types::Type;
use coralc_diag::{Diagnostic, messages};
use coralc_hir::hir::{
    HirBlock, HirClosureBody, HirCrate, HirElseBranchKind, HirExpr, HirExprKind, HirId, HirItem,
    HirItemKind, HirModuleBody, HirPlace, HirPlaceKind, HirStmtKind, HirStructExprFieldValue,
};
use coralc_lexer::token::{
    FloatSuffix, ImaginarySuffix, IntSuffix, LiteralKind as LexicalKind, Radix, TokenTree,
};
use coralc_span::{Sources, Span};

use crate::env::{ItemTable, ModuleLookup, path_ident_name};
use crate::infer::{Inference, float_suffix_ty, int_suffix_ty, is_integer, is_numeric};
use crate::lower::Lowerer;
use crate::sig::{
    DeviceAttr, EnumLayout, FENCE_ORDERS, FENCE_SCOPES, Facts, StructLayout, ThreadBuiltin,
    ValueDef, VariantFieldLayout,
};
use crate::trait_env;
use crate::ty::{
    ConstArgTy, FloatTy, GenericArgTy, GenericParams, IntTy, LocalDefId, Region, Ty, UintTy,
};
use crate::{
    CallInstantiation, CallableKind, CopyClass, ItemSignature, ParamSig, ProcInference, TypedBody,
};

/// Checks every function body reachable from the crate.
///
/// `proc_inference` seeds the definition-time templates used to resolve
/// `proc` calls; entries of bodies checked here replace them in the result.
pub(crate) fn check(
    krate: &HirCrate,
    table: &ItemTable,
    facts: &Facts,
    proc_inference: BTreeMap<usize, ProcInference>,
    sources: Sources<'_>,
) -> (
    Vec<Diagnostic>,
    Vec<TypedBody>,
    BTreeMap<usize, ProcInference>,
) {
    let mut checker = BodyChecker::new(table, facts, proc_inference, sources);
    checker.items(&krate.items, &[]);
    (checker.diagnostics, checker.bodies, checker.proc_inference)
}

/// Records the definition-time inference templates of every `proc`.
///
/// Callers checked before a `proc` in source order need this body's templates,
/// so they are computed in a pass of their own first. Inference variables are
/// local to a checker, so the templates are only meaningful together with the
/// seed map they produce; call sites substitute free variables per call.
pub(crate) fn check_proc_records(
    krate: &HirCrate,
    table: &ItemTable,
    facts: &Facts,
    sources: Sources<'_>,
) -> BTreeMap<usize, ProcInference> {
    let mut checker = BodyChecker::new(table, facts, BTreeMap::new(), sources);
    checker.items(&krate.items, &[]);
    checker.proc_inference
}

struct Local {
    ty: Ty,
    /// Whether the value derives from a thread identity builtin.
    tainted: bool,
}

/// One generic signature instantiated at a call site.
struct Instantiation {
    params: Vec<Ty>,
    ret: Ty,
    types: BTreeMap<String, Ty>,
}

struct LoopContext {
    label: Option<String>,
    ty: Ty,
    has_value: bool,
}

/// Memory space of a device reference (design §10.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Space {
    /// Global device memory (`&gpu::DeviceSlice<T>`).
    Global,
    /// Workgroup-shared memory (`&gpu::Shared<T>`).
    Shared,
    /// Constant memory (`&gpu::Constant<T>`).
    Constant,
    /// Host-owned device buffer (`gpu::Buffer<T, Space>`).
    Buffer,
}

impl Space {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "DeviceSlice" => Some(Space::Global),
            "Shared" => Some(Space::Shared),
            "Constant" => Some(Space::Constant),
            "Buffer" => Some(Space::Buffer),
            _ => None,
        }
    }

    fn path(path: &[String]) -> Option<Self> {
        match path {
            [gpu, name] if gpu == "gpu" => Self::from_name(name),
            [name] => Self::from_name(name),
            _ => None,
        }
    }
}

struct BodyChecker<'a> {
    table: &'a ItemTable,
    facts: &'a Facts,
    sources: Sources<'a>,
    diagnostics: Vec<Diagnostic>,
    bodies: Vec<TypedBody>,
    module: Vec<String>,
    generics: GenericParams,
    self_ty: Option<Ty>,
    inference: Inference,
    scopes: Vec<BTreeMap<String, Local>>,
    ret_ty: Ty,
    in_async: bool,
    in_init: bool,
    /// Device attribute of the body being checked; `None` for host code.
    device: Option<DeviceAttr>,
    /// Nesting depth of `unsafe` blocks; `asm!` requires a nonzero depth.
    unsafe_depth: u32,
    loops: Vec<LoopContext>,
    recording: bool,
    expr_types: BTreeMap<HirId, Ty>,
    call_instantiations: BTreeMap<HirId, CallInstantiation>,
    proc_instantiations: BTreeMap<HirId, Vec<Ty>>,
    calls: Vec<(usize, Span)>,
    proc_inference: BTreeMap<usize, ProcInference>,
    /// Omitted `proc` parameter variables of the body being checked; free
    /// variables derived from them propagate to the caller instead of being
    /// reported.
    own_omitted: Vec<Ty>,
    /// Return variables of omitted-return `proc` calls awaiting their final
    /// resolution check at the end of the enclosing body.
    pending_proc_rets: Vec<(Span, Ty)>,
    /// Expressions whose value provably derives from a thread identity
    /// builtin (`thread::global_id` and friends), directly or through
    /// operands and assignments.
    tainted: BTreeSet<HirId>,
    /// Integer literals recorded for the range check run at the end of a body.
    int_literals: Vec<IntLiteral>,
    /// Nesting depth of control flow guarded by a thread-tainted condition.
    /// A barrier inside such a context may diverge across the workgroup.
    divergence: u32,
}

impl<'a> BodyChecker<'a> {
    fn new(
        table: &'a ItemTable,
        facts: &'a Facts,
        proc_inference: BTreeMap<usize, ProcInference>,
        sources: Sources<'a>,
    ) -> Self {
        BodyChecker {
            table,
            facts,
            sources,
            diagnostics: Vec::new(),
            bodies: Vec::new(),
            module: Vec::new(),
            generics: GenericParams::default(),
            self_ty: None,
            inference: Inference::new(),
            scopes: Vec::new(),
            ret_ty: Ty::Unit,
            in_async: false,
            in_init: false,
            device: None,
            unsafe_depth: 0,
            loops: Vec::new(),
            recording: false,
            expr_types: BTreeMap::new(),
            call_instantiations: BTreeMap::new(),
            proc_instantiations: BTreeMap::new(),
            calls: Vec::new(),
            proc_inference,
            own_omitted: Vec::new(),
            pending_proc_rets: Vec::new(),
            tainted: BTreeSet::new(),
            int_literals: Vec::new(),
            divergence: 0,
        }
    }
}

/// An integer literal whose range is checked once its type is resolved.
struct IntLiteral {
    id: HirId,
    span: Span,
    /// Magnitude as written; `None` when it exceeds every integer type.
    magnitude: Option<u128>,
    /// Whether a unary minus folds into this literal.
    negative: bool,
    ty: Ty,
}

/// Returns the bit width and signedness of an integer primitive.
fn int_width(ty: &Ty) -> Option<(u32, bool)> {
    let width = match ty {
        Ty::Int(IntTy::I8) => (8, true),
        Ty::Int(IntTy::I16) => (16, true),
        Ty::Int(IntTy::I32) => (32, true),
        Ty::Int(IntTy::I64) => (64, true),
        Ty::Int(IntTy::I128) => (128, true),
        Ty::Int(IntTy::Isize) => (64, true),
        Ty::Uint(UintTy::U8) => (8, false),
        Ty::Uint(UintTy::U16) => (16, false),
        Ty::Uint(UintTy::U32) => (32, false),
        Ty::Uint(UintTy::U64) => (64, false),
        Ty::Uint(UintTy::U128) => (128, false),
        Ty::Uint(UintTy::Usize) => (64, false),
        _ => return None,
    };
    Some(width)
}

/// Whether a magnitude fits an integer type, mirroring the codegen literal
/// rule: signed values may reach `MIN` only under a unary minus.
fn int_magnitude_fits(magnitude: u128, negative: bool, bits: u32, signed: bool) -> bool {
    if signed {
        let limit = 1u128 << (bits - 1);
        magnitude < limit || (magnitude == limit && negative)
    } else {
        bits >= 128 || magnitude < (1u128 << bits)
    }
}

/// Returns the magnitude of an integer literal, or `None` if it is unparseable
/// or exceeds `u128::MAX`.
fn int_literal_magnitude(text: &str, radix: Radix, suffix: Option<IntSuffix>) -> Option<u128> {
    let mut body = text.trim();
    if let Some(suffix) = suffix
        && let Some(stripped) = body.strip_suffix(suffix.as_str())
    {
        body = stripped;
    }
    let prefix = radix.prefix();
    if !prefix.is_empty() && body.len() >= 2 && body[..2].eq_ignore_ascii_case(prefix) {
        body = &body[2..];
    }
    let digits: String = body.chars().filter(|ch| *ch != '_').collect();
    if digits.is_empty() {
        return None;
    }
    u128::from_str_radix(&digits, radix.base()).ok()
}

/// Resolution of a value-namespace path.
enum Resolved {
    Local(Ty),
    Function(usize),
    Constant(Ty),
    Static(Ty),
    Struct(LocalDefId),
    Variant(VariantCtor),
    EnumVariant { def: LocalDefId, variant: usize },
    SelfType,
    External,
    Missing,
}

#[derive(Clone, Copy)]
enum VariantCtor {
    None,
    Some,
    Ok,
    Err,
}

impl VariantCtor {
    fn from_path(names: &[String]) -> Option<Self> {
        match names {
            [name] => Self::from_name(name),
            [prefix, name] if prefix == "Option" => match name.as_str() {
                "Some" => Some(Self::Some),
                "None" => Some(Self::None),
                _ => None,
            },
            [prefix, name] if prefix == "Result" => match name.as_str() {
                "Ok" => Some(Self::Ok),
                "Err" => Some(Self::Err),
                _ => None,
            },
            _ => None,
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "Some" => Some(Self::Some),
            "None" => Some(Self::None),
            "Ok" => Some(Self::Ok),
            "Err" => Some(Self::Err),
            _ => None,
        }
    }
}

impl BodyChecker<'_> {
    fn items(&mut self, items: &[HirItem], module: &[String]) {
        for item in items {
            self.item(item, module);
        }
    }

    fn item(&mut self, item: &HirItem, module: &[String]) {
        match &item.kind {
            HirItemKind::Function(function) => {
                if let Some(body) = &function.body {
                    self.body(
                        item.id,
                        module,
                        &function.params,
                        body,
                        function.qualifiers.is_async,
                        None,
                    );
                }
            }
            HirItemKind::Proc(proc) => {
                self.body(item.id, module, &proc.params, &proc.body, false, None);
            }
            HirItemKind::Trait(trait_item) => {
                for member in &trait_item.items {
                    if let coralc_hir::hir::HirTraitItemKind::Method(method) = &member.kind {
                        self.body(member.id, module, &method.params, &method.body, false, None);
                    }
                }
            }
            HirItemKind::Impl(impl_item) => {
                for member in &impl_item.items {
                    if let coralc_hir::hir::HirImplItemKind::Method(method) = &member.kind {
                        let in_async = method.qualifiers.is_async;
                        let self_ty = self.facts.impl_self.get(&member.id).cloned();
                        self.body(
                            member.id,
                            module,
                            &method.params,
                            &method.body,
                            in_async,
                            self_ty,
                        );
                    }
                }
            }
            HirItemKind::Const(constant) => {
                let declared = self.value_type(module, &constant.name.kind.name);
                self.initializer(module, &constant.value, declared);
            }
            HirItemKind::Static(item) => {
                let declared = self.value_type(module, &item.name.kind.name);
                self.initializer(module, &item.value, declared);
            }
            HirItemKind::Module(module_item) => {
                if let HirModuleBody::Inline(items) = &module_item.body {
                    let mut path = module.to_vec();
                    path.push(module_item.name.kind.name.clone());
                    self.items(items, &path);
                }
            }
            _ => {}
        }
    }

    fn value_type(&self, module: &[String], name: &str) -> Option<Ty> {
        match self.facts.values.get(&(module.to_vec(), name.to_owned())) {
            Some(ValueDef::Constant(ty) | ValueDef::Static(ty)) => Some(ty.clone()),
            _ => None,
        }
    }

    fn initializer(&mut self, module: &[String], value: &HirExpr, declared: Option<Ty>) {
        self.module = module.to_vec();
        self.generics = GenericParams::default();
        self.self_ty = None;
        self.in_async = false;
        self.device = None;
        self.unsafe_depth = 0;
        self.ret_ty = declared.clone().unwrap_or(Ty::Unit);
        self.loops.clear();
        self.scopes.clear();
        self.scopes.push(BTreeMap::new());
        self.in_init = true;
        self.recording = false;
        self.tainted.clear();
        self.divergence = 0;
        let ty = self.infer_expr(value);
        self.in_init = false;
        if let Some(declared) = declared {
            self.unify_or(&declared, &ty, value.span);
        }
        self.finish_value_span(value.span);
    }

    fn body(
        &mut self,
        hir: HirId,
        module: &[String],
        params: &[coralc_ast::items::Param],
        body: &HirBlock,
        in_async: bool,
        self_ty: Option<Ty>,
    ) {
        let Some(&index) = self.facts.sig_by_hir.get(&hir) else {
            return;
        };
        let signature = self.facts.signatures[index].clone();
        self.module = module.to_vec();
        self.generics = signature.generics.clone();
        self.self_ty = self_ty;
        self.in_async = in_async;
        self.device = self.facts.device.get(&index).copied();
        self.unsafe_depth = 0;
        self.in_init = false;
        let declared_ret = signature.ret.clone().unwrap_or(Ty::Unit);
        self.ret_ty = self.substitute(&declared_ret);
        self.loops.clear();
        self.scopes.clear();
        self.scopes.push(BTreeMap::new());
        self.recording = true;
        self.expr_types.clear();
        self.call_instantiations.clear();
        self.proc_instantiations.clear();
        self.calls.clear();
        self.pending_proc_rets.clear();
        self.own_omitted.clear();
        self.tainted.clear();
        self.divergence = 0;

        let mut omitted: Vec<Option<Ty>> = Vec::new();
        for (param, sig_param) in params.iter().zip(signature.params.iter()) {
            match &param.kind {
                coralc_ast::items::ParamKind::Receiver(_) => {
                    let ty = match &sig_param.kind {
                        ParamSig::Receiver { ty, .. } | ParamSig::Typed(ty) => {
                            let ty = ty.clone();
                            self.substitute(&ty)
                        }
                        ParamSig::Omitted => Ty::Error,
                    };
                    self.declare("self", ty);
                    omitted.push(None);
                }
                coralc_ast::items::ParamKind::Typed { pattern, .. } => {
                    let ty = match &sig_param.kind {
                        ParamSig::Omitted => {
                            let ty = self.inference.fresh_general(false);
                            omitted.push(Some(ty.clone()));
                            self.own_omitted.push(ty.clone());
                            ty
                        }
                        _ => {
                            omitted.push(None);
                            let ty = self.param_ty(sig_param);
                            self.substitute(&ty)
                        }
                    };
                    self.bind_pattern(pattern, &ty);
                }
            }
        }

        let body_ty = self.infer_block(body);
        if let Some(ret) = &signature.ret {
            let ret = self.substitute(ret);
            self.unify_or(&ret, &body_ty, body.span);
        }
        self.finish_value_span(signature.span);
        if signature.kind == CallableKind::Proc {
            // Capture the templates after defaulting so they agree with the
            // recorded expression types: a slot the body constrained (numeric
            // literals, comparisons) freezes, an unconstrained slot stays
            // symbolic and is instantiated per call.
            let params: Vec<Option<Ty>> = omitted
                .iter()
                .map(|slot| slot.as_ref().map(|ty| self.inference.resolve(ty)))
                .collect();
            let ret = signature
                .ret
                .is_none()
                .then(|| self.inference.resolve(&body_ty));
            if ret.is_some() || params.iter().any(Option::is_some) {
                self.proc_inference
                    .insert(index, ProcInference { params, ret });
            }
        }
        let own = self.own_template_roots();
        for (span, ty) in std::mem::take(&mut self.pending_proc_rets) {
            let roots = self.inference.unresolved_general_roots(&ty);
            if roots.is_empty() || roots.is_subset(&own) {
                continue;
            }
            self.diagnostics.push(Diagnostic::error(
                messages::TY_PROC_CODE,
                messages::TY_PROC_RETURN_INFERENCE,
                span,
            ));
        }
        self.recording = false;
        let mut expr_types = BTreeMap::new();
        let mut copy_classes = BTreeMap::new();
        for (id, ty) in std::mem::take(&mut self.expr_types) {
            let ty = self.inference.resolve(&ty);
            let copy = self.bitwise_copy(&ty, &mut Vec::new());
            let class = if copy {
                CopyClass::Copy
            } else if self.copy_allowed(&ty, &mut Vec::new()) {
                CopyClass::Clone
            } else {
                CopyClass::Move
            };
            copy_classes.insert(id, class);
            expr_types.insert(id, ty);
        }
        let call_instantiations = std::mem::take(&mut self.call_instantiations)
            .into_iter()
            .map(|(id, instantiation)| {
                let types = instantiation
                    .types
                    .iter()
                    .map(|ty| self.inference.resolve(ty))
                    .collect();
                (
                    id,
                    CallInstantiation {
                        types,
                        ..instantiation
                    },
                )
            })
            .collect();
        let proc_instantiations = std::mem::take(&mut self.proc_instantiations)
            .into_iter()
            .map(|(id, params)| {
                let params = params.iter().map(|ty| self.inference.resolve(ty)).collect();
                (id, params)
            })
            .collect();
        if self.inference.take_depth_breach() {
            self.report_type_depth(signature.span);
        }
        self.bodies.push(TypedBody {
            hir,
            name: signature.name.clone(),
            module: module.to_vec(),
            span: signature.span,
            expr_types,
            copy_classes,
            call_instantiations,
            proc_instantiations,
            calls: std::mem::take(&mut self.calls),
        });
    }

    fn param_ty(&self, sig: &crate::ParamSignature) -> Ty {
        match &sig.kind {
            ParamSig::Receiver { ty, .. } | ParamSig::Typed(ty) => ty.clone(),
            ParamSig::Omitted => Ty::Error,
        }
    }

    fn finish_value_span(&mut self, span: Span) {
        let unresolved = self.inference.finish();
        for _ in unresolved {
            self.diagnostics.push(Diagnostic::error(
                messages::TY_CODE,
                messages::TY_TYPE_UNCERTAIN,
                span,
            ));
        }
        if self.inference.take_depth_breach() {
            self.report_type_depth(span);
        }
        self.check_int_ranges();
    }

    /// Reports the shared structural-descent bound (E-TY-026) at `span`.
    fn report_type_depth(&mut self, span: Span) {
        let limit = i64::try_from(crate::infer::TYPE_DEPTH_LIMIT).expect("limit fits in i64");
        self.diagnostics.push(
            Diagnostic::error(
                messages::TY_TYPE_DEPTH_CODE,
                messages::TY_TYPE_DEPTH_LIMIT,
                span,
            )
            .with_arg("limit", limit),
        );
    }

    /// Reports every integer literal whose value its resolved type cannot
    /// represent; a type left unresolved by inference falls back to the
    /// `{integer}` default and is checked against it too.
    fn check_int_ranges(&mut self) {
        for literal in std::mem::take(&mut self.int_literals) {
            let resolved = self.inference.resolve(&literal.ty);
            let Some((bits, signed)) = int_width(&resolved) else {
                continue;
            };
            let fits = literal.magnitude.is_some_and(|magnitude| {
                int_magnitude_fits(magnitude, literal.negative, bits, signed)
            });
            if fits {
                continue;
            }
            let value = match literal.magnitude {
                Some(magnitude) if literal.negative => format!("-{magnitude}"),
                Some(magnitude) => magnitude.to_string(),
                None => "too large".to_owned(),
            };
            self.diagnostics.push(
                Diagnostic::error(
                    messages::TY_CONST_CODE,
                    messages::TY_LITERAL_OUT_OF_RANGE,
                    literal.span,
                )
                .with_arg("value", value)
                .with_arg("ty", render(&resolved, self.table)),
            );
        }
    }

    fn substitute(&self, ty: &Ty) -> Ty {
        substitute_ty(ty, &BTreeMap::new(), self.self_ty.as_ref())
    }

    fn lower_type(&mut self, ty: &Type) -> Ty {
        let mut lower = Lowerer::new(
            self.table,
            &self.module,
            &self.generics,
            &mut self.diagnostics,
        )
        .with_traits(&self.facts.traits);
        lower.lower_type(ty)
    }

    /// Lowers an expression-position annotation, where `_` denotes a fresh
    /// inference variable (type system §6.3: `let`, closure parameters).
    fn lower_type_ann(&mut self, ty: &Type) -> Ty {
        let mut lower = Lowerer::new(
            self.table,
            &self.module,
            &self.generics,
            &mut self.diagnostics,
        )
        .with_traits(&self.facts.traits)
        .with_infer(&mut self.inference);
        lower.lower_type(ty)
    }

    fn push_scope(&mut self) {
        self.scopes.push(BTreeMap::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn declare(&mut self, name: &str, ty: Ty) {
        self.scopes
            .last_mut()
            .expect("scope stack is non-empty")
            .insert(name.to_owned(), Local { ty, tainted: false });
    }

    fn lookup_local(&self, name: &str) -> Option<Ty> {
        for scope in self.scopes.iter().rev() {
            if let Some(local) = scope.get(name) {
                return Some(local.ty.clone());
            }
        }
        None
    }

    /// Checks one `asm!` invocation (draft §10.6): placement (device code,
    /// family-qualified, `unsafe`, family declares `inline_asm`) and operand
    /// shape (E-TY-022), then reports operand names that do not resolve.
    fn check_asm(&mut self, tree: &TokenTree, span: Span) {
        match &self.device {
            None => self.push_asm_error(span, "`asm!` is only available in device code"),
            Some(attr) => match attr.family {
                None => self.push_asm_error(
                    span,
                    "`asm!` requires a family-qualified `#[kernel]` or `#[device]`",
                ),
                Some(family) if !family.declares_inline_asm() => self.push_asm_error(
                    span,
                    format!("the `{family}` family does not declare the `inline_asm` capability"),
                ),
                Some(_) => {}
            },
        }
        if self.unsafe_depth == 0 {
            self.push_asm_error(span, "`asm!` must appear inside an `unsafe` block");
        }
        let Some(file) = self.sources.file_of(tree.span()) else {
            self.push_asm_error(
                tree.span(),
                "`asm!` tokens do not belong to the compiled sources",
            );
            return;
        };
        let invocation = match inline_asm::parse_invocation(tree, file) {
            Ok(invocation) => invocation,
            Err((detail, error_span)) => {
                self.push_asm_error(error_span, detail);
                return;
            }
        };
        if invocation.outputs().count() > 1 {
            self.push_asm_error(span, "at most one `out` operand is supported");
        }
        for operand in &invocation.operands {
            if self.lookup_local(&operand.local).is_none() {
                self.diagnostics.push(
                    Diagnostic::error(messages::TY_CODE, messages::TY_UNKNOWN_VALUE, operand.span)
                        .with_arg("name", operand.local.clone()),
                );
            }
        }
    }

    fn push_asm_error(&mut self, span: Span, detail: impl Into<String>) {
        self.diagnostics.push(
            Diagnostic::error(messages::TY_DEVICE_ASM_CODE, messages::TY_DEVICE_ASM, span)
                .with_arg("detail", detail.into()),
        );
    }

    /// Thread-taint of the innermost binding of `name`.
    fn local_taint(&self, name: &str) -> bool {
        for scope in self.scopes.iter().rev() {
            if let Some(local) = scope.get(name) {
                return local.tainted;
            }
        }
        false
    }

    /// Marks the innermost binding of `name` as thread-tainted or clean.
    fn set_local_taint(&mut self, name: &str, tainted: bool) {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(local) = scope.get_mut(name) {
                local.tainted = tainted;
                return;
            }
        }
    }

    /// Marks every binding introduced by `pattern` as thread-tainted.
    fn mark_pattern_tainted(&mut self, pattern: &Pattern) {
        match &pattern.kind {
            PatternKind::Ident {
                name, subpattern, ..
            } => {
                self.set_local_taint(&name.kind.name, true);
                if let Some(subpattern) = subpattern {
                    self.mark_pattern_tainted(subpattern);
                }
            }
            PatternKind::Paren(inner) => self.mark_pattern_tainted(inner),
            PatternKind::Tuple { items, .. } | PatternKind::TupleStruct { items, .. } => {
                for item in items {
                    self.mark_pattern_tainted(item);
                }
            }
            PatternKind::Struct { fields, .. } => {
                for field in fields {
                    if let coralc_ast::patterns::StructPatternFieldValue::Named {
                        pattern: Some(pattern),
                        ..
                    } = &field.kind.field
                    {
                        self.mark_pattern_tainted(pattern);
                    }
                }
            }
            PatternKind::Or { patterns, .. } => {
                if let Some(first) = patterns.first() {
                    self.mark_pattern_tainted(first);
                }
            }
            PatternKind::Wildcard
            | PatternKind::Rest
            | PatternKind::Literal { .. }
            | PatternKind::Slice { .. }
            | PatternKind::Range { .. }
            | PatternKind::Path(_) => {}
        }
    }

    fn bind_pattern(&mut self, pattern: &Pattern, ty: &Ty) {
        match &pattern.kind {
            PatternKind::Ident {
                name, subpattern, ..
            } => {
                self.declare(&name.kind.name, ty.clone());
                if let Some(subpattern) = subpattern {
                    self.bind_pattern(subpattern, ty);
                }
            }
            PatternKind::Paren(inner) => self.bind_pattern(inner, ty),
            PatternKind::Tuple { items, .. } => {
                let elements = match self.inference.resolve(ty) {
                    Ty::Tuple(elements) if elements.len() == items.len() => elements,
                    _ => vec![Ty::Error; items.len()],
                };
                for (item, element) in items.iter().zip(&elements) {
                    self.bind_pattern(item, element);
                }
            }
            PatternKind::Or { patterns, .. } => {
                if let Some(first) = patterns.first() {
                    self.bind_pattern(first, ty);
                }
            }
            PatternKind::TupleStruct { path, items, .. } => {
                self.bind_tuple_struct_pattern(path, items, ty);
            }
            PatternKind::Struct { path, fields } => {
                self.bind_struct_pattern(path, fields, ty);
            }
            PatternKind::Path(path) => self.check_variant_path_pattern(path, pattern.span),
            PatternKind::Wildcard
            | PatternKind::Rest
            | PatternKind::Literal { .. }
            | PatternKind::Slice { .. }
            | PatternKind::Range { .. } => {}
        }
    }

    /// Binds the field patterns of a tuple struct or tuple enum variant.
    fn bind_tuple_struct_pattern(
        &mut self,
        path: &coralc_ast::path::TypePath,
        items: &[Pattern],
        ty: &Ty,
    ) {
        let Some(names) = type_path_names(path) else {
            return;
        };
        if let Some(builtin) = builtin_variant_pattern(&names) {
            let resolved = self.inference.resolve(ty);
            if let Ty::External { path, args } = &resolved {
                let index = match (builtin, path.last().map(String::as_str)) {
                    (BuiltinVariant::Some, Some("Option"))
                    | (BuiltinVariant::Ok, Some("Result")) => 0,
                    (BuiltinVariant::Err, Some("Result")) => 1,
                    _ => usize::MAX,
                };
                let field = args.get(index).and_then(|arg| match arg {
                    GenericArgTy::Type(ty) => Some(ty.clone()),
                    _ => None,
                });
                if let (Some(field), Some(item)) = (field, items.first()) {
                    self.bind_pattern(item, &field);
                }
            }
            return;
        }
        if let Some((def, variant)) = self.resolve_enum_variant(&names) {
            let fields = self
                .enum_layout(def)
                .and_then(|layout| layout.variants.get(variant))
                .map(|variant| variant.fields.clone());
            let Some(VariantFieldLayout::Tuple(field_tys)) = fields else {
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_MISMATCH_CODE,
                        messages::TY_TYPE_MISMATCH,
                        path.span,
                    )
                    .with_arg("expected", "a tuple variant pattern".to_owned())
                    .with_arg("found", "a variant without tuple fields".to_owned()),
                );
                for item in items {
                    self.bind_pattern(item, &Ty::Error);
                }
                return;
            };
            if field_tys.len() != items.len() {
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_MISMATCH_CODE,
                        messages::TY_TYPE_MISMATCH,
                        path.span,
                    )
                    .with_arg("expected", format!("{} field(s)", field_tys.len()))
                    .with_arg("found", format!("{} subpattern(s)", items.len())),
                );
            }
            let types = self.pattern_type_args(def, ty);
            for (item, field) in items.iter().zip(&field_tys) {
                let field = substitute_with(field, &types, &BTreeMap::new(), self.self_ty.as_ref());
                self.bind_pattern(item, &field);
            }
            return;
        }
        if let ResolvedStruct::Found(def, module, name) = self.resolve_struct(&names) {
            let _ = def;
            if let Some(layout) = self.facts.structs.get(&(module, name)).cloned() {
                let (types, consts) = self.struct_arguments(&layout, None);
                for (item, field) in items.iter().zip(&layout.tuple) {
                    let field = substitute_with(field, &types, &consts, self.self_ty.as_ref());
                    self.bind_pattern(item, &field);
                }
            }
        }
    }

    /// Binds one named field of a struct pattern; shorthand `{ w }` binds `w`.
    fn bind_struct_field(
        &mut self,
        name: &coralc_ast::node::Ident,
        pattern: Option<&Pattern>,
        ty: Option<Ty>,
    ) {
        let ty = ty.unwrap_or(Ty::Error);
        if let Some(pattern) = pattern {
            self.bind_pattern(pattern, &ty);
        } else if name
            .kind
            .name
            .chars()
            .next()
            .is_some_and(|first| first.is_lowercase() || first == '_')
        {
            self.declare(&name.kind.name, ty);
        }
    }

    /// Binds the named field patterns of a struct or struct enum variant.
    fn bind_struct_pattern(
        &mut self,
        path: &coralc_ast::path::TypePath,
        fields: &[coralc_ast::patterns::StructPatternField],
        ty: &Ty,
    ) {
        let Some(names) = type_path_names(path) else {
            return;
        };
        if let Some((def, variant)) = self.resolve_enum_variant(&names) {
            let named = self
                .enum_layout(def)
                .and_then(|layout| layout.variants.get(variant))
                .map(|variant| variant.fields.clone());
            let Some(VariantFieldLayout::Named(field_tys)) = named else {
                return;
            };
            let types = self.pattern_type_args(def, ty);
            for field in fields {
                if let coralc_ast::patterns::StructPatternFieldValue::Named { name, pattern } =
                    &field.kind.field
                {
                    let field_ty = field_tys.get(&name.kind.name).map(|field| {
                        substitute_with(field, &types, &BTreeMap::new(), self.self_ty.as_ref())
                    });
                    self.bind_struct_field(name, pattern.as_deref(), field_ty);
                }
            }
            return;
        }
        if let ResolvedStruct::Found(def, module, name) = self.resolve_struct(&names) {
            let _ = def;
            if let Some(layout) = self.facts.structs.get(&(module, name)).cloned() {
                let (types, consts) = self.struct_arguments(&layout, None);
                for field in fields {
                    if let coralc_ast::patterns::StructPatternFieldValue::Named { name, pattern } =
                        &field.kind.field
                    {
                        let field_ty = layout.fields.get(&name.kind.name).map(|field| {
                            substitute_with(field, &types, &consts, self.self_ty.as_ref())
                        });
                        self.bind_struct_field(name, pattern.as_deref(), field_ty);
                    }
                }
            }
        }
    }

    /// Checks a path pattern: a local enum's unit variant is a valid pattern;
    /// a variant with fields requires a tuple or struct pattern.
    fn check_variant_path_pattern(&mut self, path: &PathPattern, span: Span) {
        let Some(names) = path_pattern_names(path) else {
            return;
        };
        if names.len() < 2 {
            return;
        }
        let Some((def, variant)) = self.resolve_enum_variant(&names) else {
            return;
        };
        let unit = self
            .enum_layout(def)
            .and_then(|layout| layout.variants.get(variant))
            .is_some_and(|variant| matches!(variant.fields, VariantFieldLayout::Unit));
        if !unit {
            self.diagnostics.push(
                Diagnostic::error(messages::TY_MISMATCH_CODE, messages::TY_TYPE_MISMATCH, span)
                    .with_arg("expected", "a unit variant pattern".to_owned())
                    .with_arg(
                        "found",
                        "a variant with fields matched without subpatterns".to_owned(),
                    ),
            );
        }
    }

    /// Maps an enum's generic parameters from the scrutinee type when it names
    /// the same definition; otherwise fresh non-reporting variables.
    fn pattern_type_args(&mut self, def: LocalDefId, ty: &Ty) -> BTreeMap<String, Ty> {
        let Some(layout) = self.enum_layout(def) else {
            return BTreeMap::new();
        };
        let params: Vec<String> = layout
            .generics
            .types
            .iter()
            .map(|param| param.name.clone())
            .collect();
        if let Ty::Adt {
            def: scrutinee,
            args,
        } = self.inference.resolve(ty)
            && scrutinee == def
        {
            let mut types = BTreeMap::new();
            for (param, arg) in params.into_iter().zip(args) {
                if let GenericArgTy::Type(ty) = arg {
                    types.insert(param, ty);
                }
            }
            return types;
        }
        params
            .into_iter()
            .map(|param| (param, self.inference.fresh_general(false)))
            .collect()
    }

    /// Element type of a bounded range value such as `Range<T>`; `None` for
    /// other iterators, whose element types await the iterator protocol.
    fn range_element(&mut self, ty: &Ty) -> Option<Ty> {
        let Ty::External { path, args } = self.inference.resolve(ty) else {
            return None;
        };
        if !path.last().is_some_and(|name| name.starts_with("Range")) {
            return None;
        }
        args.into_iter().find_map(|arg| match arg {
            GenericArgTy::Type(ty) => Some(ty),
            _ => None,
        })
    }

    fn infer_block(&mut self, block: &HirBlock) -> Ty {
        self.push_scope();
        let mut tail_ty = Ty::Unit;
        let mut diverges = false;
        for statement in &block.kind.statements {
            match &statement.kind {
                HirStmtKind::Empty | HirStmtKind::InnerAttribute(_) | HirStmtKind::Item(_) => {
                    diverges = false;
                }
                HirStmtKind::Let { pattern, ty, init } => {
                    let init_ty = self.infer_expr(&init.value);
                    let tainted = self.tainted.contains(&init.value.id);
                    if init.op == LetOp::Copy {
                        self.copy_source(&init.value, &init_ty);
                    }
                    let bound = match ty {
                        Some(annotation) => {
                            let expected = self.lower_type_ann(annotation);
                            self.unify_or(&expected, &init_ty, init.value.span);
                            expected
                        }
                        None => init_ty,
                    };
                    self.bind_pattern(pattern, &bound);
                    if tainted {
                        self.mark_pattern_tainted(pattern);
                    }
                    diverges = false;
                }
                HirStmtKind::CompileAssert(condition) => {
                    let ty = self.infer_expr(condition);
                    self.unify_or(&Ty::Bool, &ty, condition.span);
                    diverges = false;
                }
                HirStmtKind::Trust { place, .. } => {
                    self.infer_place(place);
                    diverges = false;
                }
                HirStmtKind::Expr { expr, semi, .. } => {
                    let ty = self.infer_expr(expr);
                    diverges = *semi && matches!(self.inference.resolve(&ty), Ty::Never);
                }
            }
        }
        if let Some(tail) = &block.kind.tail {
            tail_ty = self.infer_expr(tail);
            self.copy_source(tail, &tail_ty);
        } else if diverges {
            tail_ty = Ty::Never;
        }
        self.pop_scope();
        tail_ty
    }

    fn infer_place(&mut self, place: &HirPlace) -> Ty {
        match &place.kind {
            HirPlaceKind::Path(path) => self.infer_path(path),
            HirPlaceKind::Field { base, field } => {
                let base_ty = self.infer_place(base);
                self.field_ty(&base_ty, &field.kind.name, field.span)
            }
            HirPlaceKind::Index { base, index } => {
                let base_ty = self.infer_place(base);
                self.infer_expr(index);
                self.index_ty(&base_ty)
            }
            HirPlaceKind::Deref(base) => {
                let base_ty = self.infer_place(base);
                self.deref_ty(&base_ty, base.span)
            }
        }
    }

    fn infer_expr(&mut self, expr: &HirExpr) -> Ty {
        let ty = self.infer_expr_inner(expr);
        if self.expression_tainted(expr) {
            self.tainted.insert(expr.id);
        }
        if self.recording {
            self.expr_types.insert(expr.id, ty.clone());
        }
        ty
    }

    /// Whether a checked expression's value derives from a thread identity.
    ///
    /// The analysis is a conservative syntactic taint: thread builtins taint
    /// their results, operands propagate taint through arithmetic, indexing
    /// and calls, and assignments update the binding's taint. Branches and
    /// loops restart per iteration, so loop-carried taint and taint returned
    /// from `#[device]` helpers are not tracked; divergence left outside the
    /// checker's precision is undefined behaviour, as the draft specifies.
    fn expression_tainted(&self, expr: &HirExpr) -> bool {
        let marked = |inner: &HirExpr| self.tainted.contains(&inner.id);
        match &expr.kind {
            HirExprKind::Literal(_) => false,
            HirExprKind::Path(path) => self.path_tainted(path),
            HirExprKind::Paren(inner) => marked(inner),
            HirExprKind::Tuple { items, .. } | HirExprKind::Array { items, .. } => {
                items.iter().any(marked)
            }
            HirExprKind::Repeat { value, count } => marked(value) || marked(count),
            HirExprKind::Struct { fields, .. } => {
                fields.iter().any(|field| match &field.kind.field {
                    HirStructExprFieldValue::Explicit { value, .. } => marked(value),
                    HirStructExprFieldValue::Shorthand(name) => self.local_taint(&name.kind.name),
                })
            }
            HirExprKind::Cast { expr: inner, .. }
            | HirExprKind::Unary { operand: inner, .. }
            | HirExprKind::Field { base: inner, .. }
            | HirExprKind::TupleField { base: inner, .. }
            | HirExprKind::Await { base: inner }
            | HirExprKind::Propagate { base: inner }
            | HirExprKind::TagCheck { expr: inner, .. } => marked(inner),
            HirExprKind::Binary { left, right, .. } => marked(left) || marked(right),
            HirExprKind::Index { base, index } => marked(base) || marked(index),
            HirExprKind::Call { callee, args } => {
                if let HirExprKind::Path(path) = &callee.kind
                    && let Some(builtin) =
                        path_names(path).and_then(|names| ThreadBuiltin::from_segments(&names))
                {
                    return builtin.thread_varying();
                }
                args.iter().any(marked)
            }
            HirExprKind::MethodCall { receiver, args, .. } => {
                marked(receiver) || args.iter().any(marked)
            }
            HirExprKind::Block(block) => block.kind.tail.as_deref().is_some_and(marked),
            HirExprKind::If { .. }
            | HirExprKind::Match { .. }
            | HirExprKind::Loop { .. }
            | HirExprKind::While { .. }
            | HirExprKind::For { .. }
            | HirExprKind::Closure { .. }
            | HirExprKind::Unsafe(_)
            | HirExprKind::TryBlock(_)
            | HirExprKind::Launch { .. }
            | HirExprKind::MacroCall { .. }
            | HirExprKind::Return(_)
            | HirExprKind::Break { .. }
            | HirExprKind::Continue { .. }
            | HirExprKind::Assign { .. }
            | HirExprKind::Range { .. } => false,
        }
    }

    /// Thread-taint of a value path: a tainted binding or an axis builtin
    /// used as a function value.
    fn path_tainted(&self, path: &ExprPath) -> bool {
        let Some(names) = path_names(path) else {
            return false;
        };
        match names.as_slice() {
            [name] => self.local_taint(name),
            _ => ThreadBuiltin::from_segments(&names).is_some_and(ThreadBuiltin::thread_varying),
        }
    }

    fn infer_expr_inner(&mut self, expr: &HirExpr) -> Ty {
        match &expr.kind {
            HirExprKind::Literal(literal) => self.literal_ty(literal, expr.id, expr.span),
            HirExprKind::Path(path) => self.infer_path(path),
            HirExprKind::Struct { path, fields } => self.infer_struct(path, fields),
            HirExprKind::Paren(inner) => self.infer_expr(inner),
            HirExprKind::Tuple { items, .. } => {
                if items.is_empty() {
                    Ty::Unit
                } else {
                    Ty::Tuple(items.iter().map(|item| self.infer_expr(item)).collect())
                }
            }
            HirExprKind::Array { items, .. } => {
                if items.is_empty() {
                    let element = self.inference.fresh_general(false);
                    return Ty::Array(Box::new(element), ConstArgTy::Literal("0".to_owned()));
                }
                let element_ty = self.infer_expr(&items[0]);
                for item in &items[1..] {
                    let ty = self.infer_expr(item);
                    self.unify_or(&element_ty, &ty, item.span);
                }
                Ty::Array(
                    Box::new(element_ty),
                    ConstArgTy::Literal(items.len().to_string()),
                )
            }
            HirExprKind::Repeat { value, count } => {
                let element = self.infer_expr(value);
                let count_ty = self.infer_expr(count);
                if !is_integer(&self.inference.resolve(&count_ty)) {
                    self.unify_or(&Ty::Uint(crate::ty::UintTy::Usize), &count_ty, count.span);
                }
                let length = match &count.kind {
                    HirExprKind::Literal(literal) => ConstArgTy::Literal(literal.kind.text.clone()),
                    _ => ConstArgTy::Error,
                };
                Ty::Array(Box::new(element), length)
            }
            HirExprKind::Block(block) => self.infer_block(block),
            HirExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let condition_ty = self.infer_expr(condition);
                self.unify_or(&Ty::Bool, &condition_ty, condition.span);
                let guarded = self.tainted.contains(&condition.id);
                if guarded {
                    self.divergence += 1;
                }
                let then_ty = self.infer_block(then_branch);
                let ty = match else_branch {
                    Some(branch) => {
                        let else_ty = match &branch.kind {
                            HirElseBranchKind::If(inner) => self.infer_expr(inner),
                            HirElseBranchKind::Block(block) => self.infer_block(block),
                        };
                        self.unify_or(&then_ty, &else_ty, branch.span);
                        then_ty
                    }
                    None => {
                        self.unify_or(&Ty::Unit, &then_ty, then_branch.span);
                        Ty::Unit
                    }
                };
                if guarded {
                    self.divergence -= 1;
                }
                ty
            }
            HirExprKind::Match { scrutinee, arms } => {
                let scrutinee_ty = self.infer_expr(scrutinee);
                let guarded = self.tainted.contains(&scrutinee.id);
                if guarded {
                    self.divergence += 1;
                }
                let mut result: Option<Ty> = None;
                for arm in arms {
                    self.push_scope();
                    self.bind_pattern(&arm.kind.pattern, &scrutinee_ty);
                    if guarded {
                        self.mark_pattern_tainted(&arm.kind.pattern);
                    }
                    if let Some(guard) = &arm.kind.guard {
                        let guard_ty = self.infer_expr(guard);
                        self.unify_or(&Ty::Bool, &guard_ty, guard.span);
                    }
                    let arm_ty = self.infer_expr(&arm.kind.body);
                    if !matches!(self.inference.resolve(&arm_ty), Ty::Never) {
                        match &result {
                            Some(previous) => {
                                self.unify_or(previous, &arm_ty, arm.kind.body.span);
                            }
                            None => result = Some(arm_ty),
                        }
                    }
                    self.pop_scope();
                }
                if guarded {
                    self.divergence -= 1;
                }
                result.unwrap_or(Ty::Never)
            }
            HirExprKind::Loop { label, body } => {
                let ty = self.inference.fresh_general(false);
                self.loops.push(LoopContext {
                    label: label.as_ref().map(|label| label.kind.name.clone()),
                    ty: ty.clone(),
                    has_value: false,
                });
                let body_ty = self.infer_block(body);
                self.unify_or(&Ty::Unit, &body_ty, body.span);
                let context = self.loops.pop().expect("loop stack is non-empty");
                if context.has_value {
                    context.ty
                } else {
                    Ty::Never
                }
            }
            HirExprKind::While {
                label,
                condition,
                body,
            } => {
                // The context is pushed before the condition so `break` and
                // `continue` are legal inside it, as with Rust `while`.
                self.loops.push(LoopContext {
                    label: label.as_ref().map(|label| label.kind.name.clone()),
                    ty: Ty::Unit,
                    has_value: false,
                });
                let condition_ty = self.infer_expr(condition);
                self.unify_or(&Ty::Bool, &condition_ty, condition.span);
                let guarded = self.tainted.contains(&condition.id);
                if guarded {
                    self.divergence += 1;
                }
                let body_ty = self.infer_block(body);
                self.unify_or(&Ty::Unit, &body_ty, body.span);
                if guarded {
                    self.divergence -= 1;
                }
                self.loops.pop();
                Ty::Unit
            }
            HirExprKind::For {
                label,
                pattern,
                iterator,
                body,
            } => {
                let iterator_ty = self.infer_expr(iterator);
                let guarded = self.tainted.contains(&iterator.id);
                if guarded {
                    self.divergence += 1;
                }
                self.loops.push(LoopContext {
                    label: label.as_ref().map(|label| label.kind.name.clone()),
                    ty: Ty::Unit,
                    has_value: false,
                });
                self.push_scope();
                let element = self.range_element(&iterator_ty).unwrap_or(Ty::Error);
                self.bind_pattern(pattern, &element);
                if guarded {
                    self.mark_pattern_tainted(pattern);
                }
                let body_ty = self.infer_block(body);
                self.unify_or(&Ty::Unit, &body_ty, body.span);
                self.pop_scope();
                self.loops.pop();
                if guarded {
                    self.divergence -= 1;
                }
                Ty::Unit
            }
            HirExprKind::Closure { params, body, .. } => {
                self.push_scope();
                let mut param_tys = Vec::new();
                for param in params {
                    param_tys.push(self.closure_param(param));
                }
                // A plain closure is never an async context; `async`
                // closures are outside the current surface.
                let was_async = self.in_async;
                self.in_async = false;
                let ret = match body {
                    HirClosureBody::Expr(expr) => self.infer_expr(expr),
                    HirClosureBody::Block { ret, block } => {
                        let declared = self.lower_type_ann(ret);
                        let block_ty = self.infer_block(block);
                        self.unify_or(&declared, &block_ty, block.span);
                        declared
                    }
                };
                self.in_async = was_async;
                self.pop_scope();
                Ty::Fn {
                    params: param_tys,
                    ret: Box::new(ret),
                }
            }
            HirExprKind::Unsafe(block) => {
                self.unsafe_depth += 1;
                let ty = self.infer_block(block);
                self.unsafe_depth -= 1;
                ty
            }
            HirExprKind::TryBlock(block) => {
                let block_ty = self.infer_block(block);
                let resolved = self.inference.resolve(&block_ty);
                match &resolved {
                    Ty::External { .. } => block_ty,
                    _ => Ty::Error,
                }
            }
            HirExprKind::Launch {
                grid, block, args, ..
            } => {
                self.infer_expr(grid);
                self.infer_expr(block);
                for arg in args {
                    self.infer_expr(arg);
                }
                Ty::Error
            }
            HirExprKind::MacroCall { name, tree } => {
                if is_asm_macro(name) {
                    self.check_asm(tree, expr.span);
                }
                Ty::Error
            }
            HirExprKind::Return(value) => {
                match value {
                    Some(value) => {
                        let ty = self.infer_expr(value);
                        let ret = self.ret_ty.clone();
                        self.unify_or(&ret, &ty, value.span);
                        self.copy_source(value, &ty);
                    }
                    None => {
                        let ret = self.ret_ty.clone();
                        self.unify_or(&ret, &Ty::Unit, expr.span);
                    }
                }
                Ty::Never
            }
            HirExprKind::Break { label, value } => {
                let value_ty = value.as_ref().map(|value| self.infer_expr(value));
                self.break_value(
                    label.as_ref().map(|label| label.kind.name.as_str()),
                    value_ty,
                    expr.span,
                );
                Ty::Never
            }
            HirExprKind::Continue { .. } => Ty::Never,
            HirExprKind::Unary { op, operand } => self.infer_unary(*op, operand),
            HirExprKind::Binary { op, left, right } => {
                self.infer_binary(*op, left, right, expr.span)
            }
            HirExprKind::Cast { expr: inner, ty } => {
                let source = self.infer_expr(inner);
                let target = self.lower_type(ty);
                if !cast_allowed(
                    &self.inference.resolve(&source),
                    &self.inference.resolve(&target),
                ) {
                    self.unify_or(&target, &source, inner.span);
                }
                target
            }
            HirExprKind::Assign { op, left, right } => {
                let left_ty = self.infer_expr(left);
                let right_ty = self.infer_expr(right);
                self.unify_or(&left_ty, &right_ty, right.span);
                let tainted = self.tainted.contains(&right.id)
                    || (*op != AssignOpKind::Assign && self.tainted.contains(&left.id));
                self.assign_taint(left, tainted);
                if *op == AssignOpKind::Assign {
                    self.check_assign_space(left);
                    self.copy_source(right, &right_ty);
                }
                Ty::Unit
            }
            HirExprKind::Range {
                start,
                end,
                inclusive,
            } => {
                let mut element = None;
                if let Some(start) = start {
                    element = Some(self.infer_expr(start));
                }
                if let Some(end) = end {
                    let end_ty = self.infer_expr(end);
                    match &element {
                        Some(previous) => self.unify_or(previous, &end_ty, end.span),
                        None => element = Some(end_ty),
                    }
                }
                let name = match (start.is_some(), end.is_some(), inclusive) {
                    (true, true, false) => "Range",
                    (true, true, true) => "RangeInclusive",
                    (false, true, false) => "RangeTo",
                    (false, true, true) => "RangeToInclusive",
                    (true, false, _) => "RangeFrom",
                    (false, false, _) => "RangeFull",
                };
                let args = element.map_or_else(Vec::new, |ty| vec![GenericArgTy::Type(ty)]);
                Ty::External {
                    path: vec![name.to_owned()],
                    args,
                }
            }
            HirExprKind::Field { base, field } => {
                let base_ty = self.infer_expr(base);
                self.field_ty(&base_ty, &field.kind.name, field.span)
            }
            HirExprKind::TupleField { base, index } => {
                let base_ty = self.infer_expr(base);
                self.tuple_field_ty(&base_ty, &index.kind.text, expr.span)
            }
            HirExprKind::Index { base, index } => {
                let base_ty = self.infer_expr(base);
                self.infer_expr(index);
                self.check_index_space(&base_ty, expr.span);
                self.index_ty(&base_ty)
            }
            HirExprKind::Call { callee, args } => self.infer_call(callee, args, expr.span),
            HirExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let receiver_ty = self.infer_expr(receiver);
                for arg in args {
                    self.infer_expr(arg);
                }
                if method.kind.name == "len" && device_slice_len(&receiver_ty) {
                    Ty::Uint(crate::ty::UintTy::U32)
                } else if method.kind.name == "is_finite" && matches!(receiver_ty, Ty::Float(_)) {
                    Ty::Bool
                } else {
                    Ty::Error
                }
            }
            HirExprKind::Await { base } => {
                if !self.in_async {
                    self.diagnostics.push(Diagnostic::error(
                        messages::TY_AWAIT_CODE,
                        messages::TY_AWAIT_OUTSIDE_ASYNC,
                        expr.span,
                    ));
                }
                // The skeleton types a suspension point as the awaited
                // callable's declared output; future wrapping is deferred.
                self.infer_expr(base)
            }
            HirExprKind::Propagate { base } => {
                let base_ty = self.infer_expr(base);
                self.propagate(&base_ty, expr.span)
            }
            HirExprKind::TagCheck { expr: inner, .. } => self.infer_expr(inner),
        }
    }

    fn closure_param(&mut self, param: &ClosureParam) -> Ty {
        let ty = match &param.kind.ty {
            Some(ty) => self.lower_type_ann(ty),
            None => self.inference.fresh_general(false),
        };
        self.bind_pattern(&param.kind.pattern, &ty);
        ty
    }

    fn literal_ty(&mut self, literal: &Literal, id: HirId, span: Span) -> Ty {
        let Some(lexical) = &literal.kind.lexical else {
            return match literal.kind.text.as_str() {
                "true" | "false" => Ty::Bool,
                _ => Ty::Error,
            };
        };
        match lexical {
            LexicalKind::Int { radix, suffix } => {
                let ty = match suffix {
                    Some(suffix) => int_suffix_ty(suffix.as_str()).unwrap_or(Ty::Error),
                    None => self.inference.fresh_int(),
                };
                let magnitude = int_literal_magnitude(&literal.kind.text, *radix, *suffix);
                self.int_literals.push(IntLiteral {
                    id,
                    span,
                    magnitude,
                    negative: false,
                    ty: ty.clone(),
                });
                ty
            }
            LexicalKind::Float { suffix } => match suffix {
                None => self.inference.fresh_float(),
                Some(FloatSuffix::Bf16) => Ty::External {
                    path: vec!["bf16".to_owned()],
                    args: Vec::new(),
                },
                Some(suffix) => float_suffix_ty(suffix.as_str()).unwrap_or(Ty::Error),
            },
            LexicalKind::Imaginary { is_float, suffix } => {
                let _ = is_float;
                let explicit = suffix.is_some();
                let component = match suffix {
                    Some(ImaginarySuffix::Integer(int)) => {
                        int_suffix_ty(int.as_str()).unwrap_or(Ty::Error)
                    }
                    Some(ImaginarySuffix::Float(float)) => match float {
                        FloatSuffix::Bf16 => Ty::External {
                            path: vec!["bf16".to_owned()],
                            args: Vec::new(),
                        },
                        other => float_suffix_ty(other.as_str()).unwrap_or(Ty::Error),
                    },
                    None => self.inference.fresh_float(),
                };
                if explicit {
                    self.check_float_format(&component, span);
                }
                Ty::External {
                    path: vec!["Complex".to_owned()],
                    args: vec![GenericArgTy::Type(component)],
                }
            }
            LexicalKind::Char => Ty::Char,
            LexicalKind::Byte => Ty::Uint(crate::ty::UintTy::U8),
            LexicalKind::String | LexicalKind::RawString => Ty::Ref {
                region: Region::Static,
                mutable: false,
                inner: Box::new(Ty::Str),
            },
            LexicalKind::ByteString => Ty::Ref {
                region: Region::Static,
                mutable: false,
                inner: Box::new(Ty::Slice(Box::new(Ty::Uint(crate::ty::UintTy::U8)))),
            },
        }
    }

    fn complex_literal(&mut self, left: &Literal, right: &Literal, span: Span) -> Ty {
        let left_suffix = numeric_literal_ty(left);
        let right_suffix = imaginary_literal_component(right);
        let (component, explicit) = match (left_suffix, right_suffix) {
            (Some(left), Some(right)) if left != right => {
                let left_name = render(&left, self.table);
                let right_name = render(&right, self.table);
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_COMPLEX_CODE,
                        messages::TY_COMPLEX_SUFFIX_CONFLICT,
                        span,
                    )
                    .with_arg("left", left_name)
                    .with_arg("right", right_name),
                );
                (left, false)
            }
            (Some(left), _) => (left, true),
            (_, Some(right)) => (right, true),
            _ => (self.inference.fresh_float(), false),
        };
        if explicit {
            self.check_float_format(&component, span);
        }
        Ty::External {
            path: vec!["Complex".to_owned()],
            args: vec![GenericArgTy::Type(component)],
        }
    }

    /// Reports E-TY-004 when a complex component is not `f32`/`f64`.
    fn check_float_format(&mut self, component: &Ty, span: Span) {
        let resolved = self.inference.resolve(component);
        if matches!(
            resolved,
            Ty::Float(FloatTy::F32 | FloatTy::F64) | Ty::Infer(_) | Ty::Error
        ) {
            return;
        }
        let found = render(&resolved, self.table);
        self.diagnostics.push(
            Diagnostic::error(
                messages::TY_OBLIGATION_CODE,
                messages::TY_TRAIT_OBLIGATION,
                span,
            )
            .with_arg("trait", "FloatFormat")
            .with_arg("ty", found),
        );
    }

    /// Returns whether `value` denotes a place whose root is a local variable;
    /// `=` and by-value arguments deep-copy such places (R1/R3/R4).
    fn place_rooted_local(&self, value: &HirExpr) -> bool {
        match &value.kind {
            HirExprKind::Path(path) => {
                let ExprPathKind::Plain { segments, .. } = &path.kind else {
                    return false;
                };
                let [segment] = segments.as_slice() else {
                    return false;
                };
                let PathIdentKind::Ident(name) = &segment.kind.ident.kind else {
                    return false;
                };
                self.lookup_local(name).is_some()
            }
            HirExprKind::Paren(inner) => self.place_rooted_local(inner),
            HirExprKind::Field { base, .. }
            | HirExprKind::TupleField { base, .. }
            | HirExprKind::Index { base, .. } => self.place_rooted_local(base),
            HirExprKind::Unary { op, operand } => {
                matches!(op, UnaryOpKind::Deref) && self.place_rooted_local(operand)
            }
            _ => false,
        }
    }

    fn copy_source(&mut self, value: &HirExpr, ty: &Ty) {
        if !self.place_rooted_local(value) {
            return;
        }
        let typed = self.inference.resolve(ty);
        if self.copy_allowed(&typed, &mut Vec::new()) {
            return;
        }
        self.diagnostics.push(
            Diagnostic::error(
                messages::TY_COPY_CODE,
                messages::TY_COPY_REQUIRED,
                value.span,
            )
            .with_arg("ty", render(&typed, self.table)),
        );
    }

    /// Returns whether a deep copy of `ty` is allowed by a `Copy` or `Clone`
    /// implementation; only local structs are inspected structurally.
    fn copy_allowed(&self, ty: &Ty, stack: &mut Vec<LocalDefId>) -> bool {
        match ty {
            // Builtin containers are treated as having a `Clone` implementation.
            Ty::String | Ty::Vec(_) => true,
            _ => self.structurally_copy(ty, stack),
        }
    }

    /// Returns whether `ty` moves by bitwise copy: no drop glue and no pointer
    /// into owned storage. This drives the MIR copy classification, so types
    /// with a `Clone` implementation but owned contents must not qualify.
    fn bitwise_copy(&self, ty: &Ty, stack: &mut Vec<LocalDefId>) -> bool {
        match ty {
            Ty::Unit
            | Ty::Never
            | Ty::Bool
            | Ty::Char
            | Ty::Int(_)
            | Ty::Uint(_)
            | Ty::Float(_)
            | Ty::Ref { .. }
            | Ty::Ptr { .. }
            | Ty::Fn { .. } => true,
            Ty::Array(inner, _) => self.bitwise_copy(inner, stack),
            Ty::Tuple(items) => items.iter().all(|item| self.bitwise_copy(item, stack)),
            Ty::Adt { def, args } => self.adt_bitwise_copy(*def, args, stack),
            Ty::Str | Ty::String | Ty::Vec(_) | Ty::Slice(_) | Ty::Dyn(_) | Ty::ImplTrait(_) => {
                false
            }
            Ty::SelfType
            | Ty::Param { .. }
            | Ty::External { .. }
            | Ty::Projection { .. }
            | Ty::Infer(_)
            | Ty::Error => false,
        }
    }

    fn adt_bitwise_copy(
        &self,
        def: LocalDefId,
        args: &[GenericArgTy],
        stack: &mut Vec<LocalDefId>,
    ) -> bool {
        if stack.contains(&def) {
            return false;
        }
        let Some((module, name)) = self.facts.def_modules.get(&def) else {
            return false;
        };
        let Some(layout) = self.facts.structs.get(&(module.clone(), name.clone())) else {
            return false;
        };
        let mut types = BTreeMap::new();
        for (index, param) in layout.generics.types.iter().enumerate() {
            let ty = args.get(index).map_or(Ty::Error, |arg| match arg {
                GenericArgTy::Type(ty) => ty.clone(),
                _ => Ty::Error,
            });
            types.insert(param.name.clone(), ty);
        }
        stack.push(def);
        let mut copied = true;
        for field in layout.fields.values().chain(layout.tuple.iter()) {
            let field = substitute_with(field, &types, &BTreeMap::new(), self.self_ty.as_ref());
            if !self.bitwise_copy(&field, stack) {
                copied = false;
                break;
            }
        }
        stack.pop();
        copied
    }

    /// Returns whether every component of `ty` is itself `Copy`; a struct is
    /// `Copy` only when its fields are, independent of any `Clone` impl.
    fn structurally_copy(&self, ty: &Ty, stack: &mut Vec<LocalDefId>) -> bool {
        match ty {
            Ty::Unit
            | Ty::Never
            | Ty::Bool
            | Ty::Char
            | Ty::Int(_)
            | Ty::Uint(_)
            | Ty::Float(_)
            | Ty::Ref { .. }
            | Ty::Ptr { .. }
            | Ty::Fn { .. } => true,
            Ty::Array(inner, _) => self.structurally_copy(inner, stack),
            Ty::Tuple(items) => items.iter().all(|item| self.structurally_copy(item, stack)),
            Ty::Adt { def, args } => self.adt_copy_allowed(*def, args, stack),
            Ty::Str | Ty::String | Ty::Vec(_) | Ty::Slice(_) | Ty::Dyn(_) | Ty::ImplTrait(_) => {
                false
            }
            Ty::SelfType
            | Ty::Param { .. }
            | Ty::External { .. }
            | Ty::Projection { .. }
            | Ty::Infer(_)
            | Ty::Error => true,
        }
    }

    fn adt_copy_allowed(
        &self,
        def: LocalDefId,
        args: &[GenericArgTy],
        stack: &mut Vec<LocalDefId>,
    ) -> bool {
        if self.facts.clone_like.contains(&def)
            || stack.contains(&def)
            || self.clone_impl(def, args)
        {
            return true;
        }
        let Some((module, name)) = self.facts.def_modules.get(&def) else {
            return true;
        };
        let key = (module.clone(), name.clone());
        if let Some(layout) = self.facts.structs.get(&key) {
            let types = type_map(&layout.generics, args);
            stack.push(def);
            let mut allowed = true;
            for field in layout.fields.values().chain(layout.tuple.iter()) {
                let field = substitute_with(field, &types, &BTreeMap::new(), self.self_ty.as_ref());
                if !self.structurally_copy(&field, stack) {
                    allowed = false;
                    break;
                }
            }
            stack.pop();
            return allowed;
        }
        let Some(layout) = self.facts.enums.get(&key) else {
            return true;
        };
        let types = type_map(&layout.generics, args);
        stack.push(def);
        let mut allowed = true;
        'variants: for variant in &layout.variants {
            let fields: Vec<&Ty> = match &variant.fields {
                VariantFieldLayout::Unit => Vec::new(),
                VariantFieldLayout::Tuple(fields) => fields.iter().collect(),
                VariantFieldLayout::Named(fields) => fields.values().collect(),
            };
            for field in fields {
                let field = substitute_with(field, &types, &BTreeMap::new(), self.self_ty.as_ref());
                if !self.structurally_copy(&field, stack) {
                    allowed = false;
                    break 'variants;
                }
            }
        }
        stack.pop();
        allowed
    }

    fn clone_impl(&self, def: LocalDefId, args: &[GenericArgTy]) -> bool {
        let shape = trait_env::to_shape(&Ty::Adt {
            def,
            args: args.to_vec(),
        });
        self.facts
            .traits
            .env
            .traits
            .iter()
            .any(|(trait_id, definition)| {
                matches!(definition.name.as_str(), "Clone" | "Copy")
                    && self
                        .facts
                        .traits
                        .env
                        .obligation_holds(*trait_id, &shape, &[])
            })
    }

    fn space_of(&self, ty: &Ty) -> Option<Space> {
        let ty = self.inference.resolve(ty);
        match ty {
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => self.space_of(&inner),
            Ty::External { path, .. } => Space::path(&path),
            _ => None,
        }
    }

    fn report_device_space(&mut self, span: Span, detail: &str) {
        self.diagnostics.push(
            Diagnostic::error(
                messages::TY_DEVICE_SPACE_CODE,
                messages::TY_DEVICE_SPACE,
                span,
            )
            .with_arg("detail", detail.to_owned()),
        );
    }

    fn report_device_builtin(&mut self, span: Span, detail: impl Into<String>) {
        self.diagnostics.push(
            Diagnostic::error(
                messages::TY_DEVICE_BUILTIN_CODE,
                messages::TY_DEVICE_BUILTIN,
                span,
            )
            .with_arg("detail", detail.into()),
        );
    }

    /// Propagates thread-taint to the binding a plain-name assignment writes.
    fn assign_taint(&mut self, left: &HirExpr, tainted: bool) {
        let HirExprKind::Path(path) = &left.kind else {
            return;
        };
        let Some(names) = path_names(path) else {
            return;
        };
        if let [name] = names.as_slice() {
            self.set_local_taint(name, tainted);
        }
    }

    fn check_index_space(&mut self, base_ty: &Ty, span: Span) {
        let Some(space) = self.space_of(base_ty) else {
            return;
        };
        if self.device.is_some() {
            return;
        }
        let detail = match space {
            Space::Global => "host code cannot dereference a device slice",
            Space::Shared => "host code cannot dereference workgroup-shared memory",
            Space::Constant => "host code cannot dereference constant memory",
            Space::Buffer => "host code cannot dereference a device buffer directly",
        };
        self.report_device_space(span, detail);
    }

    fn check_assign_space(&mut self, left: &HirExpr) {
        if self.device.is_none() {
            return;
        }
        let HirExprKind::Index { base, .. } = &left.kind else {
            return;
        };
        let Some(ty) = self.expr_types.get(&base.id).cloned() else {
            return;
        };
        if self.space_of(&ty) == Some(Space::Constant) {
            self.report_device_space(left.span, "device code cannot write constant memory");
        }
    }

    fn gpu_shared(&mut self, args: &[HirExpr], generics: Option<&GenericArgs>, span: Span) -> Ty {
        if self.device.is_none() {
            self.report_device_space(span, "`gpu::shared` may only be used in device code");
        }
        self.check_args(&[], args, span);
        let element = self
            .explicit_type_args(generics)
            .into_iter()
            .next()
            .unwrap_or_else(|| self.inference.fresh_general(false));
        Ty::Ref {
            region: Region::Elided,
            mutable: false,
            inner: Box::new(Ty::External {
                path: vec!["gpu".to_owned(), "Shared".to_owned()],
                args: vec![GenericArgTy::Type(element)],
            }),
        }
    }

    /// Checks a `thread::*` execution-model builtin call (draft §10.1).
    ///
    /// Builtins exist only in device code. Axis builtins take one integer
    /// literal `0..=2`; `thread::fence` takes a `Scope::` and an `Order::`
    /// path. Barriers and workgroup-scoped fences are workgroup-uniform
    /// operations (draft §10.4): they must not sit in control flow guarded
    /// by a thread-dependent condition, where they would diverge across the
    /// workgroup. `Device`/`System` fences have no such requirement.
    fn thread_builtin(&mut self, builtin: ThreadBuiltin, args: &[HirExpr], span: Span) -> Ty {
        if self.device.is_none() {
            self.report_device_builtin(
                span,
                format!(
                    "`thread::{}` may only be used in device code",
                    builtin.name()
                ),
            );
            self.value_args(args);
            return builtin_result(builtin);
        }
        if builtin.takes_axis() {
            self.axis_builtin(builtin, args, span);
        } else if matches!(builtin, ThreadBuiltin::Fence) {
            self.fence_builtin(args, span);
        } else {
            self.check_args(&[], args, span);
            self.check_barrier_uniformity(builtin, span);
        }
        builtin_result(builtin)
    }

    /// Infers arguments that carry values, skipping immediate paths (such as
    /// fence scopes) the builtin grammar consumes syntactically.
    fn value_args(&mut self, args: &[HirExpr]) {
        for arg in args {
            if !matches!(arg.kind, HirExprKind::Path(_)) {
                self.infer_expr(arg);
            }
        }
    }

    /// Checks one axis builtin: exactly one integer literal in `0..=2`.
    fn axis_builtin(&mut self, builtin: ThreadBuiltin, args: &[HirExpr], span: Span) {
        if args.len() != 1 {
            self.check_args(&[Ty::Uint(crate::ty::UintTy::U32)], args, span);
            return;
        }
        let arg = &args[0];
        self.infer_expr(arg);
        let axis = match &arg.kind {
            HirExprKind::Literal(literal) => literal
                .kind
                .text
                .trim_end_matches(|c: char| c.is_ascii_alphabetic())
                .parse::<u32>()
                .ok(),
            _ => None,
        };
        if !matches!(axis, Some(0..=2)) {
            self.report_device_builtin(
                arg.span,
                format!(
                    "`thread::{}` takes one integer literal axis in `0..=2`",
                    builtin.name()
                ),
            );
        }
    }

    /// Checks `thread::fence(scope, order)`.
    fn fence_builtin(&mut self, args: &[HirExpr], span: Span) {
        if args.len() != 2 {
            self.value_args(args);
            self.diagnostics.push(
                Diagnostic::error(messages::TY_MISMATCH_CODE, messages::TY_TYPE_MISMATCH, span)
                    .with_arg("expected", "2 argument(s)".to_owned())
                    .with_arg("found", format!("{} argument(s)", args.len())),
            );
            return;
        }
        let scope = self.fence_argument(&args[0], "Scope", FENCE_SCOPES);
        self.fence_argument(&args[1], "Order", FENCE_ORDERS);
        if scope.as_deref() == Some("Workgroup") {
            self.check_barrier_uniformity(ThreadBuiltin::Fence, span);
        }
    }

    /// Checks one fence argument against `prefix::<accepted>` and returns
    /// the accepted name on success.
    fn fence_argument(&mut self, arg: &HirExpr, prefix: &str, accepted: &[&str]) -> Option<String> {
        let found = match &arg.kind {
            HirExprKind::Path(path) => {
                if let Some(names) = path_names(path)
                    && let [head, name] = names.as_slice()
                    && head == prefix
                    && accepted.contains(&name.as_str())
                {
                    return Some(name.clone());
                }
                path_text(path)
                    .map(|text| format!("`{text}`"))
                    .unwrap_or_else(|| "an unqualified path".to_owned())
            }
            _ => {
                self.infer_expr(arg);
                "a non-path expression".to_owned()
            }
        };
        let expected = accepted
            .iter()
            .map(|name| format!("`{prefix}::{name}`"))
            .collect::<Vec<_>>()
            .join(", ");
        self.report_device_builtin(
            arg.span,
            format!("`thread::fence` expects {expected}; found {found}"),
        );
        None
    }

    /// Reports a workgroup-uniform operation that executes under a
    /// thread-dependent condition.
    fn check_barrier_uniformity(&mut self, builtin: ThreadBuiltin, span: Span) {
        if self.divergence == 0 {
            return;
        }
        self.report_device_builtin(
            span,
            format!(
                "`thread::{}` may diverge across the workgroup: it is guarded by a \
                 thread-dependent condition",
                builtin.name()
            ),
        );
    }

    fn infer_path(&mut self, path: &ExprPath) -> Ty {
        let (resolved, generics) = self.resolve_value(path);
        match resolved {
            Resolved::Local(ty) => ty,
            Resolved::Constant(ty) => ty,
            Resolved::Static(ty) => {
                if self.in_init {
                    let name = path_text(path).unwrap_or_else(|| "<static>".to_owned());
                    self.diagnostics.push(
                        Diagnostic::error(
                            messages::TY_CONST_CODE,
                            messages::TY_INITIALIZER_NOT_CONSTANT,
                            path.span,
                        )
                        .with_arg("name", name),
                    );
                }
                ty
            }
            Resolved::Function(index) => {
                let signature = self.facts.signatures[index].clone();
                let instantiated = self.instantiate(&signature, generics.as_ref());
                Ty::Fn {
                    params: instantiated.params,
                    ret: Box::new(instantiated.ret),
                }
            }
            Resolved::Struct(def) => {
                let args = self
                    .explicit_type_args(generics.as_ref())
                    .into_iter()
                    .map(GenericArgTy::Type)
                    .collect();
                Ty::Adt { def, args }
            }
            Resolved::Variant(variant) => self.variant_value(variant),
            Resolved::EnumVariant { def, variant } => {
                let unit = self
                    .enum_layout(def)
                    .and_then(|layout| layout.variants.get(variant))
                    .is_some_and(|variant| matches!(variant.fields, VariantFieldLayout::Unit));
                if !unit {
                    self.diagnostics.push(
                        Diagnostic::error(
                            messages::TY_MISMATCH_CODE,
                            messages::TY_TYPE_MISMATCH,
                            path.span,
                        )
                        .with_arg("expected", "a variant with fields".to_owned())
                        .with_arg(
                            "found",
                            "a unit variant used without construction".to_owned(),
                        ),
                    );
                }
                let (ty, _) = self.enum_instance(def, generics.as_ref());
                ty
            }
            Resolved::SelfType => self.self_ty.clone().unwrap_or(Ty::SelfType),
            Resolved::External => Ty::Error,
            Resolved::Missing => {
                let name = path_text(path).unwrap_or_else(|| "<?>".to_owned());
                self.diagnostics.push(
                    Diagnostic::error(messages::TY_CODE, messages::TY_UNKNOWN_VALUE, path.span)
                        .with_arg("name", name),
                );
                Ty::Error
            }
        }
    }

    fn variant_value(&mut self, variant: VariantCtor) -> Ty {
        match variant {
            VariantCtor::None => Ty::External {
                path: vec!["Option".to_owned()],
                args: Vec::new(),
            },
            VariantCtor::Some => {
                let inner = self.inference.fresh_general(false);
                Ty::Fn {
                    params: vec![inner.clone()],
                    ret: Box::new(Ty::External {
                        path: vec!["Option".to_owned()],
                        args: vec![GenericArgTy::Type(inner)],
                    }),
                }
            }
            VariantCtor::Ok => {
                let ok = self.inference.fresh_general(false);
                let err = self.inference.fresh_general(false);
                Ty::Fn {
                    params: vec![ok.clone()],
                    ret: Box::new(Ty::External {
                        path: vec!["Result".to_owned()],
                        args: vec![GenericArgTy::Type(ok), GenericArgTy::Type(err)],
                    }),
                }
            }
            VariantCtor::Err => {
                let ok = self.inference.fresh_general(false);
                let err = self.inference.fresh_general(false);
                Ty::Fn {
                    params: vec![err.clone()],
                    ret: Box::new(Ty::External {
                        path: vec!["Result".to_owned()],
                        args: vec![GenericArgTy::Type(ok), GenericArgTy::Type(err)],
                    }),
                }
            }
        }
    }

    fn infer_struct(
        &mut self,
        path: &ExprPath,
        fields: &[coralc_hir::hir::HirStructExprField],
    ) -> Ty {
        let names = path_names(path);
        let Some(names) = names else {
            return Ty::Error;
        };
        let generics = last_generics(path);
        let target = self.resolve_struct(names.as_slice());
        let ResolvedStruct::Found(def, module_path, name) = target else {
            if let Some((def, variant)) = self.resolve_enum_variant(&names) {
                return self.infer_enum_variant_literal(def, variant, generics, fields, path);
            }
            if matches!(target, ResolvedStruct::Missing) {
                let name = names.join("::");
                self.diagnostics.push(
                    Diagnostic::error(messages::TY_CODE, messages::TY_UNKNOWN_TYPE, path.span)
                        .with_arg("name", name),
                );
            }
            for field in fields {
                self.infer_struct_field_value(field, None);
            }
            return Ty::Error;
        };
        let key = (module_path, name);
        let Some(layout) = self.facts.structs.get(&key).cloned() else {
            for field in fields {
                self.infer_struct_field_value(field, None);
            }
            return Ty::Error;
        };
        let (types, consts) = self.struct_arguments(&layout, generics);
        let mut seen = Vec::new();
        for field in fields {
            let field_name = match &field.kind.field {
                HirStructExprFieldValue::Shorthand(ident) => ident.kind.name.clone(),
                HirStructExprFieldValue::Explicit { name, .. } => name.kind.name.clone(),
            };
            let expected = layout
                .fields
                .get(&field_name)
                .map(|ty| substitute_with(ty, &types, &consts, self.self_ty.as_ref()));
            if expected.is_none() {
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_MISMATCH_CODE,
                        messages::TY_UNKNOWN_FIELD,
                        field.span,
                    )
                    .with_arg("name", field_name.clone()),
                );
            }
            seen.push(field_name);
            self.infer_struct_field_value(field, expected.as_ref());
        }
        for name in layout.fields.keys() {
            if !seen.contains(name) {
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_MISMATCH_CODE,
                        messages::TY_MISSING_FIELD,
                        path.span,
                    )
                    .with_arg("name", name.clone()),
                );
            }
        }
        let args = layout
            .generics
            .types
            .iter()
            .map(|param| GenericArgTy::Type(types.get(&param.name).cloned().unwrap_or(Ty::Error)))
            .collect::<Vec<_>>();
        Ty::Adt { def, args }
    }

    fn infer_enum_variant_literal(
        &mut self,
        def: LocalDefId,
        variant: usize,
        generics: Option<&GenericArgs>,
        fields: &[coralc_hir::hir::HirStructExprField],
        path: &ExprPath,
    ) -> Ty {
        let (ty, types) = self.enum_instance(def, generics);
        let named = self
            .enum_layout(def)
            .and_then(|layout| layout.variants.get(variant))
            .map(|variant| variant.fields.clone());
        let Some(VariantFieldLayout::Named(field_tys)) = named else {
            self.diagnostics.push(
                Diagnostic::error(
                    messages::TY_MISMATCH_CODE,
                    messages::TY_TYPE_MISMATCH,
                    path.span,
                )
                .with_arg(
                    "expected",
                    "a struct variant constructed by braces".to_owned(),
                )
                .with_arg("found", "a variant without named fields".to_owned()),
            );
            for field in fields {
                self.infer_struct_field_value(field, None);
            }
            return ty;
        };
        let mut seen = Vec::new();
        for field in fields {
            let field_name = match &field.kind.field {
                HirStructExprFieldValue::Shorthand(ident) => ident.kind.name.clone(),
                HirStructExprFieldValue::Explicit { name, .. } => name.kind.name.clone(),
            };
            let expected = field_tys
                .get(&field_name)
                .map(|ty| substitute_with(ty, &types, &BTreeMap::new(), self.self_ty.as_ref()));
            if expected.is_none() {
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_MISMATCH_CODE,
                        messages::TY_UNKNOWN_FIELD,
                        field.span,
                    )
                    .with_arg("name", field_name.clone()),
                );
            }
            seen.push(field_name);
            self.infer_struct_field_value(field, expected.as_ref());
        }
        for name in field_tys.keys() {
            if !seen.contains(name) {
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_MISMATCH_CODE,
                        messages::TY_MISSING_FIELD,
                        path.span,
                    )
                    .with_arg("name", name.clone()),
                );
            }
        }
        ty
    }

    fn infer_struct_field_value(
        &mut self,
        field: &coralc_hir::hir::HirStructExprField,
        expected: Option<&Ty>,
    ) -> Ty {
        match &field.kind.field {
            HirStructExprFieldValue::Explicit { value, .. } => {
                let ty = self.infer_expr(value);
                if let Some(expected) = expected {
                    self.unify_or(expected, &ty, value.span);
                }
                ty
            }
            HirStructExprFieldValue::Shorthand(ident) => {
                match self.lookup_local(&ident.kind.name) {
                    Some(ty) => {
                        if let Some(expected) = expected {
                            self.unify_or(expected, &ty, ident.span);
                        }
                        ty
                    }
                    None => {
                        self.diagnostics.push(
                            Diagnostic::error(
                                messages::TY_CODE,
                                messages::TY_UNKNOWN_VALUE,
                                ident.span,
                            )
                            .with_arg("name", ident.kind.name.clone()),
                        );
                        Ty::Error
                    }
                }
            }
        }
    }

    fn struct_arguments(
        &mut self,
        layout: &StructLayout,
        generics: Option<&GenericArgs>,
    ) -> (BTreeMap<String, Ty>, BTreeMap<String, ConstArgTy>) {
        let explicit = self.explicit_type_args(generics);
        let mut types = BTreeMap::new();
        for (index, param) in layout.generics.types.iter().enumerate() {
            let ty = explicit
                .get(index)
                .cloned()
                .unwrap_or_else(|| self.inference.fresh_general(true));
            types.insert(param.name.clone(), ty);
        }
        (types, BTreeMap::new())
    }

    fn field_ty(&mut self, base: &Ty, field: &str, span: Span) -> Ty {
        let base = self.autoderef(base);
        match base {
            Ty::Adt { def, args } => {
                let Some((module, name)) = self.facts.def_modules.get(&def) else {
                    return Ty::Error;
                };
                let Some(layout) = self
                    .facts
                    .structs
                    .get(&(module.clone(), name.clone()))
                    .cloned()
                else {
                    return Ty::Error;
                };
                let mut types = BTreeMap::new();
                for (index, param) in layout.generics.types.iter().enumerate() {
                    let ty = args.get(index).map_or(Ty::Error, |arg| match arg {
                        GenericArgTy::Type(ty) => ty.clone(),
                        _ => Ty::Error,
                    });
                    types.insert(param.name.clone(), ty);
                }
                match layout.fields.get(field) {
                    Some(ty) => {
                        substitute_with(ty, &types, &BTreeMap::new(), self.self_ty.as_ref())
                    }
                    None => {
                        self.unknown_field(field, span);
                        Ty::Error
                    }
                }
            }
            Ty::Error | Ty::Infer(_) | Ty::External { .. } => Ty::Error,
            other => {
                self.diagnostics.push(
                    Diagnostic::error(messages::TY_MISMATCH_CODE, messages::TY_NOT_CALLABLE, span)
                        .with_arg("found", render(&self.inference.resolve(&other), self.table)),
                );
                Ty::Error
            }
        }
    }

    fn unknown_field(&mut self, field: &str, span: Span) {
        self.diagnostics.push(
            Diagnostic::error(messages::TY_MISMATCH_CODE, messages::TY_UNKNOWN_FIELD, span)
                .with_arg("name", field.to_owned()),
        );
    }

    fn tuple_field_ty(&mut self, base: &Ty, index_text: &str, span: Span) -> Ty {
        let base = self.autoderef(base);
        let index: usize = index_text
            .trim_end_matches(|c: char| c.is_ascii_alphabetic())
            .parse()
            .unwrap_or(0);
        match base {
            Ty::Tuple(items) => items.get(index).cloned().unwrap_or_else(|| {
                self.unify_or(&Ty::Unit, &Ty::Unit, span);
                Ty::Error
            }),
            Ty::Error | Ty::Infer(_) => Ty::Error,
            other => {
                let found = render(&self.inference.resolve(&other), self.table);
                self.diagnostics.push(
                    Diagnostic::error(messages::TY_MISMATCH_CODE, messages::TY_NOT_CALLABLE, span)
                        .with_arg("found", found),
                );
                Ty::Error
            }
        }
    }

    fn index_ty(&mut self, base: &Ty) -> Ty {
        let base = self.autoderef(base);
        // A workgroup-shared handle indexes the array it wraps.
        let base = match base {
            Ty::External { path, args } if path.last().map(String::as_str) == Some("Shared") => {
                args.iter()
                    .find_map(|arg| match arg {
                        GenericArgTy::Type(ty) => Some(ty.clone()),
                        _ => None,
                    })
                    .unwrap_or(Ty::Error)
            }
            other => other,
        };
        match base {
            Ty::Array(element, _) | Ty::Vec(element) | Ty::Slice(element) => *element,
            Ty::External { path, args }
                if path.last().map(String::as_str) == Some("DeviceSlice") =>
            {
                args.iter()
                    .find_map(|arg| match arg {
                        GenericArgTy::Type(ty) => Some(ty.clone()),
                        _ => None,
                    })
                    .unwrap_or(Ty::Error)
            }
            Ty::Error | Ty::Infer(_) | Ty::External { .. } => Ty::Error,
            _ => Ty::Error,
        }
    }

    fn deref_ty(&mut self, base: &Ty, span: Span) -> Ty {
        let base = self.inference.resolve(base);
        match base {
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => *inner,
            Ty::Error | Ty::Infer(_) => Ty::Error,
            other => {
                let found = render(&other, self.table);
                self.diagnostics.push(
                    Diagnostic::error(messages::TY_MISMATCH_CODE, messages::TY_TYPE_MISMATCH, span)
                        .with_arg("expected", "a reference or raw pointer")
                        .with_arg("found", found),
                );
                Ty::Error
            }
        }
    }

    fn autoderef(&mut self, ty: &Ty) -> Ty {
        let mut current = self.inference.resolve(ty);
        loop {
            match current {
                Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => {
                    current = self.inference.resolve(&inner);
                }
                _ => return current,
            }
        }
    }

    fn propagate(&mut self, base: &Ty, span: Span) -> Ty {
        let base = self.inference.resolve(base);
        match &base {
            Ty::External { path, args } => {
                let container = path.last().map(String::as_str).unwrap_or("");
                if container == "Result" || container == "Option" {
                    let inner = args.iter().find_map(|arg| match arg {
                        GenericArgTy::Type(ty) => Some(ty.clone()),
                        _ => None,
                    });
                    let ret = self.inference.resolve(&self.ret_ty);
                    let ret_container = match &ret {
                        Ty::External { path, .. } => {
                            path.last().map(String::as_str).unwrap_or("").to_owned()
                        }
                        Ty::Error => container.to_owned(),
                        _ => String::new(),
                    };
                    if ret_container != container {
                        let found = render(&ret, self.table);
                        self.diagnostics.push(
                            Diagnostic::error(
                                messages::TY_MISMATCH_CODE,
                                messages::TY_TYPE_MISMATCH,
                                span,
                            )
                            .with_arg("expected", format!("{container}<_, _>"))
                            .with_arg("found", found),
                        );
                    }
                    inner.unwrap_or(Ty::Error)
                } else {
                    Ty::Error
                }
            }
            Ty::Error | Ty::Infer(_) => Ty::Error,
            other => {
                let found = render(other, self.table);
                self.diagnostics.push(
                    Diagnostic::error(messages::TY_MISMATCH_CODE, messages::TY_TYPE_MISMATCH, span)
                        .with_arg("expected", "`?` applied to `Result<_, _>` or `Option<_>`")
                        .with_arg("found", found),
                );
                Ty::Error
            }
        }
    }

    fn break_value(&mut self, label: Option<&str>, value: Option<Ty>, span: Span) {
        let index = match label {
            Some(label) => self
                .loops
                .iter()
                .rposition(|context| context.label.as_deref() == Some(label)),
            None => self.loops.len().checked_sub(1),
        };
        let Some(index) = index else {
            return;
        };
        let value_ty = value.unwrap_or(Ty::Unit);
        let expected = self.loops[index].ty.clone();
        self.unify_or(&expected, &value_ty, span);
        self.loops[index].has_value = true;
    }

    fn infer_unary(&mut self, op: UnaryOpKind, operand: &HirExpr) -> Ty {
        match op {
            UnaryOpKind::Move => self.infer_expr(operand),
            UnaryOpKind::Ref { mutable } => {
                let inner = self.infer_expr(operand);
                Ty::Ref {
                    region: Region::Elided,
                    mutable,
                    inner: Box::new(inner),
                }
            }
            UnaryOpKind::Deref => {
                let inner = self.infer_expr(operand);
                self.deref_ty(&inner, operand.span)
            }
            UnaryOpKind::Neg => {
                let ty = self.infer_expr(operand);
                if let Some(literal) = self
                    .int_literals
                    .iter_mut()
                    .find(|literal| literal.id == operand.id)
                {
                    literal.negative = true;
                }
                let resolved = self.inference.resolve(&ty);
                if !is_numeric(&resolved) && !matches!(resolved, Ty::Error) {
                    let found = render(&resolved, self.table);
                    self.diagnostics.push(
                        Diagnostic::error(
                            messages::TY_MISMATCH_CODE,
                            messages::TY_TYPE_MISMATCH,
                            operand.span,
                        )
                        .with_arg("expected", "a numeric type")
                        .with_arg("found", found),
                    );
                    return Ty::Error;
                }
                ty
            }
            UnaryOpKind::Not => {
                let ty = self.infer_expr(operand);
                let resolved = self.inference.resolve(&ty);
                let allowed = matches!(
                    resolved,
                    Ty::Bool | Ty::Int(_) | Ty::Uint(_) | Ty::Infer(_) | Ty::Error
                );
                if !allowed {
                    let found = render(&resolved, self.table);
                    self.diagnostics.push(
                        Diagnostic::error(
                            messages::TY_MISMATCH_CODE,
                            messages::TY_TYPE_MISMATCH,
                            operand.span,
                        )
                        .with_arg("expected", "`bool` or an integer")
                        .with_arg("found", found),
                    );
                    return Ty::Error;
                }
                ty
            }
        }
    }

    fn infer_binary(
        &mut self,
        op: BinaryOpKind,
        left: &HirExpr,
        right: &HirExpr,
        span: Span,
    ) -> Ty {
        if matches!(op, BinaryOpKind::Add | BinaryOpKind::Sub)
            && let HirExprKind::Literal(right_lit) = &right.kind
            && matches!(
                right_lit.kind.lexical.as_ref(),
                Some(LexicalKind::Imaginary { .. })
            )
            && let HirExprKind::Literal(left_lit) = &left.kind
            && matches!(
                left_lit.kind.lexical.as_ref(),
                Some(LexicalKind::Int { .. } | LexicalKind::Float { .. })
            )
        {
            return self.complex_literal(left_lit, right_lit, span);
        }
        match op {
            BinaryOpKind::And | BinaryOpKind::Or => {
                let left_ty = self.infer_expr(left);
                // The right operand is a conditional execution context.
                let guarded = self.tainted.contains(&left.id);
                if guarded {
                    self.divergence += 1;
                }
                let right_ty = self.infer_expr(right);
                if guarded {
                    self.divergence -= 1;
                }
                self.unify_or(&Ty::Bool, &left_ty, left.span);
                self.unify_or(&Ty::Bool, &right_ty, right.span);
                Ty::Bool
            }
            BinaryOpKind::Eq
            | BinaryOpKind::Ne
            | BinaryOpKind::Lt
            | BinaryOpKind::Le
            | BinaryOpKind::Gt
            | BinaryOpKind::Ge => {
                let left_ty = self.infer_expr(left);
                let right_ty = self.infer_expr(right);
                self.unify_or(&left_ty, &right_ty, right.span);
                Ty::Bool
            }
            BinaryOpKind::Shl | BinaryOpKind::Shr => {
                let left_ty = self.infer_expr(left);
                let right_ty = self.infer_expr(right);
                if !is_integer(&self.inference.resolve(&left_ty)) {
                    self.unify_or(&left_ty, &Ty::Int(crate::ty::IntTy::I32), left.span);
                }
                if !is_integer(&self.inference.resolve(&right_ty)) {
                    self.unify_or(&right_ty, &Ty::Int(crate::ty::IntTy::I32), right.span);
                }
                left_ty
            }
            BinaryOpKind::Pow => {
                let base = self.infer_expr(left);
                let exponent = self.infer_expr(right);
                if !is_numeric(&self.inference.resolve(&base)) {
                    self.unify_or(&base, &Ty::Int(crate::ty::IntTy::I32), left.span);
                }
                if !is_numeric(&self.inference.resolve(&exponent)) {
                    self.unify_or(&exponent, &Ty::Int(crate::ty::IntTy::I32), right.span);
                }
                base
            }
            BinaryOpKind::MatMul => {
                let base = self.infer_expr(left);
                let other = self.infer_expr(right);
                let resolved = self.inference.resolve(&base);
                let operand = self.inference.resolve(&other);
                let ok = matmul_operand(&resolved) && matmul_operand(&operand);
                if ok {
                    return opaque_operand(&resolved).unwrap_or(resolved);
                }
                self.unify_or(&base, &other, span);
                base
            }
            _ => {
                let left_ty = self.infer_expr(left);
                let right_ty = self.infer_expr(right);
                if let Some(opaque) = opaque_operand(&self.inference.resolve(&left_ty)) {
                    return opaque;
                }
                if let Some(opaque) = opaque_operand(&self.inference.resolve(&right_ty)) {
                    return opaque;
                }
                self.unify_or(&left_ty, &right_ty, right.span);
                left_ty
            }
        }
    }

    fn infer_call(&mut self, callee: &HirExpr, args: &[HirExpr], span: Span) -> Ty {
        if let HirExprKind::Path(path) = &callee.kind {
            if let Some(builtin) =
                path_names(path).and_then(|names| ThreadBuiltin::from_segments(&names))
            {
                return self.thread_builtin(builtin, args, span);
            }
            let (resolved, generics) = self.resolve_value(path);
            match resolved {
                Resolved::Function(index) => {
                    let signature = self.facts.signatures[index].clone();
                    self.calls.push((index, span));
                    if self.in_init && !self.facts.const_fns.contains(&index) {
                        self.diagnostics.push(
                            Diagnostic::error(
                                messages::TY_CONST_CODE,
                                messages::TY_INITIALIZER_NOT_CONSTANT,
                                span,
                            )
                            .with_arg("name", signature.name.clone()),
                        );
                    }
                    let instantiated = self.instantiate(&signature, generics.as_ref());
                    if !signature.generics.types.is_empty() {
                        let types = signature
                            .generics
                            .types
                            .iter()
                            .map(|param| {
                                instantiated
                                    .types
                                    .get(&param.name)
                                    .cloned()
                                    .unwrap_or(Ty::Error)
                            })
                            .collect();
                        self.call_instantiations.insert(
                            callee.id,
                            CallInstantiation {
                                signature: index,
                                types,
                                span: callee.span,
                            },
                        );
                    }
                    self.check_args(&instantiated.params, args, span);
                    self.check_bounds(&signature, &instantiated.types, span);
                    if signature.kind == CallableKind::Proc {
                        let reported =
                            self.apply_proc_inference(index, &signature, &instantiated, args, span);
                        if !reported {
                            self.check_proc_call(&signature, &instantiated.params, args, span);
                        }
                        if signature.ret.is_none() {
                            self.pending_proc_rets
                                .push((span, instantiated.ret.clone()));
                        }
                        self.proc_instantiations
                            .insert(callee.id, instantiated.params.clone());
                    }
                    return instantiated.ret;
                }
                Resolved::Variant(variant) => {
                    return self.check_variant_call(variant, args, span);
                }
                Resolved::EnumVariant { def, variant } => {
                    return self.check_enum_variant_call(
                        def,
                        variant,
                        generics.as_ref(),
                        args,
                        span,
                    );
                }
                Resolved::Struct(def) => {
                    return self.check_tuple_struct(def, generics.as_ref(), args, span);
                }
                Resolved::External => {
                    if matches!(
                        path_text(path).as_deref(),
                        Some("gpu::shared" | "std::gpu::shared" | "core::gpu::shared")
                    ) {
                        return self.gpu_shared(args, generics.as_ref(), span);
                    }
                    for arg in args {
                        self.infer_expr(arg);
                    }
                    return Ty::Error;
                }
                Resolved::Missing => {
                    let name = path_text(path).unwrap_or_else(|| "<?>".to_owned());
                    self.diagnostics.push(
                        Diagnostic::error(messages::TY_CODE, messages::TY_UNKNOWN_VALUE, path.span)
                            .with_arg("name", name),
                    );
                    for arg in args {
                        self.infer_expr(arg);
                    }
                    return Ty::Error;
                }
                _ => {}
            }
        }
        let callee_ty = self.infer_expr(callee);
        let resolved = self.autoderef(&callee_ty);
        match resolved {
            Ty::Fn { params, ret } => {
                self.check_args(&params, args, span);
                *ret
            }
            Ty::Error
            | Ty::Infer(_)
            | Ty::External { .. }
            | Ty::Dyn(_)
            | Ty::ImplTrait(_)
            | Ty::Param { .. }
            | Ty::SelfType
            | Ty::Projection { .. } => {
                for arg in args {
                    self.infer_expr(arg);
                }
                Ty::Error
            }
            other => {
                let found = render(&other, self.table);
                self.diagnostics.push(
                    Diagnostic::error(messages::TY_MISMATCH_CODE, messages::TY_NOT_CALLABLE, span)
                        .with_arg("found", found),
                );
                for arg in args {
                    self.infer_expr(arg);
                }
                Ty::Error
            }
        }
    }

    fn check_variant_call(&mut self, variant: VariantCtor, args: &[HirExpr], span: Span) -> Ty {
        match variant {
            VariantCtor::None => {
                if !args.is_empty() {
                    self.check_args(&[], args, span);
                }
                Ty::External {
                    path: vec!["Option".to_owned()],
                    args: Vec::new(),
                }
            }
            VariantCtor::Some => {
                let mut arg_ty = Ty::Error;
                if let Some(first) = args.first() {
                    arg_ty = self.infer_expr(first);
                }
                self.check_args(&[arg_ty.clone()], args, span);
                Ty::External {
                    path: vec!["Option".to_owned()],
                    args: vec![GenericArgTy::Type(arg_ty)],
                }
            }
            VariantCtor::Ok | VariantCtor::Err => {
                let mut arg_ty = Ty::Error;
                if let Some(first) = args.first() {
                    arg_ty = self.infer_expr(first);
                }
                self.check_args(&[arg_ty.clone()], args, span);
                let other = self.inference.fresh_general(false);
                let args = if matches!(variant, VariantCtor::Ok) {
                    vec![GenericArgTy::Type(arg_ty), GenericArgTy::Type(other)]
                } else {
                    vec![GenericArgTy::Type(other), GenericArgTy::Type(arg_ty)]
                };
                Ty::External {
                    path: vec!["Result".to_owned()],
                    args,
                }
            }
        }
    }

    fn check_enum_variant_call(
        &mut self,
        def: LocalDefId,
        variant: usize,
        generics: Option<&GenericArgs>,
        args: &[HirExpr],
        span: Span,
    ) -> Ty {
        let (ty, types) = self.enum_instance(def, generics);
        let fields = self
            .enum_layout(def)
            .and_then(|layout| layout.variants.get(variant))
            .map(|variant| variant.fields.clone());
        match fields {
            Some(VariantFieldLayout::Tuple(field_tys)) => {
                let expected: Vec<Ty> = field_tys
                    .iter()
                    .map(|field| {
                        substitute_with(field, &types, &BTreeMap::new(), self.self_ty.as_ref())
                    })
                    .collect();
                self.check_args(&expected, args, span);
            }
            Some(VariantFieldLayout::Named(_) | VariantFieldLayout::Unit) | None => {
                self.diagnostics.push(
                    Diagnostic::error(messages::TY_MISMATCH_CODE, messages::TY_TYPE_MISMATCH, span)
                        .with_arg("expected", "a tuple variant constructed by call".to_owned())
                        .with_arg("found", "a variant without tuple fields".to_owned()),
                );
                for arg in args {
                    self.infer_expr(arg);
                }
            }
        }
        ty
    }

    fn check_tuple_struct(
        &mut self,
        def: LocalDefId,
        generics: Option<&GenericArgs>,
        args: &[HirExpr],
        span: Span,
    ) -> Ty {
        let Some((module, name)) = self.facts.def_modules.get(&def).cloned() else {
            return Ty::Error;
        };
        let Some(layout) = self.facts.structs.get(&(module, name)).cloned() else {
            return Ty::Error;
        };
        let (types, consts) = self.struct_arguments(&layout, generics);
        let expected: Vec<Ty> = layout
            .tuple
            .iter()
            .map(|ty| substitute_with(ty, &types, &consts, self.self_ty.as_ref()))
            .collect();
        self.check_args(&expected, args, span);
        let args = layout
            .generics
            .types
            .iter()
            .map(|param| GenericArgTy::Type(types.get(&param.name).cloned().unwrap_or(Ty::Error)))
            .collect();
        Ty::Adt { def, args }
    }

    fn check_args(&mut self, params: &[Ty], args: &[HirExpr], span: Span) {
        if params.len() != args.len() {
            self.diagnostics.push(
                Diagnostic::error(messages::TY_MISMATCH_CODE, messages::TY_TYPE_MISMATCH, span)
                    .with_arg("expected", format!("{} argument(s)", params.len()))
                    .with_arg("found", format!("{} argument(s)", args.len())),
            );
        }
        for (index, arg) in args.iter().enumerate() {
            let arg_ty = self.infer_expr(arg);
            if let Some(expected) = params.get(index) {
                let expected = expected.clone();
                self.unify_or(&expected, &arg_ty, arg.span);
                if !matches!(self.inference.resolve(&expected), Ty::Ref { .. }) {
                    self.copy_source(arg, &arg_ty);
                }
            }
        }
    }

    fn instantiate(
        &mut self,
        signature: &ItemSignature,
        generics: Option<&GenericArgs>,
    ) -> Instantiation {
        let explicit = self.explicit_type_args(generics);
        let mut types = BTreeMap::new();
        for (index, param) in signature.generics.types.iter().enumerate() {
            let ty = explicit
                .get(index)
                .cloned()
                .unwrap_or_else(|| self.inference.fresh_general(true));
            types.insert(param.name.clone(), ty);
        }
        let self_ty = self.self_ty.clone();
        let consts = BTreeMap::new();
        let params = signature
            .params
            .iter()
            .map(|param| match &param.kind {
                ParamSig::Receiver { ty, .. } | ParamSig::Typed(ty) => {
                    substitute_with(ty, &types, &consts, self_ty.as_ref())
                }
                ParamSig::Omitted => self.inference.fresh_general(false),
            })
            .collect();
        let ret = signature.ret.as_ref().map_or_else(
            || self.inference.fresh_general(false),
            |ret| substitute_with(ret, &types, &consts, self_ty.as_ref()),
        );
        Instantiation { params, ret, types }
    }

    /// Checks the declared trait bounds of `signature` for the instantiated
    /// type arguments of a call.
    fn check_bounds(
        &mut self,
        signature: &ItemSignature,
        types: &BTreeMap<String, Ty>,
        span: Span,
    ) {
        let assumptions = self.assumptions();
        for param in &signature.generics.types {
            let Some(bounds) = &param.bounds else {
                continue;
            };
            let Some(ty) = types.get(&param.name) else {
                continue;
            };
            let ty = self.inference.resolve(ty);
            let shape = trait_env::to_shape(&ty);
            if !shape.is_concrete() {
                continue;
            }
            for bound in &bounds.kind.bounds {
                let Bound::Trait {
                    questioned: false,
                    path,
                } = bound
                else {
                    continue;
                };
                let Some(trait_id) =
                    self.facts
                        .traits
                        .resolve_trait(self.table, &signature.module, path)
                else {
                    continue;
                };
                if self
                    .facts
                    .traits
                    .env
                    .obligation_holds(trait_id, &shape, &assumptions)
                {
                    continue;
                }
                let trait_name = self
                    .facts
                    .traits
                    .env
                    .traits
                    .get(&trait_id)
                    .map(|definition| definition.name.clone())
                    .unwrap_or_default();
                let found = render(&ty, self.table);
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_OBLIGATION_CODE,
                        messages::TY_TRAIT_OBLIGATION,
                        span,
                    )
                    .with_arg("trait", trait_name)
                    .with_arg("ty", found),
                );
            }
        }
    }

    /// Trait bounds declared for the enclosing callable's generic parameters.
    fn assumptions(&self) -> Vec<(u32, Vec<u32>)> {
        let mut result: Vec<(u32, Vec<u32>)> = Vec::new();
        for (index, param) in self.generics.types.iter().enumerate() {
            let Some(bounds) = &param.bounds else {
                continue;
            };
            let mut traits = Vec::new();
            for bound in &bounds.kind.bounds {
                let Bound::Trait {
                    questioned: false,
                    path,
                } = bound
                else {
                    continue;
                };
                if let Some(trait_id) =
                    self.facts
                        .traits
                        .resolve_trait(self.table, &self.module, path)
                {
                    traits.push(trait_id);
                }
            }
            if !traits.is_empty() {
                result.push((index as u32, traits));
            }
        }
        result
    }

    /// Applies the definition-time templates of a `proc` to one call site.
    ///
    /// Templates that stayed symbolic at the definition (the body never
    /// constrained them, as in `proc square(x) { x * x }`) are instantiated
    /// per call: every free variable becomes a fresh variable of this body, so
    /// `square(2i32)` and `square(2.5)` resolve independently. Templates the
    /// body constrained (`proc add1(x) { x + 1 }` binds `x` to an integer) are
    /// checked against the argument like an annotation.
    ///
    /// Returns whether a diagnostic was reported.
    fn apply_proc_inference(
        &mut self,
        index: usize,
        signature: &ItemSignature,
        instantiated: &Instantiation,
        args: &[HirExpr],
        span: Span,
    ) -> bool {
        let Some(record) = self.proc_inference.get(&index).cloned() else {
            return false;
        };
        let mut free = BTreeSet::new();
        for template in record.params.iter().flatten() {
            collect_infer_vars(template, &mut free);
        }
        if let Some(ret) = &record.ret {
            collect_infer_vars(ret, &mut free);
        }
        let self_ty = self.self_ty.clone();
        let mut subst: BTreeMap<u32, Ty> = BTreeMap::new();
        for var in free {
            subst.insert(var, self.inference.fresh_general(false));
        }
        let mut reported = false;
        for (slot, sig) in signature.params.iter().enumerate() {
            if !matches!(sig.kind, ParamSig::Omitted) {
                continue;
            }
            let Some(template) = record.params.get(slot).and_then(|t| t.as_ref()) else {
                continue;
            };
            let template = substitute_with(
                template,
                &instantiated.types,
                &BTreeMap::new(),
                self_ty.as_ref(),
            );
            let template = substitute_vars(&template, &subst);
            if !self.inference.unify(&template, &instantiated.params[slot]) {
                let arg_span = args.get(slot).map_or(span, |arg| arg.span);
                self.unify_or(&template, &instantiated.params[slot], arg_span);
                reported = true;
            }
        }
        if signature.ret.is_none()
            && let Some(template) = record.ret.clone()
        {
            let template = substitute_with(
                &template,
                &instantiated.types,
                &BTreeMap::new(),
                self_ty.as_ref(),
            );
            let template = substitute_vars(&template, &subst);
            if !self.inference.unify(&instantiated.ret, &template) {
                self.unify_or(&template, &instantiated.ret, span);
                reported = true;
            }
        }
        reported
    }

    /// Roots of the free variables derived from this body's omitted `proc`
    /// parameter templates.
    fn own_template_roots(&self) -> BTreeSet<u32> {
        let mut roots = BTreeSet::new();
        for ty in &self.own_omitted {
            roots.extend(self.inference.unresolved_general_roots(ty));
        }
        roots
    }

    /// Reports E-TY-012 when a `proc` parameter type stays unknown at a call.
    fn check_proc_call(
        &mut self,
        signature: &ItemSignature,
        params: &[Ty],
        args: &[HirExpr],
        span: Span,
    ) {
        for (index, (sig, ty)) in signature.params.iter().zip(params).enumerate() {
            if !matches!(sig.kind, ParamSig::Omitted) {
                continue;
            }
            let roots = self.inference.unresolved_general_roots(ty);
            if roots.is_empty() || roots.is_subset(&self.own_template_roots()) {
                continue;
            }
            let position = (index + 1).to_string();
            let span = args.get(index).map_or(span, |arg| arg.span);
            self.diagnostics.push(
                Diagnostic::error(messages::TY_PROC_CODE, messages::TY_PROC_INFERENCE, span)
                    .with_arg("position", position),
            );
            return;
        }
    }

    fn explicit_type_args(&mut self, generics: Option<&GenericArgs>) -> Vec<Ty> {
        let Some(generics) = generics else {
            return Vec::new();
        };
        let mut lowered = Vec::new();
        for arg in &generics.kind.args {
            if let GenericArgKind::Type(ty) = &arg.kind {
                lowered.push(self.lower_type(ty));
            }
        }
        lowered
    }

    fn unify_or(&mut self, expected: &Ty, found: &Ty, span: Span) {
        let unified = self.inference.unify(expected, found);
        if self.inference.take_depth_breach() {
            self.report_type_depth(span);
            return;
        }
        if unified {
            return;
        }
        let expected = render(&self.inference.resolve(expected), self.table);
        let found = render(&self.inference.resolve(found), self.table);
        self.diagnostics.push(
            Diagnostic::error(messages::TY_MISMATCH_CODE, messages::TY_TYPE_MISMATCH, span)
                .with_arg("expected", expected)
                .with_arg("found", found),
        );
    }

    fn resolve_value(&self, path: &ExprPath) -> (Resolved, Option<GenericArgs>) {
        let ExprPathKind::Plain { segments, .. } = &path.kind else {
            return (Resolved::External, None);
        };
        if segments.is_empty() {
            return (Resolved::Missing, None);
        }
        let names: Vec<String> = segments
            .iter()
            .map(|segment| path_ident_name(&segment.kind.ident.kind))
            .collect();
        let generics = last_generics(path).cloned();
        if names.len() == 1 {
            let name = &names[0];
            if name == "self" {
                return match self.lookup_local("self") {
                    Some(ty) => (Resolved::Local(ty), generics),
                    None => (Resolved::Missing, generics),
                };
            }
            if name == "Self" {
                return (Resolved::SelfType, generics);
            }
            if let Some(variant) = VariantCtor::from_name(name) {
                return (Resolved::Variant(variant), generics);
            }
            if let Some(ty) = self.lookup_local(name) {
                return (Resolved::Local(ty), generics);
            }
            let key = (self.module.clone(), name.clone());
            if let Some(value) = self.facts.values.get(&key) {
                return (resolved_value(value), generics);
            }
            if let Some(def) = self
                .table
                .scope(&self.module)
                .and_then(|scope| scope.types.get(name))
                .copied()
            {
                return (Resolved::Struct(def), generics);
            }
            if let Some(def) = self
                .table
                .scope(&self.module)
                .and_then(|scope| scope.import_defs.get(name))
                .copied()
            {
                return (Resolved::Struct(def), generics);
            }
            if matches!(name.as_str(), "binary_search") {
                return (Resolved::External, generics);
            }
            let deferred = self
                .table
                .scope(&self.module)
                .is_some_and(|scope| scope.imports.contains(name) || scope.has_glob);
            return (
                if deferred {
                    Resolved::External
                } else {
                    Resolved::Missing
                },
                generics,
            );
        }
        if let Some(variant) = VariantCtor::from_path(&names) {
            return (Resolved::Variant(variant), generics);
        }
        if let Some((def, variant)) = self.resolve_enum_variant(&names) {
            return (Resolved::EnumVariant { def, variant }, generics);
        }
        let first = names[0].as_str();
        if first == "Self" {
            return (Resolved::External, generics);
        }
        let (base, start) = self.path_base(&names);
        let middle = &names[start..names.len() - 1];
        let last = &names[names.len() - 1];
        match self.table.lookup_module(&base, middle) {
            ModuleLookup::Found(module) => {
                let key = (module.clone(), last.clone());
                if let Some(value) = self.facts.values.get(&key) {
                    return (resolved_value(value), generics);
                }
                if let Some(def) = self
                    .table
                    .scope(&module)
                    .and_then(|scope| scope.types.get(last))
                    .copied()
                {
                    if self.facts.def_modules.contains_key(&def) {
                        return (Resolved::Struct(def), generics);
                    }
                    return (Resolved::External, generics);
                }
                let deferred = self
                    .table
                    .scope(&module)
                    .is_some_and(|scope| scope.imports.contains(last) || scope.has_glob);
                if deferred {
                    (Resolved::External, generics)
                } else {
                    (Resolved::Missing, generics)
                }
            }
            ModuleLookup::External => (Resolved::External, generics),
            ModuleLookup::Missing => {
                let head = &names[0];
                let external = matches!(
                    head.as_str(),
                    "std"
                        | "core"
                        | "alloc"
                        | "Vec"
                        | "String"
                        | "Box"
                        | "Rc"
                        | "Arc"
                        | "gpu"
                        | "thread"
                ) || self
                    .table
                    .scope(&self.module)
                    .is_some_and(|scope| scope.imports.contains(head) || scope.has_glob)
                    || self
                        .table
                        .scope(&self.module)
                        .is_some_and(|scope| scope.types.contains_key(head));
                if external {
                    (Resolved::External, generics)
                } else {
                    (Resolved::Missing, generics)
                }
            }
        }
    }

    /// Resolves `Enum::Variant` (optionally module-qualified) to a local enum
    /// definition and the variant index, matching variant names exactly.
    fn resolve_enum_variant(&self, names: &[String]) -> Option<(LocalDefId, usize)> {
        let (variant_name, type_names) = names.split_last()?;
        if type_names.is_empty() {
            return None;
        }
        let (def, module, name) = match self.resolve_struct(type_names) {
            ResolvedStruct::Found(def, module, name) => (def, module, name),
            _ => return None,
        };
        let layout = self.facts.enums.get(&(module, name))?;
        let index = layout
            .variants
            .iter()
            .position(|variant| &variant.name == variant_name)?;
        Some((def, index))
    }

    fn enum_layout(&self, def: LocalDefId) -> Option<&EnumLayout> {
        let (module, name) = self.facts.def_modules.get(&def)?;
        self.facts.enums.get(&(module.clone(), name.clone()))
    }

    /// Builds the `Adt` type of an enum instance, instantiating its generic
    /// arguments from the call-site type arguments.
    fn enum_instance(
        &mut self,
        def: LocalDefId,
        generics: Option<&GenericArgs>,
    ) -> (Ty, BTreeMap<String, Ty>) {
        let Some(layout) = self.enum_layout(def) else {
            return (Ty::Error, BTreeMap::new());
        };
        let params: Vec<String> = layout
            .generics
            .types
            .iter()
            .map(|param| param.name.clone())
            .collect();
        let explicit = self.explicit_type_args(generics);
        let mut types = BTreeMap::new();
        for (index, name) in params.iter().enumerate() {
            let ty = explicit
                .get(index)
                .cloned()
                .unwrap_or_else(|| self.inference.fresh_general(true));
            types.insert(name.clone(), ty);
        }
        let args = params
            .iter()
            .map(|name| GenericArgTy::Type(types.get(name).cloned().unwrap_or(Ty::Error)))
            .collect();
        (Ty::Adt { def, args }, types)
    }

    fn path_base(&self, names: &[String]) -> (Vec<String>, usize) {
        match names[0].as_str() {
            "crate" => (Vec::new(), 1),
            "self" => (self.module.clone(), 1),
            "super" => {
                let mut base = self.module.clone();
                let mut index = 0;
                while index < names.len() && names[index] == "super" {
                    base.pop();
                    index += 1;
                }
                (base, index)
            }
            _ => (self.module.clone(), 0),
        }
    }

    /// Resolves a struct name; `variant` paths stay opaque.
    fn resolve_struct(&self, names: &[String]) -> ResolvedStruct {
        if names.is_empty() || names[0] == "Self" {
            return ResolvedStruct::Missing;
        }
        if names.len() == 1 {
            let name = &names[0];
            if let Some(def) = self
                .table
                .scope(&self.module)
                .and_then(|scope| scope.types.get(name))
                .copied()
            {
                if self.facts.def_modules.contains_key(&def) {
                    return ResolvedStruct::Found(def, self.module.clone(), name.clone());
                }
                return ResolvedStruct::Opaque;
            }
            let deferred = self
                .table
                .scope(&self.module)
                .is_some_and(|scope| scope.imports.contains(name) || scope.has_glob);
            return if deferred {
                ResolvedStruct::Opaque
            } else {
                ResolvedStruct::Missing
            };
        }
        let (base, start) = self.path_base(names);
        let middle = &names[start..names.len() - 1];
        let last = &names[names.len() - 1];
        match self.table.lookup_module(&base, middle) {
            ModuleLookup::Found(module) => {
                if let Some(def) = self
                    .table
                    .scope(&module)
                    .and_then(|scope| scope.types.get(last))
                    .copied()
                {
                    if self.facts.def_modules.contains_key(&def) {
                        return ResolvedStruct::Found(def, module, last.clone());
                    }
                    return ResolvedStruct::Opaque;
                }
                let deferred = self
                    .table
                    .scope(&module)
                    .is_some_and(|scope| scope.imports.contains(last) || scope.has_glob);
                if deferred {
                    ResolvedStruct::Opaque
                } else {
                    ResolvedStruct::Missing
                }
            }
            ModuleLookup::External => ResolvedStruct::Opaque,
            ModuleLookup::Missing => {
                let head = &names[0];
                let external = matches!(head.as_str(), "std" | "core" | "alloc")
                    || self
                        .table
                        .scope(&self.module)
                        .is_some_and(|scope| scope.imports.contains(head) || scope.has_glob);
                if external {
                    ResolvedStruct::Opaque
                } else {
                    ResolvedStruct::Missing
                }
            }
        }
    }
}

enum ResolvedStruct {
    Found(LocalDefId, Vec<String>, String),
    Opaque,
    Missing,
}

fn resolved_value(value: &ValueDef) -> Resolved {
    match value {
        ValueDef::Function(index) => Resolved::Function(*index),
        ValueDef::Constant(ty) => Resolved::Constant(ty.clone()),
        ValueDef::Static(ty) => Resolved::Static(ty.clone()),
    }
}

fn type_map(generics: &GenericParams, args: &[GenericArgTy]) -> BTreeMap<String, Ty> {
    let mut types = BTreeMap::new();
    for (index, param) in generics.types.iter().enumerate() {
        let ty = args.get(index).map_or(Ty::Error, |arg| match arg {
            GenericArgTy::Type(ty) => ty.clone(),
            _ => Ty::Error,
        });
        types.insert(param.name.clone(), ty);
    }
    types
}

fn path_names(path: &ExprPath) -> Option<Vec<String>> {
    let ExprPathKind::Plain { segments, .. } = &path.kind else {
        return None;
    };
    Some(
        segments
            .iter()
            .map(|segment| path_ident_name(&segment.kind.ident.kind))
            .collect(),
    )
}

fn type_path_names(path: &coralc_ast::path::TypePath) -> Option<Vec<String>> {
    let coralc_ast::path::TypePathKind::Plain { segments, .. } = &path.kind else {
        return None;
    };
    Some(
        segments
            .iter()
            .map(|segment| path_ident_name(&segment.kind.ident.kind))
            .collect(),
    )
}

fn path_pattern_names(path: &PathPattern) -> Option<Vec<String>> {
    Some(
        path.kind
            .segments
            .iter()
            .map(|segment| path_ident_name(&segment.kind))
            .collect(),
    )
}

/// Builtin `Option`/`Result` constructors usable in patterns.
#[derive(Clone, Copy)]
enum BuiltinVariant {
    Some,
    Ok,
    Err,
}

fn builtin_variant_pattern(names: &[String]) -> Option<BuiltinVariant> {
    match names {
        [prefix, name] if prefix == "Option" && name == "Some" => Some(BuiltinVariant::Some),
        [prefix, name] if prefix == "Result" && name == "Ok" => Some(BuiltinVariant::Ok),
        [prefix, name] if prefix == "Result" && name == "Err" => Some(BuiltinVariant::Err),
        _ => match names.last().map(String::as_str) {
            Some("Some") => Some(BuiltinVariant::Some),
            Some("Ok") => Some(BuiltinVariant::Ok),
            Some("Err") => Some(BuiltinVariant::Err),
            _ => None,
        },
    }
}

/// Result type of an execution-model builtin call.
fn builtin_result(builtin: ThreadBuiltin) -> Ty {
    if builtin.takes_axis() {
        Ty::Uint(crate::ty::UintTy::U32)
    } else {
        Ty::Unit
    }
}

/// `&gpu::DeviceSlice<T>.len()` reports the descriptor-bound element count
/// as a thread-domain `u32` index (draft §10.2).
fn device_slice_len(receiver: &Ty) -> bool {
    match receiver {
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => device_slice_len(inner),
        Ty::External { path, .. } => path.last().is_some_and(|name| name == "DeviceSlice"),
        _ => false,
    }
}

/// Whether a macro-call name spells the built-in `asm!` macro.
fn is_asm_macro(name: &MacroName) -> bool {
    let MacroName::Path(path) = name else {
        return false;
    };
    path_names(path).is_some_and(|names| names.last().is_some_and(|name| name == "asm"))
}

fn path_text(path: &ExprPath) -> Option<String> {
    path_names(path).map(|names| names.join("::"))
}

fn last_generics(path: &ExprPath) -> Option<&GenericArgs> {
    let ExprPathKind::Plain { segments, .. } = &path.kind else {
        return None;
    };
    segments
        .last()
        .and_then(|segment| segment.kind.generics.as_ref())
}

fn numeric_literal_ty(literal: &Literal) -> Option<Ty> {
    match literal.kind.lexical.as_ref()? {
        LexicalKind::Int {
            suffix: Some(suffix),
            ..
        } => int_suffix_ty(suffix.as_str()),
        LexicalKind::Float {
            suffix: Some(FloatSuffix::Bf16),
        } => Some(Ty::External {
            path: vec!["bf16".to_owned()],
            args: Vec::new(),
        }),
        LexicalKind::Float {
            suffix: Some(suffix),
        } => float_suffix_ty(suffix.as_str()),
        _ => None,
    }
}

fn imaginary_literal_component(literal: &Literal) -> Option<Ty> {
    match literal.kind.lexical.as_ref()? {
        LexicalKind::Imaginary {
            suffix: Some(ImaginarySuffix::Integer(int)),
            ..
        } => int_suffix_ty(int.as_str()),
        LexicalKind::Imaginary {
            suffix: Some(ImaginarySuffix::Float(FloatSuffix::Bf16)),
            ..
        } => Some(Ty::External {
            path: vec!["bf16".to_owned()],
            args: Vec::new(),
        }),
        LexicalKind::Imaginary {
            suffix: Some(ImaginarySuffix::Float(float)),
            ..
        } => float_suffix_ty(float.as_str()),
        _ => None,
    }
}

fn substitute_ty(ty: &Ty, types: &BTreeMap<String, Ty>, self_ty: Option<&Ty>) -> Ty {
    substitute_with(ty, types, &BTreeMap::new(), self_ty)
}

fn substitute_with(
    ty: &Ty,
    types: &BTreeMap<String, Ty>,
    consts: &BTreeMap<String, ConstArgTy>,
    self_ty: Option<&Ty>,
) -> Ty {
    match ty {
        Ty::Param { name, .. } => types.get(name).cloned().unwrap_or_else(|| ty.clone()),
        Ty::SelfType => self_ty.cloned().unwrap_or(Ty::SelfType),
        Ty::Vec(inner) => Ty::Vec(Box::new(substitute_with(inner, types, consts, self_ty))),
        Ty::Slice(inner) => Ty::Slice(Box::new(substitute_with(inner, types, consts, self_ty))),
        Ty::Array(inner, length) => Ty::Array(
            Box::new(substitute_with(inner, types, consts, self_ty)),
            substitute_const(length, consts),
        ),
        Ty::Tuple(items) => Ty::Tuple(
            items
                .iter()
                .map(|item| substitute_with(item, types, consts, self_ty))
                .collect(),
        ),
        Ty::Ref {
            region,
            mutable,
            inner,
        } => Ty::Ref {
            region: region.clone(),
            mutable: *mutable,
            inner: Box::new(substitute_with(inner, types, consts, self_ty)),
        },
        Ty::Ptr { mutable, inner } => Ty::Ptr {
            mutable: *mutable,
            inner: Box::new(substitute_with(inner, types, consts, self_ty)),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|param| substitute_with(param, types, consts, self_ty))
                .collect(),
            ret: Box::new(substitute_with(ret, types, consts, self_ty)),
        },
        Ty::Adt { def, args } => Ty::Adt {
            def: *def,
            args: substitute_args(args, types, consts, self_ty),
        },
        Ty::External { path, args } => Ty::External {
            path: path.clone(),
            args: substitute_args(args, types, consts, self_ty),
        },
        Ty::Projection {
            self_ty: inner,
            trait_path,
            assoc,
        } => Ty::Projection {
            self_ty: Box::new(substitute_with(inner, types, consts, self_ty)),
            trait_path: trait_path.clone(),
            assoc: assoc.clone(),
        },
        _ => ty.clone(),
    }
}

/// Collects the free inference variables of a template type.
fn collect_infer_vars(ty: &Ty, out: &mut BTreeSet<u32>) {
    match ty {
        Ty::Infer(id) => {
            out.insert(*id);
        }
        Ty::Vec(inner) | Ty::Slice(inner) => collect_infer_vars(inner, out),
        Ty::Array(inner, _) => collect_infer_vars(inner, out),
        Ty::Tuple(items) => items.iter().for_each(|item| collect_infer_vars(item, out)),
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => collect_infer_vars(inner, out),
        Ty::Fn { params, ret } => {
            params
                .iter()
                .for_each(|param| collect_infer_vars(param, out));
            collect_infer_vars(ret, out);
        }
        Ty::Adt { args, .. } | Ty::External { args, .. } => {
            for arg in args {
                if let GenericArgTy::Type(ty) = arg {
                    collect_infer_vars(ty, out);
                }
            }
        }
        Ty::Projection { self_ty, .. } => collect_infer_vars(self_ty, out),
        _ => {}
    }
}

/// Replaces free inference variables by the per-call instantiation.
fn substitute_vars(ty: &Ty, vars: &BTreeMap<u32, Ty>) -> Ty {
    match ty {
        Ty::Infer(id) => vars.get(id).cloned().unwrap_or_else(|| ty.clone()),
        Ty::Vec(inner) => Ty::Vec(Box::new(substitute_vars(inner, vars))),
        Ty::Slice(inner) => Ty::Slice(Box::new(substitute_vars(inner, vars))),
        Ty::Array(inner, length) => {
            Ty::Array(Box::new(substitute_vars(inner, vars)), length.clone())
        }
        Ty::Tuple(items) => Ty::Tuple(
            items
                .iter()
                .map(|item| substitute_vars(item, vars))
                .collect(),
        ),
        Ty::Ref {
            region,
            mutable,
            inner,
        } => Ty::Ref {
            region: region.clone(),
            mutable: *mutable,
            inner: Box::new(substitute_vars(inner, vars)),
        },
        Ty::Ptr { mutable, inner } => Ty::Ptr {
            mutable: *mutable,
            inner: Box::new(substitute_vars(inner, vars)),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|param| substitute_vars(param, vars))
                .collect(),
            ret: Box::new(substitute_vars(ret, vars)),
        },
        Ty::Adt { def, args } => Ty::Adt {
            def: *def,
            args: substitute_vars_args(args, vars),
        },
        Ty::External { path, args } => Ty::External {
            path: path.clone(),
            args: substitute_vars_args(args, vars),
        },
        Ty::Projection {
            self_ty: inner,
            trait_path,
            assoc,
        } => Ty::Projection {
            self_ty: Box::new(substitute_vars(inner, vars)),
            trait_path: trait_path.clone(),
            assoc: assoc.clone(),
        },
        _ => ty.clone(),
    }
}

fn substitute_vars_args(args: &[GenericArgTy], vars: &BTreeMap<u32, Ty>) -> Vec<GenericArgTy> {
    args.iter()
        .map(|arg| match arg {
            GenericArgTy::Type(ty) => GenericArgTy::Type(substitute_vars(ty, vars)),
            other => other.clone(),
        })
        .collect()
}

fn substitute_args(
    args: &[GenericArgTy],
    types: &BTreeMap<String, Ty>,
    consts: &BTreeMap<String, ConstArgTy>,
    self_ty: Option<&Ty>,
) -> Vec<GenericArgTy> {
    args.iter()
        .map(|arg| match arg {
            GenericArgTy::Type(ty) => {
                GenericArgTy::Type(substitute_with(ty, types, consts, self_ty))
            }
            GenericArgTy::Const(value) => GenericArgTy::Const(substitute_const(value, consts)),
            GenericArgTy::Assoc { name, ty } => GenericArgTy::Assoc {
                name: name.clone(),
                ty: Box::new(substitute_with(ty, types, consts, self_ty)),
            },
            GenericArgTy::Region(_) => arg.clone(),
        })
        .collect()
}

fn substitute_const(value: &ConstArgTy, consts: &BTreeMap<String, ConstArgTy>) -> ConstArgTy {
    match value {
        ConstArgTy::Param { name, .. } => {
            consts.get(name).cloned().unwrap_or_else(|| value.clone())
        }
        ConstArgTy::Shape(items) => ConstArgTy::Shape(
            items
                .iter()
                .map(|item| substitute_const(item, consts))
                .collect(),
        ),
        _ => value.clone(),
    }
}

fn cast_allowed(source: &Ty, target: &Ty) -> bool {
    if matches!(source, Ty::Error | Ty::Infer(_)) || matches!(target, Ty::Error | Ty::Infer(_)) {
        return true;
    }
    let numeric = |ty: &Ty| matches!(ty, Ty::Int(_) | Ty::Uint(_) | Ty::Float(_));
    if numeric(source) && numeric(target) {
        return true;
    }
    matches!(
        (source, target),
        (Ty::Bool | Ty::Char, Ty::Int(_) | Ty::Uint(_))
            | (Ty::Ref { .. }, Ty::Ptr { .. })
            | (Ty::Ptr { .. }, Ty::Ptr { .. })
            | (Ty::Ptr { .. }, Ty::Int(_) | Ty::Uint(_))
            | (Ty::Int(_) | Ty::Uint(_), Ty::Ptr { .. })
    )
}

/// Returns the opaque type behind references, if arithmetic on it is deferred.
fn opaque_operand(ty: &Ty) -> Option<Ty> {
    let mut ty = ty;
    while let Ty::Ref { inner, .. } = ty {
        ty = inner;
    }
    match ty {
        Ty::External { .. }
        | Ty::Dyn(_)
        | Ty::ImplTrait(_)
        | Ty::Param { .. }
        | Ty::SelfType
        | Ty::Projection { .. }
        | Ty::Error => Some(ty.clone()),
        _ => None,
    }
}

fn matmul_operand(ty: &Ty) -> bool {
    let mut ty = ty;
    while let Ty::Ref { inner, .. } = ty {
        ty = inner;
    }
    matches!(
        ty,
        Ty::External { .. } | Ty::Array(..) | Ty::Error | Ty::Infer(_)
    )
}

fn render(ty: &Ty, table: &ItemTable) -> String {
    match ty {
        Ty::Unit => "()".to_owned(),
        Ty::Never => "!".to_owned(),
        Ty::Bool => "bool".to_owned(),
        Ty::Char => "char".to_owned(),
        Ty::Int(int) => render_int(*int).to_owned(),
        Ty::Uint(uint) => render_uint(*uint).to_owned(),
        Ty::Float(float) => match float {
            FloatTy::F16 => "f16",
            FloatTy::F32 => "f32",
            FloatTy::F64 => "f64",
        }
        .to_owned(),
        Ty::Str => "str".to_owned(),
        Ty::String => "String".to_owned(),
        Ty::Vec(inner) => format!("Vec<{}>", render(inner, table)),
        Ty::Slice(inner) => format!("[{}]", render(inner, table)),
        Ty::Array(inner, length) => {
            format!("[{}; {}]", render(inner, table), render_const(length))
        }
        Ty::Tuple(items) => format!(
            "({})",
            items
                .iter()
                .map(|item| render(item, table))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Ty::Ref { mutable, inner, .. } => {
            if *mutable {
                format!("&mut {}", render(inner, table))
            } else {
                format!("&{}", render(inner, table))
            }
        }
        Ty::Ptr { mutable, inner } => {
            if *mutable {
                format!("*mut {}", render(inner, table))
            } else {
                format!("*const {}", render(inner, table))
            }
        }
        Ty::Fn { params, ret } => format!(
            "fn({}) -> {}",
            params
                .iter()
                .map(|param| render(param, table))
                .collect::<Vec<_>>()
                .join(", "),
            render(ret, table)
        ),
        Ty::Dyn(_) => "dyn _".to_owned(),
        Ty::ImplTrait(_) => "impl _".to_owned(),
        Ty::Param { name, .. } => name.clone(),
        Ty::SelfType => "Self".to_owned(),
        Ty::Adt { def, .. } => table.def_name(*def).to_owned(),
        Ty::External { path, args } => {
            let base = path.join("::");
            let type_args: Vec<String> = args
                .iter()
                .filter_map(|arg| match arg {
                    GenericArgTy::Type(ty) => Some(render(ty, table)),
                    _ => None,
                })
                .collect();
            if type_args.is_empty() {
                base
            } else {
                format!("{base}<{}>", type_args.join(", "))
            }
        }
        Ty::Projection { assoc, .. } => format!("_::{assoc}"),
        Ty::Infer(_) => "_".to_owned(),
        Ty::Error => "{unknown}".to_owned(),
    }
}

fn render_const(value: &ConstArgTy) -> String {
    match value {
        ConstArgTy::Literal(text) => text.clone(),
        ConstArgTy::Param { name, .. } => name.clone(),
        ConstArgTy::Path(path) => path.join("::"),
        ConstArgTy::Shape(items) => format!(
            "[{}]",
            items
                .iter()
                .map(render_const)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ConstArgTy::Expr(_) => "{expr}".to_owned(),
        ConstArgTy::Error => "_".to_owned(),
    }
}

fn render_int(int: crate::ty::IntTy) -> &'static str {
    match int {
        crate::ty::IntTy::I8 => "i8",
        crate::ty::IntTy::I16 => "i16",
        crate::ty::IntTy::I32 => "i32",
        crate::ty::IntTy::I64 => "i64",
        crate::ty::IntTy::I128 => "i128",
        crate::ty::IntTy::Isize => "isize",
    }
}

fn render_uint(uint: crate::ty::UintTy) -> &'static str {
    match uint {
        crate::ty::UintTy::U8 => "u8",
        crate::ty::UintTy::U16 => "u16",
        crate::ty::UintTy::U32 => "u32",
        crate::ty::UintTy::U64 => "u64",
        crate::ty::UintTy::U128 => "u128",
        crate::ty::UintTy::Usize => "usize",
    }
}
