//! Unification and inference-variable management for body checking.
//!
//! Variables are created for numeric literals, explicit `_` annotations and
//! generic parameters instantiated at call sites. Untyped literals default to
//! `i32`/`f64` when the body ends; unconstrained general variables are
//! reported by the caller.

use std::cell::Cell;

use crate::ty::{ConstArgTy, FloatTy, GenericArgTy, IntTy, Ty, UintTy};

/// Bound on structural descent into one type during resolution and unification.
///
/// The rule: depth bounds *recursion through instantiated structure* (the
/// nesting of a resolved `Ty` tree), not declaration or syntax depth, so
/// finite chains, deep tuple types and non-recursive DAGs below the bound
/// are accepted while a crafted over-deep type stops with E-TY-026 instead
/// of overflowing the worker stack. Genuinely recursive definitions are
/// rejected separately by the occurs check and the proc call-graph cycle
/// report, so this bound only ever fires for absurdly deep finite types.
pub(crate) const TYPE_DEPTH_LIMIT: usize = 128;

/// Kind of an inference variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VarKind {
    /// `{integer}` from an unsuffixed integer literal.
    Int,
    /// `{float}` from an unsuffixed float literal.
    Float,
    /// An unconstrained variable from `_` or generic instantiation.
    General,
}

struct Var {
    kind: VarKind,
    value: Option<Ty>,
    report: bool,
}

/// A set of inference variables for one function body.
#[derive(Default)]
pub(crate) struct Inference {
    vars: Vec<Var>,
    depth_breached: Cell<bool>,
}

impl Inference {
    /// Creates an empty inference context.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Creates an `{integer}` variable.
    pub(crate) fn fresh_int(&mut self) -> Ty {
        self.fresh(VarKind::Int, false)
    }

    /// Creates a `{float}` variable.
    pub(crate) fn fresh_float(&mut self) -> Ty {
        self.fresh(VarKind::Float, false)
    }

    /// Creates a general variable; `report` marks it for unresolved reporting.
    pub(crate) fn fresh_general(&mut self, report: bool) -> Ty {
        self.fresh(VarKind::General, report)
    }

    fn fresh(&mut self, kind: VarKind, report: bool) -> Ty {
        let id = u32::try_from(self.vars.len()).expect("inference variable count fits in u32");
        self.vars.push(Var {
            kind,
            value: None,
            report,
        });
        Ty::Infer(id)
    }

    /// Deeply resolves all bound variables inside a type.
    ///
    /// Descent is capped at [`TYPE_DEPTH_LIMIT`]; beyond it the subtree is
    /// truncated to `Ty::Error` and the breach flag records the event.
    pub(crate) fn resolve(&self, ty: &Ty) -> Ty {
        self.resolve_at(ty, 0)
    }

    fn resolve_at(&self, ty: &Ty, depth: usize) -> Ty {
        if depth > TYPE_DEPTH_LIMIT {
            self.depth_breached.set(true);
            return Ty::Error;
        }
        match ty {
            Ty::Infer(id) => match &self.vars[*id as usize].value {
                Some(value) => self.resolve_at(value, depth + 1),
                None => ty.clone(),
            },
            Ty::Vec(inner) => Ty::Vec(Box::new(self.resolve_at(inner, depth + 1))),
            Ty::Slice(inner) => Ty::Slice(Box::new(self.resolve_at(inner, depth + 1))),
            Ty::Array(inner, length) => {
                Ty::Array(Box::new(self.resolve_at(inner, depth + 1)), length.clone())
            }
            Ty::Tuple(items) => Ty::Tuple(
                items
                    .iter()
                    .map(|item| self.resolve_at(item, depth + 1))
                    .collect(),
            ),
            Ty::Ref {
                region,
                mutable,
                inner,
            } => Ty::Ref {
                region: region.clone(),
                mutable: *mutable,
                inner: Box::new(self.resolve_at(inner, depth + 1)),
            },
            Ty::Ptr { mutable, inner } => Ty::Ptr {
                mutable: *mutable,
                inner: Box::new(self.resolve_at(inner, depth + 1)),
            },
            Ty::Fn { params, ret } => Ty::Fn {
                params: params
                    .iter()
                    .map(|param| self.resolve_at(param, depth + 1))
                    .collect(),
                ret: Box::new(self.resolve_at(ret, depth + 1)),
            },
            Ty::Adt { def, args } => Ty::Adt {
                def: *def,
                args: self.resolve_args(args, depth + 1),
            },
            Ty::External { path, args } => Ty::External {
                path: path.clone(),
                args: self.resolve_args(args, depth + 1),
            },
            Ty::Projection {
                self_ty,
                trait_path,
                assoc,
            } => Ty::Projection {
                self_ty: Box::new(self.resolve_at(self_ty, depth + 1)),
                trait_path: trait_path.clone(),
                assoc: assoc.clone(),
            },
            _ => ty.clone(),
        }
    }

