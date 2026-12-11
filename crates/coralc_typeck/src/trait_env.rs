//! Collection and queries for the crate-local trait environment.
//!
//! Traits are collected before any type is lowered so that `dyn Trait` uses
//! can be validated for object safety during lowering. Impl headers are
//! recorded by the signature pass once their self types are lowered.

use std::collections::BTreeSet;

use coralc_ast::generics::{Bound, GenericParamKind};
use coralc_ast::items::ParamKind;
use coralc_ast::path::{PathIdentKind, TypePath, TypePathKind};
use coralc_diag::{Diagnostic, messages};
use coralc_hir::hir::{HirCrate, HirItem, HirItemKind, HirModuleBody, HirTraitItemKind};
use coralc_span::Span;
use coralc_trait::{ImplDef, MethodInfo, ObjectSafetyIssue, TraitDef, TraitEnv, TypeShape};

use crate::env::{ItemTable, Lookup};
use crate::ty::{FloatTy, GenericArgTy, IntTy, Ty, UintTy};

/// Crate-local traits and impls.
#[derive(Clone, Debug, Default)]
pub(crate) struct TraitRegistry {
    /// Trait environment queried by the solver.
    pub env: TraitEnv,
    /// Identities of local trait definitions.
    trait_ids: BTreeSet<u32>,
}

/// Collects trait definitions reachable from the crate root.
pub(crate) fn collect(krate: &HirCrate, table: &ItemTable) -> TraitRegistry {
    let mut registry = TraitRegistry::default();
    collect_items(&krate.items, &[], table, &mut registry);
    registry
}

fn collect_items(
    items: &[HirItem],
    module: &[String],
    table: &ItemTable,
    registry: &mut TraitRegistry,
) {
    for item in items {
        match &item.kind {
            HirItemKind::Trait(item) => {
                let Some(def) = table
                    .scope(module)
                    .and_then(|scope| scope.types.get(&item.name.kind.name))
                    .copied()
                else {
                    continue;
                };
                let mut methods = Vec::new();
                for member in &item.items {
                    match &member.kind {
                        HirTraitItemKind::Method(method) => {
                            methods.push(method_info(
                                &method.name.kind.name,
                                &method.generics,
                                &method.params,
                            ));
                        }
                        HirTraitItemKind::Signature(signature) => {
                            methods.push(method_info(
                                &signature.name.kind.name,
                                &signature.generics,
                                &signature.params,
                            ));
                        }
                        HirTraitItemKind::AssocType(_) => {}
                    }
                }
                registry.env.traits.insert(
                    def.get(),
                    TraitDef {
                        name: item.name.kind.name.clone(),
                        methods,
                    },
                );
                registry.trait_ids.insert(def.get());
            }
            HirItemKind::Module(item) => {
                if let HirModuleBody::Inline(items) = &item.body {
                    let mut path = module.to_vec();
                    path.push(item.name.kind.name.clone());
                    collect_items(items, &path, table, registry);
                }
            }
            _ => {}
        }
    }
}

fn method_info(
    name: &str,
    generics: &Option<coralc_ast::generics::Generics>,
    params: &[coralc_ast::items::Param],
) -> MethodInfo {
    let own_generics = generics.as_ref().is_some_and(|generics| {
        generics.kind.params.iter().any(|param| {
            matches!(
                param.kind,
                GenericParamKind::Type { .. } | GenericParamKind::Const { .. }
            )
        })
    });
    let self_by_value = params.iter().any(|param| {
        matches!(
            &param.kind,
            ParamKind::Receiver(receiver) if !receiver.by_ref
        )
    });
    MethodInfo {
        name: name.to_owned(),
        own_generics,
        self_by_value,
    }
}

impl TraitRegistry {
    /// Resolves a trait path written in `module` to a local trait identity.
    pub(crate) fn resolve_trait(
        &self,
        table: &ItemTable,
        module: &[String],
        path: &TypePath,
    ) -> Option<u32> {
        let TypePathKind::Plain {
            leading_colon,
            segments,
        } = &path.kind
        else {
            return None;
        };
        if *leading_colon || segments.is_empty() {
            return None;
        }
        let names: Vec<String> = segments
            .iter()
            .map(|segment| segment_name(&segment.kind.ident.kind))
            .collect();
        if matches!(names.first().map(String::as_str), Some("Self")) {
            return None;
        }
        let (base, rest) = match names.first().map(String::as_str) {
            Some("crate") => (Vec::new(), &names[1..]),
            Some("self") => (module.to_vec(), &names[1..]),
            Some("super") => {
                let mut base = module.to_vec();
                let mut index = 0;
                while index < names.len() && names[index] == "super" {
                    base.pop();
                    index += 1;
                }
                (base, &names[index..])
            }
            _ => (module.to_vec(), names.as_slice()),
        };
        if rest.is_empty() {
            return None;
        }
        let Lookup::Def(def) = table.lookup_qualified(&base, rest) else {
            return None;
        };
        let id = def.get();
        self.trait_ids.contains(&id).then_some(id)
    }

    /// Records one trait impl header.
    pub(crate) fn record_impl(
        &mut self,
        table: &ItemTable,
        module: &[String],
        trait_path: &TypePath,
        self_ty: &Ty,
        has_where: bool,
        span: Span,
    ) {
        let Some(trait_id) = self.resolve_trait(table, module, trait_path) else {
            return;
        };
        self.env.impls.push(ImplDef {
            trait_id,
            self_ty: to_shape(self_ty),
            has_where,
            span,
        });
    }

