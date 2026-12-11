//! Trait environment and solving for Coral.
//!
//! The checker lowers its types into [`TypeShape`], records local trait and
//! impl headers, and asks this crate three questions: whether two impl headers
//! overlap (E-TY-005), whether a trait can appear behind `dyn` (E-TY-008), and
//! whether an obligation `T: Trait` holds for a concrete type or a declared
//! generic parameter (E-TY-004).
//!
//! Impl headers are matched one-way: generic parameters on the impl side act as
//! wildcards, while parameters of the obligation stay rigid. Impls that carry a
//! where clause or bounds on their generic parameters are recorded but their
//! overlap is not reported yet; overlapping impls with conditions are therefore
//! left to a later slice instead of reporting a possible false conflict.

use std::collections::BTreeMap;

use coralc_span::Span;

/// Structural type representation used by trait solving.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeShape {
    /// The unit type.
    Unit,
    /// The never type.
    Never,
    /// `bool`.
    Bool,
    /// `char`.
    Char,
    /// Signed integer with its primitive name.
    Int(String),
    /// Unsigned integer with its primitive name.
    Uint(String),
    /// Floating-point type with its primitive name.
    Float(String),
    /// `str`.
    Str,
    /// `String`.
    String,
    /// `Vec<T>`.
    Vec(Box<TypeShape>),
    /// Slice `[T]`.
    Slice(Box<TypeShape>),
    /// Fixed-size array; the length is not part of trait identity.
    Array(Box<TypeShape>),
    /// Tuple type.
    Tuple(Vec<TypeShape>),
    /// Reference type.
    Ref(Box<TypeShape>),
    /// Raw pointer type.
    Ptr(Box<TypeShape>),
    /// Function pointer type.
    Fn {
        /// Parameter types.
        params: Vec<TypeShape>,
        /// Return type.
        ret: Box<TypeShape>,
    },
    /// Any trait object type.
    Dyn,
    /// Any opaque `impl Trait` type.
    ImplTrait,
    /// A declared generic parameter of the enclosing item.
    Param(u32),
    /// The `Self` type.
    SelfType,
    /// A locally defined nominal type.
    Adt {
        /// Definition identity.
        def: u32,
        /// Type arguments.
        args: Vec<TypeShape>,
    },
    /// A type reached through an external crate.
    External {
        /// Path segments.
        path: Vec<String>,
        /// Type arguments.
        args: Vec<TypeShape>,
    },
    /// An associated type projection.
    Projection,
    /// An unresolved inference variable.
    Infer(u32),
    /// Recovery value for a failed lowering.
    Error,
}

impl TypeShape {
    /// Returns whether the shape contains no inference or error placeholders.
    ///
    /// Obligations whose type is not fully known are left unchecked so that
    /// partial inference never produces a spurious E-TY-004.
    #[must_use]
    pub fn is_concrete(&self) -> bool {
        match self {
            TypeShape::Infer(_) | TypeShape::Error => false,
            TypeShape::Vec(inner)
            | TypeShape::Slice(inner)
            | TypeShape::Array(inner)
            | TypeShape::Ref(inner)
            | TypeShape::Ptr(inner) => inner.is_concrete(),
            TypeShape::Tuple(items) => items.iter().all(TypeShape::is_concrete),
            TypeShape::Fn { params, ret } => {
                params.iter().all(TypeShape::is_concrete) && ret.is_concrete()
            }
            TypeShape::Adt { args, .. } | TypeShape::External { args, .. } => {
                args.iter().all(TypeShape::is_concrete)
            }
            _ => true,
        }
    }
}

/// One method of a trait definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MethodInfo {
    /// Method name.
    pub name: String,
    /// Whether the method declares its own type or const parameters.
    pub own_generics: bool,
    /// Whether the method takes `Self` by value.
    pub self_by_value: bool,
}

/// One local trait definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraitDef {
    /// Source name.
    pub name: String,
    /// Methods in declaration order.
    pub methods: Vec<MethodInfo>,
}

/// One local trait implementation header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImplDef {
    /// Identity of the implemented trait.
    pub trait_id: u32,
    /// Self type with impl generic parameters as [`TypeShape::Param`].
    pub self_ty: TypeShape,
    /// Whether the impl carries a `where` clause.
    pub has_where: bool,
    /// Span of the impl header.
    pub span: Span,
}

/// Traits and impls collected from one crate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TraitEnv {
    /// Trait definitions by identity.
    pub traits: BTreeMap<u32, TraitDef>,
    /// Impl headers in source order.
    pub impls: Vec<ImplDef>,
}

