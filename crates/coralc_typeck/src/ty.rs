//! Type representation used by the Coral type checker.

use coralc_ast::expressions::Expr;
use coralc_ast::generics::Bounds;

/// Identity of one type-level definition in the checked crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalDefId(u32);

impl LocalDefId {
    /// Creates an identifier from its raw value.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the raw value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// Region of a reference type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Region {
    /// The `'static` region.
    Static,
    /// A named lifetime parameter.
    Named(String),
    /// A lifetime left to the elision rules.
    Elided,
    /// An elided input lifetime numbered by the elision pass.
    Anonymous(u32),
    /// An inference variable created while checking a body.
    Infer(u32),
}

/// Signed integer primitive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntTy {
    /// 8-bit signed integer.
    I8,
    /// 16-bit signed integer.
    I16,
    /// 32-bit signed integer.
    I32,
    /// 64-bit signed integer.
    I64,
    /// 128-bit signed integer.
    I128,
    /// Pointer-width signed integer.
    Isize,
}

/// Unsigned integer primitive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UintTy {
    /// 8-bit unsigned integer.
    U8,
    /// 16-bit unsigned integer.
    U16,
    /// 32-bit unsigned integer.
    U32,
    /// 64-bit unsigned integer.
    U64,
    /// 128-bit unsigned integer.
    U128,
    /// Pointer-width unsigned integer.
    Usize,
}

/// Floating-point primitive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatTy {
    /// IEEE 754 binary16.
    F16,
    /// IEEE 754 binary32.
    F32,
    /// IEEE 754 binary64.
    F64,
}

/// Checked type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ty {
    /// The unit type `()`.
    Unit,
    /// The never type `!`.
    Never,
    /// `bool`.
    Bool,
    /// `char`.
    Char,
    /// Signed integer type.
    Int(IntTy),
    /// Unsigned integer type.
    Uint(UintTy),
    /// Floating-point type.
    Float(FloatTy),
    /// `str`.
    Str,
    /// `String`.
    String,
    /// `Vec<T>`.
    Vec(Box<Ty>),
    /// Slice `[T]`.
    Slice(Box<Ty>),
    /// Fixed-size array `[T; N]`.
    Array(Box<Ty>, ConstArgTy),
    /// Tuple type; the empty tuple is [`Ty::Unit`].
    Tuple(Vec<Ty>),
    /// Reference type.
    Ref {
        /// Reference region.
        region: Region,
        /// Whether the reference is mutable.
        mutable: bool,
        /// Referenced type.
        inner: Box<Ty>,
    },
    /// Raw pointer type.
    Ptr {
        /// Whether the pointer is mutable.
        mutable: bool,
        /// Pointee type.
        inner: Box<Ty>,
    },
    /// Function pointer type.
    Fn {
        /// Parameter types.
        params: Vec<Ty>,
        /// Return type.
        ret: Box<Ty>,
    },
    /// Trait object; bounds keep surface syntax until trait solving.
    Dyn(Vec<coralc_ast::generics::Bound>),
    /// Opaque `impl Trait` type.
    ImplTrait(Vec<coralc_ast::generics::Bound>),
    /// A declared type parameter.
    Param {
        /// Declaration index within the owning generic parameter list.
        index: u32,
        /// Source name of the parameter.
        name: String,
    },
    /// The `Self` type inside an impl or trait.
    SelfType,
    /// A type defined in this crate.
    Adt {
        /// Definition identity.
        def: LocalDefId,
        /// Generic arguments in source order.
        args: Vec<GenericArgTy>,
    },
    /// A type reached through an opaque external crate.
    External {
        /// Path segments in source spelling.
        path: Vec<String>,
        /// Generic arguments in source order.
        args: Vec<GenericArgTy>,
    },
    /// Associated type projection.
    Projection {
        /// Qualified self type.
        self_ty: Box<Ty>,
        /// Optional trait path segments.
        trait_path: Vec<String>,
        /// Associated type name.
        assoc: String,
    },
    /// An inference variable created while checking a body.
    Infer(u32),
    /// Recovery value for a failed lowering.
    Error,
}

/// Generic argument in a checked type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GenericArgTy {
    /// Type argument.
    Type(Ty),
    /// Lifetime argument.
    Region(Region),
    /// Constant argument.
    Const(ConstArgTy),
    /// Associated type binding such as `Item = i32`.
    Assoc {
        /// Associated type name.
        name: String,
        /// Bound type.
        ty: Box<Ty>,
    },
}

