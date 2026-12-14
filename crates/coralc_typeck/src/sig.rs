//! Signature and item-level well-formedness checks.

use std::collections::{BTreeMap, BTreeSet};

use coralc_ast::attr::{Attribute, AttributeInput, Field, TupleField};
use coralc_ast::generics::{Bound, GenericParamKind, Generics, WhereClause, WherePredicateKind};
use coralc_ast::items::{
    AssocTypeDecl, ExternFunction, ExternItemKind, Param, ParamKind, SelfReceiver, StructKind,
    VariantFields,
};
use coralc_ast::node::Lifetime;
use coralc_ast::path::PathIdentKind;
use coralc_ast::types::Type;
use coralc_device::Family;
use coralc_diag::{Diagnostic, messages};
use coralc_hir::hir::{
    HirCrate, HirFunction, HirId, HirImpl, HirImplItemKind, HirItem, HirItemKind, HirModuleBody,
    HirProc, HirTraitItemKind,
};
use coralc_lexer::token::{Punct, TokenKind, TokenTree};
use coralc_span::{Sources, Span};

use crate::body;
use crate::elision;
use crate::env::ItemTable;
use crate::lower::Lowerer;
use crate::trait_env::{self, TraitRegistry};
use crate::ty::{ConstParam, GenericArgTy, GenericParams, LocalDefId, Ty, TypeParam};
use crate::{CallableKind, CheckOutput, ItemSignature, ParamSig, ParamSignature};

/// Value-namespace definition collected from one crate.
#[derive(Clone, Debug)]
pub(crate) enum ValueDef {
    /// A function or procedure with a lowered signature.
    Function(usize),
    /// A constant with its declared type.
    Constant(Ty),
    /// A static with its declared type.
    Static(Ty),
}

/// Lowered fields of a struct definition.
#[derive(Clone, Debug)]
pub(crate) struct StructLayout {
    /// Generic parameters of the definition.
    pub generics: GenericParams,
    /// Named fields in declaration order.
    pub fields: BTreeMap<String, Ty>,
    /// Tuple fields in declaration order.
    pub tuple: Vec<Ty>,
}

/// Lowered fields of an enum definition.
#[derive(Clone, Debug)]
pub(crate) struct EnumLayout {
    /// Generic parameters of the definition.
    pub generics: GenericParams,
    /// Variants in declaration order.
    pub variants: Vec<VariantLayout>,
}

/// Lowered fields of one enum variant.
#[derive(Clone, Debug)]
pub(crate) struct VariantLayout {
    /// Variant name.
    pub name: String,
    /// Field shape of the variant.
    pub fields: VariantFieldLayout,
}

/// Field shape of one enum variant.
#[derive(Clone, Debug)]
pub(crate) enum VariantFieldLayout {
    /// No fields.
    Unit,
    /// Tuple-style fields in declaration order.
    Tuple(Vec<Ty>),
    /// Named fields in declaration order.
    Named(BTreeMap<String, Ty>),
}

/// Which device-code attribute marks a callable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    /// `#[kernel]`: an entry point launched by the host.
    Kernel,
    /// `#[device]`: a helper callable from device code.
    Device,
}

/// Parsed device-code attribute of one callable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceAttr {
    /// Kernel or device helper.
    pub kind: DeviceKind,
    /// Deployment family the item is restricted to; `None` is portable.
    pub family: Option<Family>,
}

/// Execution-model builtin of the device prelude, spelled `thread::<name>`
/// (draft §10.1/§10.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadBuiltin {
    /// `thread::global_id(axis)`: grid-wide thread index.
    GlobalId,
    /// `thread::local_id(axis)`: workgroup-local thread index.
    LocalId,
    /// `thread::block_id(axis)`: workgroup index.
    BlockId,
    /// `thread::block_dim(axis)`: workgroup dimensions.
    BlockDim,
    /// `thread::grid_dim(axis)`: grid dimensions.
    GridDim,
    /// `thread::sync()`: workgroup barrier plus workgroup-scope fence.
    Sync,
    /// `thread::fence(scope, order)`: device memory fence.
    Fence,
}

/// Accepted `thread::fence` scopes (draft §10.1).
pub const FENCE_SCOPES: &[&str] = &["Workgroup", "Device", "System"];

/// Accepted `thread::fence` memory orders (draft §10.1).
pub const FENCE_ORDERS: &[&str] = &["Relaxed", "Acquire", "Release", "AcqRel", "SeqCst"];

impl ThreadBuiltin {
    /// Resolves the bare device-prelude path `thread::<name>`.
    ///
    /// Only the two-segment bare path is a builtin; qualified paths such as
    /// `std::thread::*` name host facilities and never match.
    #[must_use]
    pub fn from_segments(segments: &[String]) -> Option<Self> {
        let [head, name] = segments else {
            return None;
        };
        if head != "thread" {
            return None;
        }
        Some(match name.as_str() {
            "global_id" => Self::GlobalId,
            "local_id" => Self::LocalId,
            "block_id" => Self::BlockId,
            "block_dim" => Self::BlockDim,
            "grid_dim" => Self::GridDim,
            "sync" => Self::Sync,
            "fence" => Self::Fence,
            _ => return None,
        })
    }

    /// Spelling of the builtin without the `thread::` prefix.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::GlobalId => "global_id",
            Self::LocalId => "local_id",
            Self::BlockId => "block_id",
            Self::BlockDim => "block_dim",
            Self::GridDim => "grid_dim",
            Self::Sync => "sync",
            Self::Fence => "fence",
        }
    }

    /// Whether the builtin takes the `axis` argument and returns `u32`.
    #[must_use]
    pub fn takes_axis(self) -> bool {
        matches!(
            self,
            Self::GlobalId | Self::LocalId | Self::BlockId | Self::BlockDim | Self::GridDim
        )
    }

    /// Whether the builtin's value varies between threads of one workgroup.
    ///
    /// Global and local thread indices differ per invocation; workgroup
    /// indices and launch dimensions are identical for every thread of a
    /// workgroup, so conditions over them cannot diverge a barrier within
    /// its scope (draft §10.4).
    #[must_use]
    pub fn thread_varying(self) -> bool {
        matches!(self, Self::GlobalId | Self::LocalId)
    }
}

