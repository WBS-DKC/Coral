//! Type substitution and lifetime erasure for generic instances.
//!
//! MonoMIR carries no lifetimes and no type parameters: every generic
//! parameter is replaced by its concrete argument and every region becomes
//! `'static` after erasure.

use coralc_mir::{Body, Callee, Rvalue, StatementKind, TerminatorKind};
use coralc_typeck::{GenericArgTy, Region, Ty};

/// Replaces type parameters by `args` and erases regions.
///
/// A parameter index outside `args` is a compiler gap, not a user error; it
/// becomes [`Ty::Error`] so the dump still renders.
#[must_use]
pub fn substitute_ty(ty: &Ty, args: &[Ty]) -> Ty {
    match ty {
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
        | Ty::SelfType
        | Ty::Infer(_)
        | Ty::Error => ty.clone(),
        Ty::Vec(inner) => Ty::Vec(Box::new(substitute_ty(inner, args))),
        Ty::Slice(inner) => Ty::Slice(Box::new(substitute_ty(inner, args))),
        Ty::Array(inner, length) => Ty::Array(Box::new(substitute_ty(inner, args)), length.clone()),
        Ty::Tuple(items) => Ty::Tuple(items.iter().map(|item| substitute_ty(item, args)).collect()),
        Ty::Ref { mutable, inner, .. } => Ty::Ref {
            region: Region::Static,
            mutable: *mutable,
            inner: Box::new(substitute_ty(inner, args)),
        },
        Ty::Ptr { mutable, inner } => Ty::Ptr {
            mutable: *mutable,
            inner: Box::new(substitute_ty(inner, args)),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|param| substitute_ty(param, args))
                .collect(),
            ret: Box::new(substitute_ty(ret, args)),
        },
        Ty::Param { index, .. } => args
            .get(usize::try_from(*index).unwrap_or(usize::MAX))
            .cloned()
            .unwrap_or(Ty::Error),
        Ty::Adt { def, args: generic } => Ty::Adt {
            def: *def,
            args: generic
                .iter()
                .map(|arg| substitute_arg(arg, args))
                .collect(),
        },
        Ty::External {
            path,
            args: generic,
        } => Ty::External {
            path: path.clone(),
            args: generic
                .iter()
                .map(|arg| substitute_arg(arg, args))
                .collect(),
        },
        Ty::Projection {
            self_ty,
            trait_path,
            assoc,
        } => Ty::Projection {
            self_ty: Box::new(substitute_ty(self_ty, args)),
            trait_path: trait_path.clone(),
            assoc: assoc.clone(),
        },
    }
}

fn substitute_arg(arg: &GenericArgTy, args: &[Ty]) -> GenericArgTy {
    match arg {
        GenericArgTy::Type(ty) => GenericArgTy::Type(substitute_ty(ty, args)),
        GenericArgTy::Region(_) => GenericArgTy::Region(Region::Static),
        GenericArgTy::Const(constant) => GenericArgTy::Const(constant.clone()),
        GenericArgTy::Assoc { name, ty } => GenericArgTy::Assoc {
            name: name.clone(),
            ty: Box::new(substitute_ty(ty, args)),
        },
    }
}

/// Substitutes and erases one body in place.
pub fn substitute_body(body: &mut Body, args: &[Ty]) {
    for local in &mut body.locals {
        local.ty = substitute_ty(&local.ty, args);
    }
    for block in &mut body.blocks {
        for statement in &mut block.statements {
            if let StatementKind::Assign(_, Rvalue::Cast(_, target)) = &mut statement.kind {
                *target = substitute_ty(target, args);
            }
        }
        if let Some(terminator) = &mut block.terminator
            && let TerminatorKind::Call { callee, .. } = &mut terminator.kind
            && let Callee::Function {
                type_args, params, ..
            } = callee
        {
            *type_args = type_args.iter().map(|ty| substitute_ty(ty, args)).collect();
            if let Some(params) = params {
                for ty in params {
                    *ty = substitute_ty(ty, args);
                }
            }
        }
    }
}

/// Erases regions and keeps type parameters, used for instance keys.
#[must_use]
pub fn erased_ty(ty: &Ty) -> Ty {
    match ty {
        Ty::Ref { mutable, inner, .. } => Ty::Ref {
            region: Region::Static,
            mutable: *mutable,
            inner: Box::new(erased_ty(inner)),
        },
        Ty::Vec(inner) => Ty::Vec(Box::new(erased_ty(inner))),
        Ty::Slice(inner) => Ty::Slice(Box::new(erased_ty(inner))),
        Ty::Array(inner, length) => Ty::Array(Box::new(erased_ty(inner)), length.clone()),
        Ty::Tuple(items) => Ty::Tuple(items.iter().map(erased_ty).collect()),
        Ty::Ptr { mutable, inner } => Ty::Ptr {
            mutable: *mutable,
            inner: Box::new(erased_ty(inner)),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params.iter().map(erased_ty).collect(),
            ret: Box::new(erased_ty(ret)),
        },
        Ty::Adt { def, args } => Ty::Adt {
            def: *def,
            args: args.iter().map(erased_arg).collect(),
        },
        Ty::External { path, args } => Ty::External {
            path: path.clone(),
            args: args.iter().map(erased_arg).collect(),
        },
        Ty::Projection {
            self_ty,
            trait_path,
            assoc,
        } => Ty::Projection {
            self_ty: Box::new(erased_ty(self_ty)),
            trait_path: trait_path.clone(),
            assoc: assoc.clone(),
        },
        _ => ty.clone(),
    }
}

fn erased_arg(arg: &GenericArgTy) -> GenericArgTy {
    match arg {
        GenericArgTy::Type(ty) => GenericArgTy::Type(erased_ty(ty)),
        GenericArgTy::Region(_) => GenericArgTy::Region(Region::Static),
        GenericArgTy::Const(constant) => GenericArgTy::Const(constant.clone()),
        GenericArgTy::Assoc { name, ty } => GenericArgTy::Assoc {
            name: name.clone(),
            ty: Box::new(erased_ty(ty)),
        },
    }
}
