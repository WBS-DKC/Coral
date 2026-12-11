//! Unification and inference-variable management for body checking.
//!
//! Variables are created for numeric literals, explicit `_` annotations and
//! generic parameters instantiated at call sites. Untyped literals default to
//! `i32`/`f64` when the body ends; unconstrained general variables are
//! reported by the caller.

use crate::ty::{ConstArgTy, FloatTy, GenericArgTy, IntTy, Ty, UintTy};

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
    pub(crate) fn resolve(&self, ty: &Ty) -> Ty {
        match ty {
            Ty::Infer(id) => match &self.vars[*id as usize].value {
                Some(value) => self.resolve(value),
                None => ty.clone(),
            },
            Ty::Vec(inner) => Ty::Vec(Box::new(self.resolve(inner))),
            Ty::Slice(inner) => Ty::Slice(Box::new(self.resolve(inner))),
            Ty::Array(inner, length) => Ty::Array(Box::new(self.resolve(inner)), length.clone()),
            Ty::Tuple(items) => Ty::Tuple(items.iter().map(|item| self.resolve(item)).collect()),
            Ty::Ref {
                region,
                mutable,
                inner,
            } => Ty::Ref {
                region: region.clone(),
                mutable: *mutable,
                inner: Box::new(self.resolve(inner)),
            },
            Ty::Ptr { mutable, inner } => Ty::Ptr {
                mutable: *mutable,
                inner: Box::new(self.resolve(inner)),
            },
            Ty::Fn { params, ret } => Ty::Fn {
                params: params.iter().map(|param| self.resolve(param)).collect(),
                ret: Box::new(self.resolve(ret)),
            },
            Ty::Adt { def, args } => Ty::Adt {
                def: *def,
                args: self.resolve_args(args),
            },
            Ty::External { path, args } => Ty::External {
                path: path.clone(),
                args: self.resolve_args(args),
            },
            Ty::Projection {
                self_ty,
                trait_path,
                assoc,
            } => Ty::Projection {
                self_ty: Box::new(self.resolve(self_ty)),
                trait_path: trait_path.clone(),
                assoc: assoc.clone(),
            },
            _ => ty.clone(),
        }
    }

    fn resolve_args(&self, args: &[GenericArgTy]) -> Vec<GenericArgTy> {
        args.iter()
            .map(|arg| match arg {
                GenericArgTy::Type(ty) => GenericArgTy::Type(self.resolve(ty)),
                other => other.clone(),
            })
            .collect()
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
    pub(crate) fn unify(&mut self, left: &Ty, right: &Ty) -> bool {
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
            (Ty::Infer(id), other) | (other, Ty::Infer(id)) => self.bind(*id, other),
            (Ty::Unit, Ty::Unit)
            | (Ty::Bool, Ty::Bool)
            | (Ty::Char, Ty::Char)
            | (Ty::Str, Ty::Str)
            | (Ty::String, Ty::String)
            | (Ty::SelfType, Ty::SelfType) => true,
            (Ty::Int(a), Ty::Int(b)) => a == b,
            (Ty::Uint(a), Ty::Uint(b)) => a == b,
            (Ty::Float(a), Ty::Float(b)) => a == b,
            (Ty::Vec(a), Ty::Vec(b)) | (Ty::Slice(a), Ty::Slice(b)) => self.unify(a, b),
            (Ty::Array(a, la), Ty::Array(b, lb)) => self.unify(a, b) && const_args_match(la, lb),
            (Ty::Tuple(a), Ty::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| self.unify(x, y))
            }
            (Ty::Ref { inner: a, .. }, Ty::Ref { inner: b, .. }) => {
                self.unify(a, b) || self.ref_coercion(a, b)
            }
            (Ty::Ptr { inner: a, .. }, Ty::Ptr { inner: b, .. }) => self.unify(a, b),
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
                    && pa.iter().zip(pb).all(|(x, y)| self.unify(x, y))
                    && self.unify(ra, rb)
            }
            (Ty::Dyn(_), Ty::Dyn(_)) => true,
            (Ty::Param { name: a, .. }, Ty::Param { name: b, .. }) => a == b,
            (Ty::Adt { def: da, args: aa }, Ty::Adt { def: db, args: ab }) => {
                da == db && self.unify_args(aa, ab)
            }
            (Ty::External { path: pa, args: aa }, Ty::External { path: pb, args: ab }) => {
                pa == pb && (aa.is_empty() || ab.is_empty() || self.unify_args(aa, ab))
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
    fn ref_coercion(&mut self, target: &Ty, source: &Ty) -> bool {
        let target = self.resolve(target);
        let source = self.resolve(source);
        match (&target, &source) {
            (Ty::Str, Ty::String) => true,
            (Ty::Slice(a), Ty::Array(b, _)) => self.unify(a, b),
            _ => false,
        }
    }

    fn unify_args(&mut self, left: &[GenericArgTy], right: &[GenericArgTy]) -> bool {
        if left.len() != right.len() {
            return left
                .iter()
                .chain(right)
                .any(|arg| matches!(arg, GenericArgTy::Type(Ty::Error)));
        }
        left.iter().zip(right).all(|(a, b)| match (a, b) {
            (GenericArgTy::Type(a), GenericArgTy::Type(b)) => self.unify(a, b),
            _ => true,
        })
    }

    fn bind(&mut self, id: u32, ty: &Ty) -> bool {
        let root = self.root(id);
        let kind = self.vars[root as usize].kind;
        if self.occurs(root, ty) {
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

    fn occurs(&self, root: u32, ty: &Ty) -> bool {
        let ty = self.resolve(ty);
        match &ty {
            Ty::Infer(id) => self.root(*id) == root,
            Ty::Vec(inner) | Ty::Slice(inner) => self.occurs(root, inner),
            Ty::Array(inner, _) => self.occurs(root, inner),
            Ty::Tuple(items) => items.iter().any(|item| self.occurs(root, item)),
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => self.occurs(root, inner),
            Ty::Fn { params, ret } => {
                params.iter().any(|param| self.occurs(root, param)) || self.occurs(root, ret)
            }
            Ty::Adt { args, .. } | Ty::External { args, .. } => args.iter().any(|arg| match arg {
                GenericArgTy::Type(ty) => self.occurs(root, ty),
                _ => false,
            }),
            Ty::Projection { self_ty, .. } => self.occurs(root, self_ty),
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
        self.collect_unresolved_general(&ty, &mut roots);
        roots
    }

    fn collect_unresolved_general(&self, ty: &Ty, out: &mut std::collections::BTreeSet<u32>) {
        match ty {
            Ty::Infer(id) => {
                if self.var_kind(*id) == VarKind::General {
                    out.insert(self.root(*id));
                }
            }
            Ty::Vec(inner) | Ty::Slice(inner) => self.collect_unresolved_general(inner, out),
            Ty::Array(inner, _) => self.collect_unresolved_general(inner, out),
            Ty::Tuple(items) => {
                for item in items {
                    self.collect_unresolved_general(item, out);
                }
            }
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => {
                self.collect_unresolved_general(inner, out);
            }
            Ty::Fn { params, ret } => {
                for param in params {
                    self.collect_unresolved_general(param, out);
                }
                self.collect_unresolved_general(ret, out);
            }
            Ty::Adt { args, .. } | Ty::External { args, .. } => {
                for arg in args {
                    if let GenericArgTy::Type(ty) = arg {
                        self.collect_unresolved_general(ty, out);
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