/// Item facts collected by the signature pass and consumed by body checking.
#[derive(Default)]
pub(crate) struct Facts {
    /// Callable signatures in visit order.
    pub signatures: Vec<ItemSignature>,
    /// Signature index of each body-bearing HIR node.
    pub sig_by_hir: BTreeMap<HirId, usize>,
    /// Value-namespace definitions keyed by module path and name.
    pub values: BTreeMap<(Vec<String>, String), ValueDef>,
    /// Struct layouts keyed by module path and name.
    pub structs: BTreeMap<(Vec<String>, String), StructLayout>,
    /// Enum layouts (generics and variant field types) keyed by module path
    /// and name; enums have no fields of their own, so they cannot reuse
    /// [`StructLayout`].
    pub enums: BTreeMap<(Vec<String>, String), EnumLayout>,
    /// Module and name of each type definition identity.
    pub def_modules: BTreeMap<LocalDefId, (Vec<String>, String)>,
    /// Self type of each impl method body.
    pub impl_self: BTreeMap<HirId, Ty>,
    /// Crate-local trait environment.
    pub traits: TraitRegistry,
    /// Signature indices of `const fn` definitions.
    pub const_fns: BTreeSet<usize>,
    /// Type definitions carrying a `derive` attribute.
    pub clone_like: BTreeSet<LocalDefId>,
    /// Device-code attributes keyed by signature index.
    pub device: BTreeMap<usize, DeviceAttr>,
}

/// Checks one crate and collects signatures and diagnostics.
pub(crate) fn check(krate: &HirCrate, sources: Sources<'_>) -> CheckOutput {
    let table = ItemTable::build(krate);
    let traits = trait_env::collect(krate, &table);
    let mut checker = Checker {
        table: &table,
        sources,
        diagnostics: Vec::new(),
        facts: Facts {
            traits,
            ..Facts::default()
        },
    };
    checker.items(&krate.items, &[]);
    checker
        .facts
        .traits
        .report_overlaps(&mut checker.diagnostics);
    let Checker {
        mut diagnostics,
        facts,
        sources,
        table: _,
    } = checker;
    // `proc` templates are collected in their own pass so that calls checked
    // before the definition in source order still see them.
    let proc_inference = body::check_proc_records(krate, &table, &facts, sources);
    let (body_diagnostics, bodies, proc_inference) =
        body::check(krate, &table, &facts, proc_inference, sources);
    diagnostics.extend(body_diagnostics);
    report_proc_recursion(&facts, &bodies, &mut diagnostics);
    let signature_by_hir = facts.sig_by_hir.clone();
    let def_names = facts
        .def_modules
        .iter()
        .map(|(def, (_, name))| (*def, name.clone()))
        .collect();
    CheckOutput {
        signatures: facts.signatures,
        type_definitions: table.into_def_names(),
        bodies,
        signature_by_hir,
        def_names,
        proc_inference,
        device: facts.device,
        diagnostics,
    }
}

/// Reports every `proc` that can reach itself through the body-level call
/// graph.
///
/// The draft requires the `proc` call graph to be acyclic: direct recursion,
/// rings between `proc` items and indirect loops through `fn` items are all
/// compile errors. Body checking has resolved every direct call to a
/// signature index, so the graph is walked as-is.
fn report_proc_recursion(
    facts: &Facts,
    bodies: &[crate::TypedBody],
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut edges: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for body in bodies {
        let Some(&start) = facts.sig_by_hir.get(&body.hir) else {
            continue;
        };
        for (callee, _) in &body.calls {
            edges.entry(start).or_default().insert(*callee);
        }
    }
    for (index, signature) in facts.signatures.iter().enumerate() {
        if signature.kind != CallableKind::Proc {
            continue;
        }
        let mut stack: Vec<usize> = edges
            .get(&index)
            .map(|callees| callees.iter().copied().collect())
            .unwrap_or_default();
        let mut seen = BTreeSet::new();
        let mut recursive = false;
        while let Some(current) = stack.pop() {
            if current == index {
                recursive = true;
                break;
            }
            if !seen.insert(current) {
                continue;
            }
            if let Some(callees) = edges.get(&current) {
                stack.extend(callees.iter().copied());
            }
        }
        if recursive {
            diagnostics.push(
                Diagnostic::error(
                    messages::TY_PROC_RECURSION_CODE,
                    messages::TY_PROC_RECURSION,
                    signature.span,
                )
                .with_arg("name", signature.name.clone()),
            );
        }
    }
}

struct Checker<'a> {
    table: &'a ItemTable,
    sources: Sources<'a>,
    diagnostics: Vec<Diagnostic>,
    facts: Facts,
}

/// Inputs shared by every callable check.
struct CallableInput<'a> {
    module: &'a [String],
    name: &'a str,
    span: Span,
    kind: CallableKind,
    generics: &'a Option<Generics>,
    params: &'a [Param],
    ret: Option<&'a Type>,
    where_clause: Option<&'a WhereClause>,
    parent: Option<&'a GenericParams>,
    omitted_allowed: bool,
    is_const: bool,
    is_async: bool,
}