/// Constant argument of an array length or const generic parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstArgTy {
    /// Literal argument, stored as written.
    Literal(String),
    /// Reference to a declared const parameter.
    Param {
        /// Declaration index within the owning generic parameter list.
        index: u32,
        /// Source name of the parameter.
        name: String,
    },
    /// Path retained for later constant evaluation.
    Path(Vec<String>),
    /// Shape list such as `[B, C, H, W]`.
    Shape(Vec<ConstArgTy>),
    /// Unevaluated constant expression.
    Expr(Box<Expr>),
    /// Recovery value for a failed lowering.
    Error,
}

/// Declared generic parameters in scope for one item.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GenericParams {
    /// Lifetime names in declaration order.
    pub lifetimes: Vec<String>,
    /// Type parameters in declaration order.
    pub types: Vec<TypeParam>,
    /// Const parameters in declaration order.
    pub consts: Vec<ConstParam>,
}

impl GenericParams {
    /// Returns whether no parameter is declared.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lifetimes.is_empty() && self.types.is_empty() && self.consts.is_empty()
    }

    /// Returns the declaration index of a type parameter.
    #[must_use]
    pub fn type_index(&self, name: &str) -> Option<u32> {
        self.types
            .iter()
            .position(|param| param.name == name)
            .and_then(|index| u32::try_from(index).ok())
    }

    /// Returns the declaration index of a const parameter.
    #[must_use]
    pub fn const_index(&self, name: &str) -> Option<u32> {
        self.consts
            .iter()
            .position(|param| param.name == name)
            .and_then(|index| u32::try_from(index).ok())
    }

    /// Returns whether a lifetime name is declared.
    #[must_use]
    pub fn has_lifetime(&self, name: &str) -> bool {
        self.lifetimes.iter().any(|lifetime| lifetime == name)
    }
}

/// One declared type parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeParam {
    /// Source name.
    pub name: String,
    /// Bounds in surface syntax.
    pub bounds: Option<Bounds>,
}

/// One declared const parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstParam {
    /// Source name.
    pub name: String,
    /// Declared type.
    pub ty: Ty,
}

/// Replaces each [`Ty::Param`] with the type argument at its declaration
/// index.
///
/// Used when a generic item is copied into another item before
/// monomorphization, such as an inlined `proc` body. Regions, const
/// arguments and inference variables are kept as written; an index beyond
/// `args` keeps the original parameter.
#[must_use]
pub fn substitute_type_params(ty: &Ty, args: &[Ty]) -> Ty {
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
        Ty::Vec(inner) => Ty::Vec(Box::new(substitute_type_params(inner, args))),
        Ty::Slice(inner) => Ty::Slice(Box::new(substitute_type_params(inner, args))),
        Ty::Array(inner, length) => Ty::Array(
            Box::new(substitute_type_params(inner, args)),
            length.clone(),
        ),
        Ty::Tuple(items) => Ty::Tuple(
            items
                .iter()
                .map(|item| substitute_type_params(item, args))
                .collect(),
        ),
        Ty::Ref {
            region,
            mutable,
            inner,
        } => Ty::Ref {
            region: region.clone(),
            mutable: *mutable,
            inner: Box::new(substitute_type_params(inner, args)),
        },
        Ty::Ptr { mutable, inner } => Ty::Ptr {
            mutable: *mutable,
            inner: Box::new(substitute_type_params(inner, args)),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|param| substitute_type_params(param, args))
                .collect(),
            ret: Box::new(substitute_type_params(ret, args)),
        },
        Ty::Param { index, .. } => args
            .get(usize::try_from(*index).unwrap_or(usize::MAX))
            .cloned()
            .unwrap_or_else(|| ty.clone()),
        Ty::Adt { def, args: generic } => Ty::Adt {
            def: *def,
            args: generic
                .iter()
                .map(|arg| substitute_type_param_arg(arg, args))
                .collect(),
        },
        Ty::External {
            path,
            args: generic,
        } => Ty::External {
            path: path.clone(),
            args: generic
                .iter()
                .map(|arg| substitute_type_param_arg(arg, args))
                .collect(),
        },
        Ty::Projection {
            self_ty,
            trait_path,
            assoc,
        } => Ty::Projection {
            self_ty: Box::new(substitute_type_params(self_ty, args)),
            trait_path: trait_path.clone(),
            assoc: assoc.clone(),
        },
    }
}

fn substitute_type_param_arg(arg: &GenericArgTy, args: &[Ty]) -> GenericArgTy {
    match arg {
        GenericArgTy::Type(ty) => GenericArgTy::Type(substitute_type_params(ty, args)),
        GenericArgTy::Region(region) => GenericArgTy::Region(region.clone()),
        GenericArgTy::Const(constant) => GenericArgTy::Const(constant.clone()),
        GenericArgTy::Assoc { name, ty } => GenericArgTy::Assoc {
            name: name.clone(),
            ty: Box::new(substitute_type_params(ty, args)),
        },
    }
}
