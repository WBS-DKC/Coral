//! Signature-level region validation.
//!
//! A named lifetime that appears in the return type must be captured by some
//! parameter; otherwise the returned reference is not tied to any input and
//! could dangle (E-TY-009). Elided regions are completed by the elision pass
//! before this stage and need no check.

use std::collections::BTreeSet;

use coralc_diag::{Diagnostic, messages};
use coralc_typeck::{CheckOutput, GenericArgTy, ParamSig, Region, Ty};

/// Checks every declared signature and reports one diagnostic per signature
/// whose return type names an uncaptured lifetime.
#[must_use]
pub(crate) fn check(checked: &CheckOutput) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for signature in &checked.signatures {
        let Some(ret) = &signature.ret else {
            continue;
        };
        let mut missing = BTreeSet::new();
        collect(ret, &mut missing);
        if missing.is_empty() {
            continue;
        }
        for param in &signature.params {
            let ty = match &param.kind {
                ParamSig::Receiver { ty, .. } | ParamSig::Typed(ty) => ty,
                ParamSig::Omitted => continue,
            };
            let mut input = BTreeSet::new();
            collect(ty, &mut input);
            missing.retain(|name| !input.contains(name));
            if missing.is_empty() {
                break;
            }
        }
        if let Some(name) = missing.into_iter().next() {
            diagnostics.push(
                Diagnostic::error(
                    messages::TY_RETURN_REGION_CODE,
                    messages::TY_RETURN_REGION,
                    signature.span,
                )
                .with_arg("lifetime", name),
            );
        }
    }
    diagnostics
}

fn collect(ty: &Ty, out: &mut BTreeSet<String>) {
    match ty {
        Ty::Ref { region, inner, .. } => {
            if let Region::Named(name) = region {
                out.insert(name.clone());
            }
            collect(inner, out);
        }
        Ty::Vec(inner) | Ty::Slice(inner) | Ty::Array(inner, _) | Ty::Ptr { inner, .. } => {
            collect(inner, out);
        }
        Ty::Tuple(items) | Ty::Fn { params: items, .. } => {
            for item in items {
                collect(item, out);
            }
            if let Ty::Fn { ret, .. } = ty {
                collect(ret, out);
            }
        }
        Ty::Adt { args, .. } | Ty::External { args, .. } => {
            for arg in args {
                match arg {
                    GenericArgTy::Type(ty) => collect(ty, out),
                    GenericArgTy::Region(Region::Named(name)) => {
                        out.insert(name.clone());
                    }
                    GenericArgTy::Assoc { ty, .. } => collect(ty, out),
                    GenericArgTy::Region(_) | GenericArgTy::Const(_) => {}
                }
            }
        }
        Ty::Projection { self_ty, .. } => collect(self_ty, out),
        Ty::Unit
        | Ty::Never
        | Ty::Bool
        | Ty::Char
        | Ty::Int(_)
        | Ty::Uint(_)
        | Ty::Float(_)
        | Ty::Str
        | Ty::String
        | Ty::Dyn(_)
        | Ty::ImplTrait(_)
        | Ty::Param { .. }
        | Ty::SelfType
        | Ty::Infer(_)
        | Ty::Error => {}
    }
}