/// A pair of impls whose headers can unify.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overlap {
    /// Index of the earlier impl in [`TraitEnv::impls`].
    pub first: usize,
    /// Index of the later impl in [`TraitEnv::impls`].
    pub second: usize,
}

/// Reason a trait cannot appear behind `dyn`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObjectSafetyIssue {
    /// A method declares its own type or const parameters.
    GenericMethod(String),
    /// A method takes `Self` by value.
    ByValueSelf(String),
}

impl TraitEnv {
    /// Returns the first object safety violation of one trait, if any.
    #[must_use]
    pub fn object_safety(&self, trait_id: u32) -> Option<ObjectSafetyIssue> {
        let definition = self.traits.get(&trait_id)?;
        for method in &definition.methods {
            if method.own_generics {
                return Some(ObjectSafetyIssue::GenericMethod(method.name.clone()));
            }
            if method.self_by_value {
                return Some(ObjectSafetyIssue::ByValueSelf(method.name.clone()));
            }
        }
        None
    }

    /// Returns every pair of impls with unifiable headers.
    ///
    /// Impls with `where` clauses are skipped because their satisfiability is
    /// not modeled yet.
    #[must_use]
    pub fn overlapping_impls(&self) -> Vec<Overlap> {
        let mut overlaps = Vec::new();
        for (second, later) in self.impls.iter().enumerate() {
            for (first, earlier) in self.impls.iter().enumerate().take(second) {
                if earlier.trait_id != later.trait_id || earlier.has_where || later.has_where {
                    continue;
                }
                let mut bindings = BTreeMap::new();
                if unify_heads(&earlier.self_ty, &later.self_ty, &mut bindings, true) {
                    overlaps.push(Overlap { first, second });
                }
            }
        }
        overlaps
    }

    /// Returns whether `ty` satisfies `trait_id` under the given assumptions.
    ///
    /// Assumptions map a generic parameter index to the traits declared for
    /// that parameter in the enclosing item.
    #[must_use]
    pub fn obligation_holds(
        &self,
        trait_id: u32,
        ty: &TypeShape,
        assumptions: &[(u32, Vec<u32>)],
    ) -> bool {
        match ty {
            TypeShape::Error
            | TypeShape::Infer(_)
            | TypeShape::SelfType
            | TypeShape::Projection
            | TypeShape::Dyn
            | TypeShape::ImplTrait => true,
            TypeShape::Param(index) => assumptions
                .iter()
                .any(|(param, traits)| param == index && traits.contains(&trait_id)),
            other => self
                .impls
                .iter()
                .any(|header| header.trait_id == trait_id && impl_matches(&header.self_ty, other)),
        }
    }
}

fn impl_matches(pattern: &TypeShape, actual: &TypeShape) -> bool {
    let mut bindings = BTreeMap::new();
    match_unify(pattern, actual, &mut bindings, true)
}

/// Unifies two impl headers; parameters on either side are variables.
fn unify_heads(
    left: &TypeShape,
    right: &TypeShape,
    bindings: &mut BTreeMap<String, TypeShape>,
    both_variables: bool,
) -> bool {
    let _ = both_variables;
    structural_match(left, right, bindings, true, true)
}

/// Matches an impl header against a rigid obligation type.
fn match_unify(
    pattern: &TypeShape,
    actual: &TypeShape,
    bindings: &mut BTreeMap<String, TypeShape>,
    variables: bool,
) -> bool {
    let _ = variables;
    structural_match(pattern, actual, bindings, true, false)
}

fn bind(
    key: &str,
    ty: &TypeShape,
    bindings: &mut BTreeMap<String, TypeShape>,
    variables: bool,
    both_variables: bool,
) -> bool {
    if let Some(bound) = bindings.get(key).cloned() {
        return same_type(&bound, ty, bindings, variables, both_variables);
    }
    if occurs(key, ty) {
        return false;
    }
    bindings.insert(key.to_owned(), ty.clone());
    true
}

fn occurs(key: &str, ty: &TypeShape) -> bool {
    match ty {
        TypeShape::Vec(inner)
        | TypeShape::Slice(inner)
        | TypeShape::Array(inner)
        | TypeShape::Ref(inner)
        | TypeShape::Ptr(inner) => occurs(key, inner),
        TypeShape::Tuple(items) => items.iter().any(|item| occurs(key, item)),
        TypeShape::Fn { params, ret } => {
            params.iter().any(|param| occurs(key, param)) || occurs(key, ret)
        }
        TypeShape::Adt { args, .. } | TypeShape::External { args, .. } => {
            args.iter().any(|arg| occurs(key, arg))
        }
        TypeShape::Param(index) => key == format!("L{index}"),
        _ => false,
    }
}