impl Checker<'_> {
    fn items(&mut self, items: &[HirItem], module: &[String]) {
        for item in items {
            self.item(item, module);
        }
    }

    fn item(&mut self, item: &HirItem, module: &[String]) {
        match &item.kind {
            HirItemKind::Function(function) => {
                let index = self.callable(CallableInput {
                    module,
                    name: &function.name.kind.name,
                    span: function.name.span,
                    kind: CallableKind::Function,
                    is_const: function.qualifiers.is_const,
                    is_async: function.qualifiers.is_async,
                    generics: &function.generics,
                    params: &function.params,
                    ret: function.ret.as_ref(),
                    where_clause: function.where_clause.as_ref(),
                    parent: None,
                    omitted_allowed: false,
                });
                self.facts.sig_by_hir.insert(item.id, index);
                self.facts.values.insert(
                    (module.to_vec(), function.name.kind.name.clone()),
                    ValueDef::Function(index),
                );
                self.check_device(function, index);
                self.check_host_space_signature(function, index);
            }
            HirItemKind::Proc(proc) => {
                let index = self.proc_item(proc, module);
                self.facts.sig_by_hir.insert(item.id, index);
                self.facts.values.insert(
                    (module.to_vec(), proc.name.kind.name.clone()),
                    ValueDef::Function(index),
                );
            }
            HirItemKind::Struct(item) => {
                let generics = build_generics(
                    &item.generics,
                    None,
                    module,
                    self.table,
                    &mut self.diagnostics,
                );
                self.check_where(item.where_clause.as_ref(), module, &generics);
                let layout = self.struct_layout(&item.kind, module, &generics);
                if let Some(def) = self.local_def(module, &item.name.kind.name) {
                    self.facts
                        .def_modules
                        .insert(def, (module.to_vec(), item.name.kind.name.clone()));
                    if self.derives_clone(&item.attrs) {
                        self.facts.clone_like.insert(def);
                    }
                }
                self.facts
                    .structs
                    .insert((module.to_vec(), item.name.kind.name.clone()), layout);
            }
            HirItemKind::Enum(item) => {
                let generics = build_generics(
                    &item.generics,
                    None,
                    module,
                    self.table,
                    &mut self.diagnostics,
                );
                self.check_where(item.where_clause.as_ref(), module, &generics);
                let mut variants = Vec::new();
                for variant in &item.variants {
                    self.check_variant_fields(&variant.kind.fields, module, &generics);
                    variants.push(VariantLayout {
                        name: variant.kind.name.kind.name.clone(),
                        fields: self.variant_field_types(&variant.kind.fields, module, &generics),
                    });
                }
                if let Some(def) = self.local_def(module, &item.name.kind.name) {
                    self.facts
                        .def_modules
                        .insert(def, (module.to_vec(), item.name.kind.name.clone()));
                    if self.derives_clone(&item.attrs) {
                        self.facts.clone_like.insert(def);
                    }
                }
                self.facts.enums.insert(
                    (module.to_vec(), item.name.kind.name.clone()),
                    EnumLayout {
                        generics: generics.clone(),
                        variants,
                    },
                );
                if has_paren_attr(&item.attrs, "repr")
                    && let Some(variant) = item
                        .variants
                        .iter()
                        .find(|variant| !matches!(variant.kind.fields, VariantFields::Unit))
                {
                    self.diagnostics.push(
                        Diagnostic::error(
                            messages::TY_FFI_CODE,
                            messages::TY_FFI_ENUM,
                            variant.span,
                        )
                        .with_arg("name", item.name.kind.name.clone()),
                    );
                }
            }
            HirItemKind::Union(item) => {
                let generics = build_generics(
                    &item.generics,
                    None,
                    module,
                    self.table,
                    &mut self.diagnostics,
                );
                self.check_where(item.where_clause.as_ref(), module, &generics);
                self.check_fields(&item.fields, module, &generics);
            }
            HirItemKind::Trait(item) => {
                let generics = build_generics(
                    &item.generics,
                    None,
                    module,
                    self.table,
                    &mut self.diagnostics,
                );
                self.check_where(item.where_clause.as_ref(), module, &generics);
                if let Some(supertraits) = &item.supertraits {
                    let bounds = supertraits.kind.bounds.clone();
                    self.lower_with(module, &generics, |lower| {
                        lower.check_bounds_lifetimes(&bounds);
                    });
                }
                for trait_item in &item.items {
                    match &trait_item.kind {
                        HirTraitItemKind::Method(method) => {
                            let index = self.callable(CallableInput {
                                module,
                                name: &method.name.kind.name,
                                span: method.name.span,
                                kind: CallableKind::Method,
                                is_const: false,
                                is_async: false,
                                generics: &method.generics,
                                params: &method.params,
                                ret: method.ret.as_ref(),
                                where_clause: method.where_clause.as_ref(),
                                parent: Some(&generics),
                                omitted_allowed: false,
                            });
                            self.facts.sig_by_hir.insert(trait_item.id, index);
                        }
                        HirTraitItemKind::Signature(signature) => {
                            let index = self.callable(CallableInput {
                                module,
                                name: &signature.name.kind.name,
                                span: signature.name.span,
                                kind: CallableKind::Method,
                                is_const: false,
                                is_async: false,
                                generics: &signature.generics,
                                params: &signature.params,
                                ret: signature.ret.as_ref(),
                                where_clause: signature.where_clause.as_ref(),
                                parent: Some(&generics),
                                omitted_allowed: false,
                            });
                            self.facts.sig_by_hir.insert(trait_item.id, index);
                        }
                        HirTraitItemKind::AssocType(assoc) => {
                            self.check_assoc_type_decl(assoc, module, &generics);
                        }
                    }
                }
            }
            HirItemKind::Impl(item) => self.impl_item(item, module),
            HirItemKind::TypeAlias(item) => {
                let generics = build_generics(
                    &item.generics,
                    None,
                    module,
                    self.table,
                    &mut self.diagnostics,
                );
                self.check_where(item.where_clause.as_ref(), module, &generics);
                self.lower_with(module, &generics, |lower| {
                    lower.lower_type(&item.ty);
                });
            }
            HirItemKind::Const(item) => {
                let generics = GenericParams::default();
                let ty = {
                    let mut lower =
                        Lowerer::new(self.table, module, &generics, &mut self.diagnostics)
                            .with_traits(&self.facts.traits);
                    lower.lower_type(&item.ty)
                };
                self.facts.values.insert(
                    (module.to_vec(), item.name.kind.name.clone()),
                    ValueDef::Constant(ty),
                );
            }
            HirItemKind::Static(item) => {
                let generics = GenericParams::default();
                let ty = {
                    let mut lower =
                        Lowerer::new(self.table, module, &generics, &mut self.diagnostics)
                            .with_traits(&self.facts.traits);
                    lower.lower_type(&item.ty)
                };
                self.facts.values.insert(
                    (module.to_vec(), item.name.kind.name.clone()),
                    ValueDef::Static(ty),
                );
            }
            HirItemKind::Module(item) => {
                if let HirModuleBody::Inline(items) = &item.body {
                    let mut path = module.to_vec();
                    path.push(item.name.kind.name.clone());
                    self.items(items, &path);
                }
            }
            HirItemKind::ExternBlock(block) => {
                for extern_item in &block.items {
                    match &extern_item.kind {
                        ExternItemKind::Function(function) => {
                            let no_generics: Option<Generics> = None;
                            let index = self.callable(CallableInput {
                                module,
                                name: &function.name.kind.name,
                                span: function.name.span,
                                kind: CallableKind::ExternFunction,
                                is_const: false,
                                is_async: false,
                                generics: &no_generics,
                                params: &function.params,
                                ret: function.ret.as_ref(),
                                where_clause: None,
                                parent: None,
                                omitted_allowed: false,
                            });
                            self.facts.values.insert(
                                (module.to_vec(), function.name.kind.name.clone()),
                                ValueDef::Function(index),
                            );
                            self.check_extern_signature(function, index);
                        }
                        ExternItemKind::Static(item) => {
                            let generics = GenericParams::default();
                            let ty = {
                                let mut lower = Lowerer::new(
                                    self.table,
                                    module,
                                    &generics,
                                    &mut self.diagnostics,
                                )
                                .with_traits(&self.facts.traits);
                                lower.lower_type(&item.ty)
                            };
                            self.facts.values.insert(
                                (module.to_vec(), item.name.kind.name.clone()),
                                ValueDef::Static(ty),
                            );
                        }
                        ExternItemKind::InnerAttribute(_) => {}
                    }
                }
            }
            HirItemKind::Tag(_)
            | HirItemKind::Use(_)
            | HirItemKind::MacroDef(_)
            | HirItemKind::InnerAttribute(_) => {}
        }
    }

    fn proc_item(&mut self, proc: &HirProc, module: &[String]) -> usize {
        self.callable(CallableInput {
            module,
            name: &proc.name.kind.name,
            span: proc.name.span,
            kind: CallableKind::Proc,
            is_const: false,
            is_async: false,
            generics: &proc.generics,
            params: &proc.params,
            ret: proc.ret.as_ref(),
            where_clause: proc.where_clause.as_ref(),
            parent: None,
            omitted_allowed: true,
        })
    }

    fn callable(&mut self, input: CallableInput<'_>) -> usize {
        let generics = build_generics(
            input.generics,
            input.parent,
            input.module,
            self.table,
            &mut self.diagnostics,
        );
        check_where_clause(
            input.where_clause,
            input.module,
            self.table,
            &generics,
            &self.facts.traits,
            &mut self.diagnostics,
        );
        let mut params = Vec::with_capacity(input.params.len());
        let mut ret;
        {
            let mut lower =
                Lowerer::new(self.table, input.module, &generics, &mut self.diagnostics)
                    .with_traits(&self.facts.traits);
            for param in input.params {
                params.push(lower_param(&mut lower, param, input.omitted_allowed));
            }
            ret = if input.omitted_allowed {
                input.ret.map(|ty| lower.lower_type(ty))
            } else {
                Some(input.ret.map_or(Ty::Unit, |ty| lower.lower_type(ty)))
            };
        }
        let ret_span = input.ret.map_or(input.span, |ty| ty.span);
        elision::resolve(&mut params, &mut ret, ret_span, &mut self.diagnostics);
        let index = self.facts.signatures.len();
        self.facts.signatures.push(ItemSignature {
            name: input.name.to_owned(),
            kind: input.kind,
            is_async: input.is_async,
            module: input.module.to_vec(),
            span: input.span,
            generics,
            params,
            ret,
        });
        if input.is_const {
            self.facts.const_fns.insert(index);
        }
        index
    }

    fn local_def(&self, module: &[String], name: &str) -> Option<LocalDefId> {
        self.table
            .scope(module)
            .and_then(|scope| scope.types.get(name))
            .copied()
    }

    fn check_device(&mut self, function: &HirFunction, index: usize) {
        let kernel = function.attrs.iter().find(|attr| is_attr(attr, "kernel"));
        let device = function.attrs.iter().find(|attr| is_attr(attr, "device"));
        let (kind, attr) = match (kernel, device) {
            (None, None) => return,
            (Some(_), Some(_)) => {
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_DEVICE_FAMILY_CODE,
                        messages::TY_DEVICE_FAMILY,
                        function.name.span,
                    )
                    .with_arg(
                        "detail",
                        "`#[kernel]` and `#[device]` cannot be combined".to_owned(),
                    ),
                );
                return;
            }
            (Some(attr), None) => (DeviceKind::Kernel, attr),
            (None, Some(attr)) => (DeviceKind::Device, attr),
        };
        let family = self.device_family(attr);
        self.facts.device.insert(index, DeviceAttr { kind, family });
        if function.qualifiers.is_async {
            self.diagnostics.push(
                Diagnostic::error(
                    messages::TY_DEVICE_CODE,
                    messages::TY_DEVICE_ASYNC,
                    function.name.span,
                )
                .with_arg("name", function.name.kind.name.clone()),
            );
        }
        let signature = self.facts.signatures[index].clone();
        for (param, sig) in function.params.iter().zip(&signature.params) {
            if let Some(text) = param_ty(sig).and_then(|ty| self.heap_ty(ty)) {
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_DEVICE_CODE,
                        messages::TY_DEVICE_HEAP,
                        param.span,
                    )
                    .with_arg("ty", text),
                );
            }
            if let Some(text) = param_ty(sig).and_then(|ty| self.device_dyn_ty(ty)) {
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_DEVICE_CODE,
                        messages::TY_DEVICE_DYN,
                        param.span,
                    )
                    .with_arg("ty", text),
                );
            }
        }
        if let (Some(ret), Some(ty)) = (function.ret.as_ref(), signature.ret.as_ref()) {
            if let Some(text) = self.heap_ty(ty) {
                self.diagnostics.push(
                    Diagnostic::error(messages::TY_DEVICE_CODE, messages::TY_DEVICE_HEAP, ret.span)
                        .with_arg("ty", text),
                );
            }
            if let Some(text) = self.device_dyn_ty(ty) {
                self.diagnostics.push(
                    Diagnostic::error(messages::TY_DEVICE_CODE, messages::TY_DEVICE_DYN, ret.span)
                        .with_arg("ty", text),
                );
            }
        }
    }

    fn check_host_space_signature(&mut self, function: &HirFunction, index: usize) {
        if has_attr(&function.attrs, "device") || has_attr(&function.attrs, "kernel") {
            return;
        }
        let signature = self.facts.signatures[index].clone();
        for (param, sig) in function.params.iter().zip(&signature.params) {
            if let Some(space) = param_ty(sig).and_then(host_forbidden_ref) {
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_DEVICE_SPACE_CODE,
                        messages::TY_DEVICE_SPACE,
                        param.span,
                    )
                    .with_arg(
                        "detail",
                        format!("host code cannot hold a `&gpu::{space}` reference"),
                    ),
                );
            }
        }
    }

    fn device_family(&mut self, attr: &Attribute) -> Option<Family> {
        match &attr.kind.input {
            None => None,
            Some(AttributeInput::Paren(trees)) => {
                match parse_family_tokens(trees, self.sources, attr.span) {
                    Ok(family) => Some(family),
                    Err((detail, span)) => {
                        self.diagnostics.push(
                            Diagnostic::error(
                                messages::TY_DEVICE_FAMILY_CODE,
                                messages::TY_DEVICE_FAMILY,
                                span,
                            )
                            .with_arg("detail", detail),
                        );
                        None
                    }
                }
            }
            Some(_) => {
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_DEVICE_FAMILY_CODE,
                        messages::TY_DEVICE_FAMILY,
                        attr.span,
                    )
                    .with_arg(
                        "detail",
                        "device attributes accept only `(family = cuda|rocm|vulkan|metal)`"
                            .to_owned(),
                    ),
                );
                None
            }
        }
    }

    fn device_dyn_ty(&self, ty: &Ty) -> Option<String> {
        match ty {
            Ty::Dyn(_) | Ty::ImplTrait(_) => Some(self.ty_text(ty)),
            Ty::Array(inner, _)
            | Ty::Slice(inner)
            | Ty::Ref { inner, .. }
            | Ty::Ptr { inner, .. } => self.device_dyn_ty(inner),
            Ty::Tuple(items) => items.iter().find_map(|item| self.device_dyn_ty(item)),
            Ty::Fn { params, ret } => params
                .iter()
                .find_map(|param| self.device_dyn_ty(param))
                .or_else(|| self.device_dyn_ty(ret)),
            Ty::Adt { args, .. } | Ty::External { args, .. } => {
                args.iter().find_map(|arg| match arg {
                    GenericArgTy::Type(ty) => self.device_dyn_ty(ty),
                    _ => None,
                })
            }
            _ => None,
        }
    }

    fn check_extern_signature(&mut self, function: &ExternFunction, index: usize) {
        let signature = self.facts.signatures[index].clone();
        for (param, sig) in function.params.iter().zip(&signature.params) {
            if let Some(text) = param_ty(sig).and_then(|ty| self.ffi_unsafe_ty(ty)) {
                self.diagnostics.push(
                    Diagnostic::error(messages::TY_FFI_CODE, messages::TY_FFI_TYPE, param.span)
                        .with_arg("ty", text),
                );
            }
        }
        if let (Some(ret), Some(ty)) = (function.ret.as_ref(), signature.ret.as_ref())
            && let Some(text) = self.ffi_unsafe_ty(ty)
        {
            self.diagnostics.push(
                Diagnostic::error(messages::TY_FFI_CODE, messages::TY_FFI_TYPE, ret.span)
                    .with_arg("ty", text),
            );
        }
    }

    fn heap_ty(&self, ty: &Ty) -> Option<String> {
        match ty {
            Ty::Vec(_) | Ty::String => Some(self.ty_text(ty)),
            Ty::External { path, .. }
                if matches!(path.last().map(String::as_str), Some("Box" | "Rc" | "Arc")) =>
            {
                Some(self.ty_text(ty))
            }
            Ty::Array(inner, _)
            | Ty::Slice(inner)
            | Ty::Ref { inner, .. }
            | Ty::Ptr { inner, .. } => self.heap_ty(inner),
            Ty::Tuple(items) => items.iter().find_map(|item| self.heap_ty(item)),
            Ty::Fn { params, ret } => params
                .iter()
                .find_map(|param| self.heap_ty(param))
                .or_else(|| self.heap_ty(ret)),
            Ty::Adt { args, .. } | Ty::External { args, .. } => {
                args.iter().find_map(|arg| match arg {
                    GenericArgTy::Type(ty) => self.heap_ty(ty),
                    _ => None,
                })
            }
            _ => None,
        }
    }

    fn ffi_unsafe_ty(&self, ty: &Ty) -> Option<String> {
        match ty {
            Ty::Str
            | Ty::String
            | Ty::Vec(_)
            | Ty::Slice(_)
            | Ty::Ref { .. }
            | Ty::Dyn(_)
            | Ty::ImplTrait(_)
            | Ty::Tuple(_) => Some(self.ty_text(ty)),
            _ => None,
        }
    }

    fn ty_text(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => "()".to_owned(),
            Ty::Never => "!".to_owned(),
            Ty::Bool => "bool".to_owned(),
            Ty::Char => "char".to_owned(),
            Ty::Int(int) => int_text(*int).to_owned(),
            Ty::Uint(uint) => uint_text(*uint).to_owned(),
            Ty::Float(float) => float_text(*float).to_owned(),
            Ty::Str => "str".to_owned(),
            Ty::String => "String".to_owned(),
            Ty::Vec(inner) => format!("Vec<{}>", self.ty_text(inner)),
            Ty::Slice(inner) => format!("[{}]", self.ty_text(inner)),
            Ty::Array(inner, _) => format!("[{}; _]", self.ty_text(inner)),
            Ty::Tuple(items) => {
                let parts: Vec<String> = items.iter().map(|item| self.ty_text(item)).collect();
                format!("({})", parts.join(", "))
            }
            Ty::Ref { mutable, inner, .. } => format!(
                "&{}{}",
                if *mutable { "mut " } else { "" },
                self.ty_text(inner)
            ),
            Ty::Ptr { mutable, inner } => format!(
                "*{} {}",
                if *mutable { "mut" } else { "const" },
                self.ty_text(inner)
            ),
            Ty::Fn { .. } => "fn(..)".to_owned(),
            Ty::Dyn(_) => "dyn Trait".to_owned(),
            Ty::ImplTrait(_) => "impl Trait".to_owned(),
            Ty::Param { name, .. } => name.clone(),
            Ty::SelfType => "Self".to_owned(),
            Ty::Adt { def, .. } => self
                .facts
                .def_modules
                .get(def)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| "..".to_owned()),
            Ty::External { path, .. } => path.join("::"),
            Ty::Projection { assoc, .. } => assoc.clone(),
            Ty::Infer(_) => "_".to_owned(),
            Ty::Error => "<error>".to_owned(),
        }
    }

    fn impl_item(&mut self, item: &HirImpl, module: &[String]) {
        let generics = build_generics(
            &item.generics,
            None,
            module,
            self.table,
            &mut self.diagnostics,
        );
        self.check_where(item.where_clause.as_ref(), module, &generics);
        let self_ty = {
            let mut lower = Lowerer::new(self.table, module, &generics, &mut self.diagnostics)
                .with_traits(&self.facts.traits);
            lower.lower_type(&item.self_ty)
        };
        if let Some(trait_path) = &item.trait_path {
            let bounded = item.where_clause.is_some()
                || generics.types.iter().any(|param| param.bounds.is_some());
            self.facts.traits.record_impl(
                self.table,
                module,
                trait_path,
                &self_ty,
                bounded,
                item.self_ty.span,
            );
        }
        for impl_item in &item.items {
            match &impl_item.kind {
                HirImplItemKind::Method(method) => {
                    let index = self.callable(CallableInput {
                        module,
                        name: &method.name.kind.name,
                        span: method.name.span,
                        kind: CallableKind::Method,
                        is_const: method.qualifiers.is_const,
                        is_async: method.qualifiers.is_async,
                        generics: &method.generics,
                        params: &method.params,
                        ret: method.ret.as_ref(),
                        where_clause: method.where_clause.as_ref(),
                        parent: Some(&generics),
                        omitted_allowed: false,
                    });
                    self.facts.sig_by_hir.insert(impl_item.id, index);
                    self.facts.impl_self.insert(impl_item.id, self_ty.clone());
                }
                HirImplItemKind::AssocType(assoc) => {
                    self.check_where(assoc.where_clause.as_ref(), module, &generics);
                    self.lower_with(module, &generics, |lower| {
                        lower.lower_type(&assoc.ty);
                    });
                }
            }
        }
    }

    fn struct_layout(
        &mut self,
        kind: &StructKind,
        module: &[String],
        generics: &GenericParams,
    ) -> StructLayout {
        let mut layout = StructLayout {
            generics: generics.clone(),
            fields: BTreeMap::new(),
            tuple: Vec::new(),
        };
        let mut lower = Lowerer::new(self.table, module, generics, &mut self.diagnostics)
            .with_traits(&self.facts.traits);
        match kind {
            StructKind::Named(fields) => {
                for field in fields {
                    let ty = lower.lower_type(&field.kind.ty);
                    layout.fields.insert(field.kind.name.kind.name.clone(), ty);
                }
            }
            StructKind::Tuple(fields) => {
                for field in fields {
                    layout.tuple.push(lower.lower_type(&field.kind.ty));
                }
            }
            StructKind::Unit => {}
        }
        layout
    }

    /// Lowers the field types of one enum variant in declaration order.
    fn variant_field_types(
        &mut self,
        fields: &VariantFields,
        module: &[String],
        generics: &GenericParams,
    ) -> VariantFieldLayout {
        let mut lower = Lowerer::new(self.table, module, generics, &mut self.diagnostics)
            .with_traits(&self.facts.traits);
        match fields {
            VariantFields::Unit => VariantFieldLayout::Unit,
            VariantFields::Tuple(fields) => VariantFieldLayout::Tuple(
                fields
                    .iter()
                    .map(|field| lower.lower_type(&field.kind.ty))
                    .collect(),
            ),
            VariantFields::Struct(fields) => VariantFieldLayout::Named(
                fields
                    .iter()
                    .map(|field| {
                        (
                            field.kind.name.kind.name.clone(),
                            lower.lower_type(&field.kind.ty),
                        )
                    })
                    .collect(),
            ),
        }
    }

    /// Returns whether a `derive` attribute requests `Clone` or `Copy`
    /// (implementing `Copy` implies a trivial `Clone`).
    fn derives_clone(&self, attrs: &[Attribute]) -> bool {
        attrs.iter().any(|attr| {
            if !matches!(attr_segments(attr).as_deref(), Some([only]) if only == "derive") {
                return false;
            }
            let Some(AttributeInput::Paren(trees)) = &attr.kind.input else {
                return false;
            };
            trees.iter().any(|tree| match tree {
                TokenTree::Token(token) if matches!(token.kind, TokenKind::Ident) => {
                    matches!(self.sources.text(token.span), "Clone" | "Copy")
                }
                _ => false,
            })
        })
    }

    fn check_assoc_type_decl(
        &mut self,
        assoc: &AssocTypeDecl,
        module: &[String],
        generics: &GenericParams,
    ) {
        if let Some(bounds) = &assoc.bounds {
            let bounds = bounds.kind.bounds.clone();
            self.lower_with(module, generics, |lower| {
                lower.check_bounds_lifetimes(&bounds);
            });
        }
        self.check_where(assoc.where_clause.as_ref(), module, generics);
    }

    fn check_variant_fields(
        &mut self,
        fields: &VariantFields,
        module: &[String],
        generics: &GenericParams,
    ) {
        match fields {
            VariantFields::Unit => {}
            VariantFields::Tuple(fields) => self.check_tuple_fields(fields, module, generics),
            VariantFields::Struct(fields) => self.check_fields(fields, module, generics),
        }
    }

    fn check_fields(&mut self, fields: &[Field], module: &[String], generics: &GenericParams) {
        self.lower_with(module, generics, |lower| {
            for field in fields {
                lower.lower_type(&field.kind.ty);
            }
        });
    }

    fn check_tuple_fields(
        &mut self,
        fields: &[TupleField],
        module: &[String],
        generics: &GenericParams,
    ) {
        self.lower_with(module, generics, |lower| {
            for field in fields {
                lower.lower_type(&field.kind.ty);
            }
        });
    }

    fn check_where(
        &mut self,
        where_clause: Option<&WhereClause>,
        module: &[String],
        generics: &GenericParams,
    ) {
        check_where_clause(
            where_clause,
            module,
            self.table,
            generics,
            &self.facts.traits,
            &mut self.diagnostics,
        );
    }

    fn lower_with(
        &mut self,
        module: &[String],
        generics: &GenericParams,
        check: impl FnOnce(&mut Lowerer<'_>),
    ) {
        let mut lower = Lowerer::new(self.table, module, generics, &mut self.diagnostics)
            .with_traits(&self.facts.traits);
        check(&mut lower);
    }
}