    fn resolve_args(&self, args: &[GenericArgTy], depth: usize) -> Vec<GenericArgTy> {
        args.iter()
            .map(|arg| match arg {
                GenericArgTy::Type(ty) => GenericArgTy::Type(self.resolve_at(ty, depth)),
                other => other.clone(),
            })
            .collect()
    }

    /// Reports and clears whether a structural descent exceeded the bound.
    pub(crate) fn take_depth_breach(&self) -> bool {
        self.depth_breached.replace(false)
    }

    fn root(&self, id: u32) -> u32 {
        let mut current = id;
        while let Some(Ty::Infer(next)) = &self.vars[current as usize].value {
            if *next == current {
                break;
            }
            current = *next;
        }
        current
    }

    fn var_kind(&self, id: u32) -> VarKind {
        self.vars[self.root(id) as usize].kind
    }

    /// Unifies two types, binding variables as needed.
    ///
    /// Structural descent is bounded by [`TYPE_DEPTH_LIMIT`]: past the bound
    /// the unification reports success (so no spurious mismatch follows) and
    /// sets the breach flag for the caller to report as E-TY-026.
    pub(crate) fn unify(&mut self, left: &Ty, right: &Ty) -> bool {
        self.unify_at(left, right, 0)
    }

    fn unify_at(&mut self, left: &Ty, right: &Ty, depth: usize) -> bool {
        if depth > TYPE_DEPTH_LIMIT {
            self.depth_breached.set(true);
            return true;
        }
        let left = self.resolve(left);
        let right = self.resolve(right);
        if let (Ty::Infer(a), Ty::Infer(b)) = (&left, &right)
            && self.root(*a) == self.root(*b)
        {
            return true;
        }
        match (&left, &right) {
            (Ty::Error, _)
            | (_, Ty::Error)
            | (Ty::Never, _)
            | (_, Ty::Never)
            | (Ty::ImplTrait(_), _)
            | (_, Ty::ImplTrait(_)) => true,
            (Ty::Infer(id), other) | (other, Ty::Infer(id)) => self.bind(*id, other, depth),
            (Ty::Unit, Ty::Unit)
            | (Ty::Bool, Ty::Bool)
            | (Ty::Char, Ty::Char)
            | (Ty::Str, Ty::Str)
            | (Ty::String, Ty::String)
            | (Ty::SelfType, Ty::SelfType) => true,
            (Ty::Int(a), Ty::Int(b)) => a == b,
            (Ty::Uint(a), Ty::Uint(b)) => a == b,
            (Ty::Float(a), Ty::Float(b)) => a == b,
            (Ty::Vec(a), Ty::Vec(b)) | (Ty::Slice(a), Ty::Slice(b)) => {
                self.unify_at(a, b, depth + 1)
            }
            (Ty::Array(a, la), Ty::Array(b, lb)) => {
                self.unify_at(a, b, depth + 1) && const_args_match(la, lb)
            }
            (Ty::Tuple(a), Ty::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| self.unify_at(x, y, depth + 1))
            }
            (Ty::Ref { inner: a, .. }, Ty::Ref { inner: b, .. }) => {
                self.unify_at(a, b, depth + 1) || self.ref_coercion(a, b, depth + 1)
            }
            (Ty::Ptr { inner: a, .. }, Ty::Ptr { inner: b, .. }) => self.unify_at(a, b, depth + 1),
            (
                Ty::Fn {
                    params: pa,
                    ret: ra,
                },
                Ty::Fn {
                    params: pb,
                    ret: rb,
                },
            ) => {
                pa.len() == pb.len()
                    && pa
                        .iter()
                        .zip(pb)
                        .all(|(x, y)| self.unify_at(x, y, depth + 1))
                    && self.unify_at(ra, rb, depth + 1)
            }
            (Ty::Dyn(_), Ty::Dyn(_)) => true,
            (Ty::Param { name: a, .. }, Ty::Param { name: b, .. }) => a == b,
            (Ty::Adt { def: da, args: aa }, Ty::Adt { def: db, args: ab }) => {
                da == db && self.unify_args(aa, ab, depth + 1)
            }
            (Ty::External { path: pa, args: aa }, Ty::External { path: pb, args: ab }) => {
                pa == pb && (aa.is_empty() || ab.is_empty() || self.unify_args(aa, ab, depth + 1))
            }
            (Ty::Projection { .. }, Ty::Projection { .. }) => true,
            _ => false,
        }
    }

    /// Returns whether `source` coerces to `target` behind a shared reference.
    ///
    /// Only the coercions the current checker models are listed: `&String` to
    /// `&str` and arrays to slices, in the expected-to-found direction (type
    /// system §3.1). Element types unify so an unresolved array literal
    /// element (`&[_; 2]` against `&[i32]`) still coerces.
    fn ref_coercion(&mut self, target: &Ty, source: &Ty, depth: usize) -> bool {
        let target = self.resolve(target);
        let source = self.resolve(source);
        match (&target, &source) {
            (Ty::Str, Ty::String) => true,
            (Ty::Slice(a), Ty::Array(b, _)) => self.unify_at(a, b, depth),
            _ => false,
        }
    }

    fn unify_args(&mut self, left: &[GenericArgTy], right: &[GenericArgTy], depth: usize) -> bool {
        if left.len() != right.len() {
            return left
                .iter()
                .chain(right)
                .any(|arg| matches!(arg, GenericArgTy::Type(Ty::Error)));
        }
        left.iter().zip(right).all(|(a, b)| match (a, b) {
            (GenericArgTy::Type(a), GenericArgTy::Type(b)) => self.unify_at(a, b, depth + 1),
            _ => true,
        })
    }

    fn bind(&mut self, id: u32, ty: &Ty, depth: usize) -> bool {
        let root = self.root(id);
        let kind = self.vars[root as usize].kind;
        if self.occurs(root, ty, depth) {
            return false;
        }
        let compatible = match kind {
            VarKind::Int => match ty {
                Ty::Int(_) | Ty::Uint(_) => true,
                Ty::Infer(other) => {
                    matches!(self.var_kind(*other), VarKind::Int | VarKind::General)
                }
                _ => false,
            },
            VarKind::Float => match ty {
                Ty::Float(_) => true,
                Ty::Infer(other) => {
                    matches!(self.var_kind(*other), VarKind::Float | VarKind::General)
                }
                _ => false,
            },
            VarKind::General => true,
        };
        if !compatible {
            return false;
        }
        if let Ty::Infer(other) = ty {
            let other_root = self.root(*other);
            self.vars[other_root as usize].report |= self.vars[root as usize].report;
            self.vars[root as usize].value = Some(Ty::Infer(other_root));
        } else {
            self.vars[root as usize].value = Some(ty.clone());
        }
        true
    }

    fn occurs(&self, root: u32, ty: &Ty, depth: usize) -> bool {
        if depth > TYPE_DEPTH_LIMIT {
            self.depth_breached.set(true);
            return false;
        }
        // `ty` arrives deeply resolved from the unify frame; only unbound
        // variables remain, so the structural walk needs no re-resolution.
        match ty {
            Ty::Infer(id) => self.root(*id) == root,
            Ty::Vec(inner) | Ty::Slice(inner) => self.occurs(root, inner, depth + 1),
            Ty::Array(inner, _) => self.occurs(root, inner, depth + 1),
            Ty::Tuple(items) => items.iter().any(|item| self.occurs(root, item, depth + 1)),
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => self.occurs(root, inner, depth + 1),
            Ty::Fn { params, ret } => {
                params
                    .iter()
                    .any(|param| self.occurs(root, param, depth + 1))
                    || self.occurs(root, ret, depth + 1)
            }
            Ty::Adt { args, .. } | Ty::External { args, .. } => args.iter().any(|arg| match arg {
                GenericArgTy::Type(ty) => self.occurs(root, ty, depth + 1),
                _ => false,
            }),
            Ty::Projection { self_ty, .. } => self.occurs(root, self_ty, depth + 1),
            _ => false,
        }
    }

    /// Returns the root ids of the unresolved general variables inside `ty`.
    ///
    /// A body may legitimately leave its own omitted `proc` annotations free;
    /// callers compare these roots against that set to tell a template that
    /// propagates (fine) from a genuinely underdetermined call type.
    pub(crate) fn unresolved_general_roots(&self, ty: &Ty) -> std::collections::BTreeSet<u32> {
        let ty = self.resolve(ty);
        let mut roots = std::collections::BTreeSet::new();
        self.collect_unresolved_general(&ty, &mut roots, 0);
        roots
    }

    fn collect_unresolved_general(
        &self,
        ty: &Ty,
        out: &mut std::collections::BTreeSet<u32>,
        depth: usize,
    ) {
        if depth > TYPE_DEPTH_LIMIT {
            self.depth_breached.set(true);
            return;
        }
        match ty {
            Ty::Infer(id) => {
                if self.var_kind(*id) == VarKind::General {
                    out.insert(self.root(*id));
                }
            }
            Ty::Vec(inner) | Ty::Slice(inner) => {
                self.collect_unresolved_general(inner, out, depth + 1)
            }
            Ty::Array(inner, _) => self.collect_unresolved_general(inner, out, depth + 1),
            Ty::Tuple(items) => {
                for item in items {
                    self.collect_unresolved_general(item, out, depth + 1);
                }
            }
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => {
                self.collect_unresolved_general(inner, out, depth + 1);
            }
            Ty::Fn { params, ret } => {
                for param in params {
                    self.collect_unresolved_general(param, out, depth + 1);
                }
                self.collect_unresolved_general(ret, out, depth + 1);
            }
            Ty::Adt { args, .. } | Ty::External { args, .. } => {
                for arg in args {
                    if let GenericArgTy::Type(ty) = arg {
                        self.collect_unresolved_general(ty, out, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }

    /// Defaults untyped numeric literals and reports unconstrained variables.
    pub(crate) fn finish(&mut self) -> Vec<u32> {
        let mut unresolved = Vec::new();
        for index in 0..self.vars.len() {
            if self.vars[index].value.is_some() {
                continue;
            }
            match self.vars[index].kind {
                VarKind::Int => {
                    self.vars[index].value = Some(Ty::Int(IntTy::I32));
                }
                VarKind::Float => {
                    self.vars[index].value = Some(Ty::Float(FloatTy::F64));
                }
                VarKind::General => {
                    if self.vars[index].report {
                        unresolved.push(u32::try_from(index).expect("index fits in u32"));
                    }
                }
            }
        }
        unresolved
    }
}

fn const_args_match(left: &ConstArgTy, right: &ConstArgTy) -> bool {
    match (left, right) {
        (ConstArgTy::Error, _) | (_, ConstArgTy::Error) => true,
        (ConstArgTy::Literal(a), ConstArgTy::Literal(b)) => a == b,
        (ConstArgTy::Param { name: a, .. }, ConstArgTy::Param { name: b, .. }) => a == b,
        (ConstArgTy::Path(a), ConstArgTy::Path(b)) => a == b,
        (ConstArgTy::Shape(a), ConstArgTy::Shape(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| const_args_match(x, y))
        }
        (ConstArgTy::Expr(_), _) | (_, ConstArgTy::Expr(_)) => true,
        _ => false,
    }
}

/// Returns the primitive name of a numeric type, if any.
pub(crate) fn is_integer(ty: &Ty) -> bool {
    matches!(ty, Ty::Int(_) | Ty::Uint(_) | Ty::Infer(_))
}

/// Returns whether a type can participate in numeric arithmetic.
pub(crate) fn is_numeric(ty: &Ty) -> bool {
    matches!(ty, Ty::Int(_) | Ty::Uint(_) | Ty::Float(_) | Ty::Infer(_))
}

/// Returns the integer primitive matching a suffix, if available.
pub(crate) fn int_suffix_ty(name: &str) -> Option<Ty> {
    let ty = match name {
        "i8" => Ty::Int(IntTy::I8),
        "i16" => Ty::Int(IntTy::I16),
        "i32" => Ty::Int(IntTy::I32),
        "i64" => Ty::Int(IntTy::I64),
        "i128" => Ty::Int(IntTy::I128),
        "isize" => Ty::Int(IntTy::Isize),
        "u8" => Ty::Uint(UintTy::U8),
        "u16" => Ty::Uint(UintTy::U16),
        "u32" => Ty::Uint(UintTy::U32),
        "u64" => Ty::Uint(UintTy::U64),
        "u128" => Ty::Uint(UintTy::U128),
        "usize" => Ty::Uint(UintTy::Usize),
        _ => return None,
    };
    Some(ty)
}

/// Returns the float primitive matching a suffix, if available.
pub(crate) fn float_suffix_ty(name: &str) -> Option<Ty> {
    let ty = match name {
        "f16" => Ty::Float(FloatTy::F16),
        "f32" => Ty::Float(FloatTy::F32),
        "f64" => Ty::Float(FloatTy::F64),
        _ => return None,
    };
    Some(ty)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nest(depth: usize) -> Ty {
        let mut ty = Ty::Uint(UintTy::U8);
        for _ in 0..depth {
            ty = Ty::Vec(Box::new(ty));
        }
        ty
    }

    #[test]
    fn resolve_accepts_chain_exactly_at_depth_limit() {
        let infer = Inference::new();
        assert_eq!(
            infer.resolve(&nest(TYPE_DEPTH_LIMIT)),
            nest(TYPE_DEPTH_LIMIT)
        );
        assert!(!infer.take_depth_breach());
    }

    #[test]
    fn resolve_truncates_chain_one_past_depth_limit() {
        let infer = Inference::new();
        let deep = nest(TYPE_DEPTH_LIMIT + 1);
        assert_ne!(infer.resolve(&deep), deep);
        assert!(infer.take_depth_breach());
    }

    #[test]
    fn unify_flags_breach_only_past_the_limit() {
        let mut infer = Inference::new();
        assert!(infer.unify(&nest(TYPE_DEPTH_LIMIT), &nest(TYPE_DEPTH_LIMIT)));
        assert!(!infer.take_depth_breach());
        assert!(infer.unify(&nest(TYPE_DEPTH_LIMIT + 2), &nest(TYPE_DEPTH_LIMIT + 2)));
        assert!(infer.take_depth_breach());
    }

    #[test]
    fn binding_variable_to_overdeep_type_flags_breach_and_truncates() {
        let mut infer = Inference::new();
        let var = infer.fresh_general(false);
        assert!(infer.unify(&var, &nest(TYPE_DEPTH_LIMIT + 2)));
        assert!(infer.take_depth_breach());
        assert_ne!(infer.resolve(&var), nest(TYPE_DEPTH_LIMIT + 2));
    }
}
