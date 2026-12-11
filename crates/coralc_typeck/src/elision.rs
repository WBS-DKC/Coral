//! Lifetime elision for item signatures.
//!
//! Every elided input lifetime becomes its own anonymous parameter. Elided
//! output lifetimes then take the receiver region when the callable takes
//! `&self`, otherwise the single input region, otherwise elision fails with
//! `E-TY-018`.

use coralc_diag::{Diagnostic, messages};
use coralc_span::Span;

use crate::ty::{GenericArgTy, Region, Ty};
use crate::{ParamSig, ParamSignature};

/// Resolves elided lifetimes in one callable signature.
pub(crate) fn resolve(
    params: &mut [ParamSignature],
    ret: &mut Option<Ty>,
    span: Span,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut counter = 0;
    let mut input_regions = Vec::new();
    for param in params.iter_mut() {
        let ty = match &mut param.kind {
            ParamSig::Receiver { ty, .. } | ParamSig::Typed(ty) => ty,
            ParamSig::Omitted => continue,
        };
        number_elided(ty, &mut counter);
        collect_regions(ty, &mut input_regions);
    }
    let Some(ret_ty) = ret.as_mut() else {
        return;
    };
    if !contains_elided(ret_ty) {
        return;
    }
    let output_start = counter;
    number_elided(ret_ty, &mut counter);

    let source = receiver_region(params).or_else(|| {
        let mut distinct = Vec::new();
        for region in &input_regions {
            if !distinct.iter().any(|existing| existing == region) {
                distinct.push(region.clone());
            }
        }
        match distinct.as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        }
    });
    match source {
        Some(source) => replace_anonymous_from(ret_ty, output_start, &source),
        None => diagnostics.push(Diagnostic::error(
            messages::TY_ELISION_CODE,
            messages::TY_LIFETIME_ELISION,
            span,
        )),
    }
}

fn receiver_region(params: &[ParamSignature]) -> Option<Region> {
    params.iter().find_map(|param| match &param.kind {
        ParamSig::Receiver {
            ty: Ty::Ref { region, .. },
            ..
        } => Some(region.clone()),
        _ => None,
    })
}

fn number_elided(ty: &mut Ty, counter: &mut u32) {
    walk_mut(ty, &mut |region| {
        if matches!(region, Region::Elided) {
            *region = Region::Anonymous(*counter);
            *counter += 1;
        }
    });
}

fn contains_elided(ty: &Ty) -> bool {
    let mut found = false;
    walk(ty, &mut |region| {
        if matches!(region, Region::Elided) {
            found = true;
        }
    });
    found
}

fn collect_regions(ty: &Ty, out: &mut Vec<Region>) {
    walk(ty, &mut |region| out.push(region.clone()));
}

fn replace_anonymous_from(ty: &mut Ty, start: u32, source: &Region) {
    walk_mut(ty, &mut |region| {
        if let Region::Anonymous(index) = region
            && *index >= start
        {
            *region = source.clone();
        }
    });
}

fn walk(ty: &Ty, visit: &mut impl FnMut(&Region)) {
    match ty {
        Ty::Ref { region, inner, .. } => {
            visit(region);
            walk(inner, visit);
        }
        Ty::Vec(inner) | Ty::Slice(inner) => walk(inner, visit),
        Ty::Array(inner, _) => walk(inner, visit),
        Ty::Ptr { inner, .. } => walk(inner, visit),
        Ty::Tuple(items) => {
            for item in items {
                walk(item, visit);
            }
        }
        Ty::Fn { params, ret } => {
            for param in params {
                walk(param, visit);
            }
            walk(ret, visit);
        }
        Ty::Adt { args, .. } | Ty::External { args, .. } => {
            for arg in args {
                walk_arg(arg, visit);
            }
        }
        Ty::Projection { self_ty, .. } => walk(self_ty, visit),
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

fn walk_mut(ty: &mut Ty, visit: &mut impl FnMut(&mut Region)) {
    match ty {
        Ty::Ref { region, inner, .. } => {
            visit(region);
            walk_mut(inner, visit);
        }
        Ty::Vec(inner) | Ty::Slice(inner) => walk_mut(inner, visit),
        Ty::Array(inner, _) => walk_mut(inner, visit),
        Ty::Ptr { inner, .. } => walk_mut(inner, visit),
        Ty::Tuple(items) => {
            for item in items {
                walk_mut(item, visit);
            }
        }
        Ty::Fn { params, ret } => {
            for param in params {
                walk_mut(param, visit);
            }
            walk_mut(ret, visit);
        }
        Ty::Adt { args, .. } | Ty::External { args, .. } => {
            for arg in args {
                walk_arg_mut(arg, visit);
            }
        }
        Ty::Projection { self_ty, .. } => walk_mut(self_ty, visit),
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

fn walk_arg(arg: &GenericArgTy, visit: &mut impl FnMut(&Region)) {
    if let GenericArgTy::Type(ty) = arg {
        walk(ty, visit);
    }
}

fn walk_arg_mut(arg: &mut GenericArgTy, visit: &mut impl FnMut(&mut Region)) {
    if let GenericArgTy::Type(ty) = arg {
        walk_mut(ty, visit);
    }
}