fn lower_param(lower: &mut Lowerer<'_>, param: &Param, omitted_allowed: bool) -> ParamSignature {
    let span = param.span;
    match &param.kind {
        ParamKind::Receiver(receiver) => ParamSignature {
            span,
            kind: ParamSig::Receiver {
                by_ref: receiver.by_ref,
                mutable: receiver.mutable,
                ty: receiver_type(lower, receiver),
            },
        },
        ParamKind::Typed { ty: Some(ty), .. } => ParamSignature {
            span,
            kind: ParamSig::Typed(lower.lower_type(ty)),
        },
        ParamKind::Typed { ty: None, .. } => {
            if !omitted_allowed {
                lower.report_missing_annotation(span);
            }
            ParamSignature {
                span,
                kind: ParamSig::Omitted,
            }
        }
    }
}

fn receiver_type(lower: &mut Lowerer<'_>, receiver: &SelfReceiver) -> Ty {
    if receiver.by_ref {
        let region = lower.lower_lifetime_opt(receiver.lifetime.as_ref());
        Ty::Ref {
            region,
            mutable: receiver.mutable,
            inner: Box::new(Ty::SelfType),
        }
    } else {
        Ty::SelfType
    }
}

fn build_generics(
    generics: &Option<Generics>,
    parent: Option<&GenericParams>,
    module: &[String],
    table: &ItemTable,
    diagnostics: &mut Vec<Diagnostic>,
) -> GenericParams {
    let mut params = parent.cloned().unwrap_or_default();
    let Some(generics) = generics else {
        return params;
    };
    let mut lifetime_names: BTreeSet<String> = params.lifetimes.iter().cloned().collect();
    let mut value_names: BTreeSet<String> = params
        .types
        .iter()
        .map(|param| param.name.clone())
        .chain(params.consts.iter().map(|param| param.name.clone()))
        .collect();
    let mut const_types: Vec<(usize, &Type)> = Vec::new();
    for param in &generics.kind.params {
        match &param.kind {
            GenericParamKind::Lifetime { name, .. } => {
                let key = name.kind.name.clone();
                if !lifetime_names.insert(key.clone()) {
                    report_duplicate_generic(diagnostics, param.span, &key);
                    continue;
                }
                params.lifetimes.push(key);
            }
            GenericParamKind::Type { name, bounds, .. } => {
                let key = name.kind.name.clone();
                if !value_names.insert(key.clone()) {
                    report_duplicate_generic(diagnostics, param.span, &key);
                    continue;
                }
                params.types.push(TypeParam {
                    name: key,
                    bounds: bounds.clone(),
                });
            }
            GenericParamKind::Const { name, ty, .. } => {
                let key = name.kind.name.clone();
                if !value_names.insert(key.clone()) {
                    report_duplicate_generic(diagnostics, param.span, &key);
                    continue;
                }
                const_types.push((params.consts.len(), ty));
                params.consts.push(ConstParam {
                    name: key,
                    ty: Ty::Error,
                });
            }
        }
    }
    for (index, ty) in const_types {
        let lowered = {
            let mut lower = Lowerer::new(table, module, &params, &mut *diagnostics);
            lower.lower_type(ty)
        };
        params.consts[index].ty = lowered;
    }
    for param in &generics.kind.params {
        match &param.kind {
            GenericParamKind::Lifetime { bounds, .. } => {
                for bound in bounds {
                    check_lifetime_name(bound, &params, diagnostics);
                }
            }
            GenericParamKind::Type {
                bounds: Some(bounds),
                ..
            } => {
                for bound in &bounds.kind.bounds {
                    if let Bound::Lifetime(lifetime) = bound {
                        check_lifetime_name(lifetime, &params, diagnostics);
                    }
                }
            }
            GenericParamKind::Type { bounds: None, .. } | GenericParamKind::Const { .. } => {}
        }
    }
    params
}