fn same_type(
    left: &TypeShape,
    right: &TypeShape,
    bindings: &mut BTreeMap<String, TypeShape>,
    variables: bool,
    both_variables: bool,
) -> bool {
    structural_match(left, right, bindings, variables, both_variables)
}

fn structural_match(
    left: &TypeShape,
    right: &TypeShape,
    bindings: &mut BTreeMap<String, TypeShape>,
    variables: bool,
    both_variables: bool,
) -> bool {
    match (left, right) {
        (TypeShape::Param(index), other) if variables => bind(
            &format!("L{index}"),
            other,
            bindings,
            variables,
            both_variables,
        ),
        (other, TypeShape::Param(index)) if both_variables => bind(
            &format!("R{index}"),
            other,
            bindings,
            variables,
            both_variables,
        ),
        (TypeShape::Unit, TypeShape::Unit)
        | (TypeShape::Never, TypeShape::Never)
        | (TypeShape::Bool, TypeShape::Bool)
        | (TypeShape::Char, TypeShape::Char)
        | (TypeShape::Str, TypeShape::Str)
        | (TypeShape::String, TypeShape::String)
        | (TypeShape::Dyn, TypeShape::Dyn)
        | (TypeShape::ImplTrait, TypeShape::ImplTrait)
        | (TypeShape::Projection, TypeShape::Projection)
        | (TypeShape::SelfType, TypeShape::SelfType) => true,
        (TypeShape::Int(a), TypeShape::Int(b))
        | (TypeShape::Uint(a), TypeShape::Uint(b))
        | (TypeShape::Float(a), TypeShape::Float(b)) => a == b,
        (TypeShape::Param(a), TypeShape::Param(b)) => {
            let left_key = format!("L{a}");
            let right_key = format!("R{b}");
            match (
                bindings.get(&left_key).cloned(),
                bindings.get(&right_key).cloned(),
            ) {
                (Some(left_bound), Some(right_bound)) => same_type(
                    &left_bound,
                    &right_bound,
                    bindings,
                    variables,
                    both_variables,
                ),
                (Some(left_bound), None) => {
                    bind(&right_key, &left_bound, bindings, variables, both_variables)
                }
                (None, Some(right_bound)) => {
                    bind(&left_key, &right_bound, bindings, variables, both_variables)
                }
                (None, None) => {
                    bindings.insert(left_key, TypeShape::Param(*b));
                    true
                }
            }
        }
        (TypeShape::Vec(a), TypeShape::Vec(b))
        | (TypeShape::Slice(a), TypeShape::Slice(b))
        | (TypeShape::Array(a), TypeShape::Array(b))
        | (TypeShape::Ref(a), TypeShape::Ref(b))
        | (TypeShape::Ptr(a), TypeShape::Ptr(b)) => {
            same_type(a, b, bindings, variables, both_variables)
        }
        (TypeShape::Tuple(a), TypeShape::Tuple(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(x, y)| same_type(x, y, bindings, variables, both_variables))
        }
        (
            TypeShape::Fn {
                params: pa,
                ret: ra,
            },
            TypeShape::Fn {
                params: pb,
                ret: rb,
            },
        ) => {
            pa.len() == pb.len()
                && pa
                    .iter()
                    .zip(pb)
                    .all(|(x, y)| same_type(x, y, bindings, variables, both_variables))
                && same_type(ra, rb, bindings, variables, both_variables)
        }
        (TypeShape::Adt { def: da, args: aa }, TypeShape::Adt { def: db, args: ab }) => {
            da == db
                && aa.len() == ab.len()
                && aa
                    .iter()
                    .zip(ab)
                    .all(|(x, y)| same_type(x, y, bindings, variables, both_variables))
        }
        (
            TypeShape::External { path: pa, args: aa },
            TypeShape::External { path: pb, args: ab },
        ) => {
            pa == pb
                && (aa.is_empty()
                    || ab.is_empty()
                    || (aa.len() == ab.len()
                        && aa
                            .iter()
                            .zip(ab)
                            .all(|(x, y)| same_type(x, y, bindings, variables, both_variables))))
        }
        _ => false,
    }
}