    /// Emits diagnostics for unifiable impl headers.
    pub(crate) fn report_overlaps(&self, diagnostics: &mut Vec<Diagnostic>) {
        for overlap in self.env.overlapping_impls() {
            let later = &self.env.impls[overlap.second];
            let name = self
                .env
                .traits
                .get(&later.trait_id)
                .map(|definition| definition.name.clone())
                .unwrap_or_default();
            diagnostics.push(
                Diagnostic::error(
                    messages::TY_OVERLAP_CODE,
                    messages::TY_IMPL_OVERLAP,
                    later.span,
                )
                .with_arg("trait", name),
            );
        }
    }

    /// Validates `dyn` bounds for object safety.
    pub(crate) fn check_dyn_bounds(
        &self,
        table: &ItemTable,
        module: &[String],
        bounds: &[Bound],
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        for bound in bounds {
            let Bound::Trait {
                questioned: false,
                path,
            } = bound
            else {
                continue;
            };
            let Some(trait_id) = self.resolve_trait(table, module, path) else {
                continue;
            };
            let Some(definition) = self.env.traits.get(&trait_id) else {
                continue;
            };
            let (message, method) = match self.env.object_safety(trait_id) {
                Some(ObjectSafetyIssue::GenericMethod(method)) => {
                    (messages::TY_OBJECT_SAFE_GENERIC, method)
                }
                Some(ObjectSafetyIssue::ByValueSelf(method)) => {
                    (messages::TY_OBJECT_SAFE_BY_VALUE, method)
                }
                None => continue,
            };
            diagnostics.push(
                Diagnostic::error(messages::TY_OBJECT_SAFETY_CODE, message, path.span)
                    .with_arg("trait", definition.name.clone())
                    .with_arg("method", method),
            );
        }
    }
}

/// Lowers a checked type into the solver's structural representation.
pub(crate) fn to_shape(ty: &Ty) -> TypeShape {
    match ty {
        Ty::Unit => TypeShape::Unit,
        Ty::Never => TypeShape::Never,
        Ty::Bool => TypeShape::Bool,
        Ty::Char => TypeShape::Char,
        Ty::Int(int) => TypeShape::Int(int_name(*int).to_owned()),
        Ty::Uint(uint) => TypeShape::Uint(uint_name(*uint).to_owned()),
        Ty::Float(float) => TypeShape::Float(float_name(*float).to_owned()),
        Ty::Str => TypeShape::Str,
        Ty::String => TypeShape::String,
        Ty::Vec(inner) => TypeShape::Vec(Box::new(to_shape(inner))),
        Ty::Slice(inner) => TypeShape::Slice(Box::new(to_shape(inner))),
        Ty::Array(inner, _) => TypeShape::Array(Box::new(to_shape(inner))),
        Ty::Tuple(items) => TypeShape::Tuple(items.iter().map(to_shape).collect()),
        Ty::Ref { inner, .. } => TypeShape::Ref(Box::new(to_shape(inner))),
        Ty::Ptr { inner, .. } => TypeShape::Ptr(Box::new(to_shape(inner))),
        Ty::Fn { params, ret } => TypeShape::Fn {
            params: params.iter().map(to_shape).collect(),
            ret: Box::new(to_shape(ret)),
        },
        Ty::Dyn(_) => TypeShape::Dyn,
        Ty::ImplTrait(_) => TypeShape::ImplTrait,
        Ty::Param { index, .. } => TypeShape::Param(*index),
        Ty::SelfType => TypeShape::SelfType,
        Ty::Adt { def, args } => TypeShape::Adt {
            def: def.get(),
            args: type_args(args),
        },
        Ty::External { path, args } => TypeShape::External {
            path: path.clone(),
            args: type_args(args),
        },
        Ty::Projection { .. } => TypeShape::Projection,
        Ty::Infer(id) => TypeShape::Infer(*id),
        Ty::Error => TypeShape::Error,
    }
}

fn type_args(args: &[GenericArgTy]) -> Vec<TypeShape> {
    args.iter()
        .filter_map(|arg| match arg {
            GenericArgTy::Type(ty) => Some(to_shape(ty)),
            _ => None,
        })
        .collect()
}

fn segment_name(ident: &PathIdentKind) -> String {
    match ident {
        PathIdentKind::Ident(name) => name.clone(),
        PathIdentKind::SelfValue => "self".to_owned(),
        PathIdentKind::SelfType => "Self".to_owned(),
        PathIdentKind::Crate => "crate".to_owned(),
        PathIdentKind::Super => "super".to_owned(),
    }
}

fn int_name(int: IntTy) -> &'static str {
    match int {
        IntTy::I8 => "i8",
        IntTy::I16 => "i16",
        IntTy::I32 => "i32",
        IntTy::I64 => "i64",
        IntTy::I128 => "i128",
        IntTy::Isize => "isize",
    }
}

fn uint_name(uint: UintTy) -> &'static str {
    match uint {
        UintTy::U8 => "u8",
        UintTy::U16 => "u16",
        UintTy::U32 => "u32",
        UintTy::U64 => "u64",
        UintTy::U128 => "u128",
        UintTy::Usize => "usize",
    }
}

fn float_name(float: FloatTy) -> &'static str {
    match float {
        FloatTy::F16 => "f16",
        FloatTy::F32 => "f32",
        FloatTy::F64 => "f64",
    }
}