fn report_duplicate_generic(diagnostics: &mut Vec<Diagnostic>, span: Span, name: &str) {
    diagnostics.push(
        Diagnostic::error(messages::TY_CODE, messages::TY_DUPLICATE_GENERIC, span)
            .with_arg("name", name.to_owned()),
    );
}

fn check_lifetime_name(
    lifetime: &Lifetime,
    generics: &GenericParams,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let name = lifetime.kind.name.as_str();
    if name == "static" || name == "_" || generics.has_lifetime(name) {
        return;
    }
    diagnostics.push(
        Diagnostic::error(
            messages::TY_CODE,
            messages::TY_UNKNOWN_LIFETIME,
            lifetime.span,
        )
        .with_arg("name", name.to_owned()),
    );
}

fn check_where_clause(
    where_clause: Option<&WhereClause>,
    module: &[String],
    table: &ItemTable,
    generics: &GenericParams,
    traits: &TraitRegistry,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(where_clause) = where_clause else {
        return;
    };
    for predicate in &where_clause.kind.predicates {
        match &predicate.kind {
            WherePredicateKind::Lifetime { lifetime, bounds } => {
                check_lifetime_name(lifetime, generics, diagnostics);
                for bound in bounds {
                    check_lifetime_name(bound, generics, diagnostics);
                }
            }
            WherePredicateKind::Type { ty, bounds } => {
                let mut lower =
                    Lowerer::new(table, module, generics, &mut *diagnostics).with_traits(traits);
                lower.lower_type(ty);
                lower.check_bounds_lifetimes(&bounds.kind.bounds);
            }
        }
    }
}

fn attr_segments(attr: &Attribute) -> Option<Vec<String>> {
    let kind = &attr.kind.path.kind;
    if kind.leading_colon || kind.segments.is_empty() {
        return None;
    }
    let mut names = Vec::with_capacity(kind.segments.len());
    for segment in &kind.segments {
        match &segment.kind {
            PathIdentKind::Ident(name) => names.push(name.clone()),
            _ => return None,
        }
    }
    Some(names)
}

fn parse_family_tokens(
    trees: &[TokenTree],
    sources: Sources<'_>,
    fallback: Span,
) -> Result<Family, (String, Span)> {
    let mut tokens = trees.iter();
    let Some(TokenTree::Token(name_token)) = tokens.next() else {
        return Err((
            "expected `family = cuda|rocm|vulkan|metal`".to_owned(),
            fallback,
        ));
    };
    if !matches!(name_token.kind, TokenKind::Ident) {
        return Err((
            "expected `family` in the device attribute".to_owned(),
            name_token.span,
        ));
    }
    let key = sources.text(name_token.span);
    if key != "family" {
        return Err((
            format!(
                "unsupported device attribute argument `{key}`; write `family = cuda|rocm|vulkan|metal`"
            ),
            name_token.span,
        ));
    }
    let Some(TokenTree::Token(eq_token)) = tokens.next() else {
        return Err(("expected `=` after `family`".to_owned(), name_token.span));
    };
    if !matches!(eq_token.kind, TokenKind::Punct(Punct::Eq)) {
        return Err(("expected `=` after `family`".to_owned(), eq_token.span));
    }
    let Some(TokenTree::Token(value_token)) = tokens.next() else {
        return Err((
            "expected a device family name after `=`".to_owned(),
            eq_token.span,
        ));
    };
    if !matches!(value_token.kind, TokenKind::Ident) {
        return Err((
            "expected a device family identifier (cuda, rocm, vulkan or metal)".to_owned(),
            value_token.span,
        ));
    }
    if tokens.next().is_some() {
        return Err((
            "unexpected tokens after the device family name".to_owned(),
            value_token.span,
        ));
    }
    let name = sources.text(value_token.span);
    match name {
        "cuda" => Ok(Family::Cuda),
        "rocm" => Ok(Family::Rocm),
        "vulkan" => Ok(Family::Vulkan),
        "metal" => Ok(Family::Metal),
        _ => Err((
            format!("unknown device family `{name}`; expected cuda, rocm, vulkan or metal"),
            value_token.span,
        )),
    }
}

fn is_attr(attr: &Attribute, name: &str) -> bool {
    attr_segments(attr)
        .as_deref()
        .is_some_and(|segments| segments.len() == 1 && segments[0] == name)
}

fn has_attr(attrs: &[Attribute], name: &str) -> bool {
    attrs
        .iter()
        .any(|attr| matches!(attr_segments(attr).as_deref(), Some([only]) if only == name))
}

fn has_paren_attr(attrs: &[Attribute], name: &str) -> bool {
    attrs.iter().any(|attr| {
        matches!(attr_segments(attr).as_deref(), Some([only]) if only == name)
            && matches!(attr.kind.input, Some(AttributeInput::Paren(_)))
    })
}

fn param_ty(signature: &ParamSignature) -> Option<&Ty> {
    match &signature.kind {
        ParamSig::Receiver { ty, .. } | ParamSig::Typed(ty) => Some(ty),
        ParamSig::Omitted => None,
    }
}

fn host_forbidden_ref(ty: &Ty) -> Option<&'static str> {
    let Ty::Ref { inner, .. } = ty else {
        return None;
    };
    let Ty::External { path, .. } = &**inner else {
        return None;
    };
    match path.as_slice() {
        [gpu, name] if gpu == "gpu" && name == "Shared" => Some("Shared"),
        [gpu, name] if gpu == "gpu" && name == "Constant" => Some("Constant"),
        [name] if name == "Shared" => Some("Shared"),
        [name] if name == "Constant" => Some("Constant"),
        _ => None,
    }
}

fn int_text(int: crate::ty::IntTy) -> &'static str {
    match int {
        crate::ty::IntTy::I8 => "i8",
        crate::ty::IntTy::I16 => "i16",
        crate::ty::IntTy::I32 => "i32",
        crate::ty::IntTy::I64 => "i64",
        crate::ty::IntTy::I128 => "i128",
        crate::ty::IntTy::Isize => "isize",
    }
}

fn uint_text(uint: crate::ty::UintTy) -> &'static str {
    match uint {
        crate::ty::UintTy::U8 => "u8",
        crate::ty::UintTy::U16 => "u16",
        crate::ty::UintTy::U32 => "u32",
        crate::ty::UintTy::U64 => "u64",
        crate::ty::UintTy::U128 => "u128",
        crate::ty::UintTy::Usize => "usize",
    }
}

fn float_text(float: crate::ty::FloatTy) -> &'static str {
    match float {
        crate::ty::FloatTy::F16 => "f16",
        crate::ty::FloatTy::F32 => "f32",
        crate::ty::FloatTy::F64 => "f64",
    }
}
