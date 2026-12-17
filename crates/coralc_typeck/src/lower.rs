//! Lowering of surface type syntax into [`Ty`].

use coralc_ast::expressions::{Expr, ExprKind};
use coralc_ast::generics::Bound;
use coralc_ast::node::Lifetime;
use coralc_ast::path::{
    ConstArg, ConstArgKind, ExprPath, ExprPathKind, GenericArg, GenericArgKind, GenericArgs,
    PathIdent, PathIdentKind, TypePath, TypePathKind, TypeSegment,
};
use coralc_ast::types::{BaseType, Type};
use coralc_diag::{Diagnostic, messages};
use coralc_span::Span;

use crate::env::{ItemTable, Lookup, path_ident_name};
use crate::infer::Inference;
use crate::trait_env::TraitRegistry;
use crate::ty::{ConstArgTy, FloatTy, GenericArgTy, GenericParams, IntTy, Region, Ty, UintTy};

/// Lowers surface types and reports name-resolution failures.
pub(crate) struct Lowerer<'a> {
    table: &'a ItemTable,
    module: &'a [String],
    generics: &'a GenericParams,
    diagnostics: &'a mut Vec<Diagnostic>,
    traits: Option<&'a TraitRegistry>,
    infer: Option<&'a mut Inference>,
}

impl<'a> Lowerer<'a> {
    /// Creates a lowerer for one item context.
    pub(crate) fn new(
        table: &'a ItemTable,
        module: &'a [String],
        generics: &'a GenericParams,
        diagnostics: &'a mut Vec<Diagnostic>,
    ) -> Self {
        Self {
            table,
            module,
            generics,
            diagnostics,
            traits: None,
            infer: None,
        }
    }

    /// Allows `_` in expression-position annotations (`let`, closure
    /// parameters) to become a fresh inference variable instead of an
    /// E-TY-003 error; item signatures keep rejecting `_`.
    pub(crate) fn with_infer(mut self, infer: &'a mut Inference) -> Self {
        self.infer = Some(infer);
        self
    }

    /// Attaches the trait registry used for `dyn` object-safety checks.
    pub(crate) fn with_traits(mut self, traits: &'a TraitRegistry) -> Self {
        self.traits = Some(traits);
        self
    }

    /// Rejects an unannotated `fn` parameter.
    pub(crate) fn report_missing_annotation(&mut self, span: Span) {
        self.diagnostics.push(
            Diagnostic::error(
                messages::TY_SIGNATURE_CODE,
                messages::TY_MISSING_ANNOTATION,
                span,
            )
            .with_arg("position", "parameter"),
        );
    }

    /// Lowers one type.
    pub(crate) fn lower_type(&mut self, ty: &Type) -> Ty {
        match &ty.kind.base {
            BaseType::Reference {
                lifetime,
                mutable,
                inner,
            } => {
                let region = self.lower_lifetime_opt(lifetime.as_ref());
                Ty::Ref {
                    region,
                    mutable: *mutable,
                    inner: Box::new(self.lower_type(inner)),
                }
            }
            BaseType::Pointer { mutable, inner } => Ty::Ptr {
                mutable: *mutable,
                inner: Box::new(self.lower_type(inner)),
            },
            BaseType::Array { element, length } => {
                let element = self.lower_type(element);
                self.check_array_length(length);
                Ty::Array(Box::new(element), self.lower_const_expr(length))
            }
            BaseType::Slice(inner) => Ty::Slice(Box::new(self.lower_type(inner))),
            BaseType::Tuple(elements) if elements.is_empty() => Ty::Unit,
            BaseType::Tuple(elements) => Ty::Tuple(
                elements
                    .iter()
                    .map(|element| self.lower_type(element))
                    .collect(),
            ),
            BaseType::Function { params, ret } => Ty::Fn {
                params: params.iter().map(|param| self.lower_type(param)).collect(),
                ret: Box::new(ret.as_ref().map_or(Ty::Unit, |ret| self.lower_type(ret))),
            },
            BaseType::Dyn(bounds) => {
                self.check_bounds_lifetimes(bounds);
                if let Some(traits) = self.traits {
                    traits.check_dyn_bounds(self.table, self.module, bounds, self.diagnostics);
                }
                Ty::Dyn(bounds.clone())
            }
            BaseType::ImplTrait(bounds) => {
                self.check_bounds_lifetimes(bounds);
                Ty::ImplTrait(bounds.clone())
            }
            BaseType::Never => Ty::Never,
            BaseType::Infer => match self.infer.as_deref_mut() {
                Some(infer) => infer.fresh_general(true),
                None => {
                    self.diagnostics.push(Diagnostic::error(
                        messages::TY_SIGNATURE_CODE,
                        messages::TY_INFER_IN_SIGNATURE,
                        ty.span,
                    ));
                    Ty::Error
                }
            },
            BaseType::Path(path) => self.lower_type_path(path),
            BaseType::Paren(inner) => self.lower_type(inner),
        }
    }

    /// Lowers an optional lifetime, treating absence as elided.
    pub(crate) fn lower_lifetime_opt(&mut self, lifetime: Option<&Lifetime>) -> Region {
        match lifetime {
            None => Region::Elided,
            Some(lifetime) => self.lower_lifetime(lifetime),
        }
    }

    /// Validates the lifetimes of a bound list.
    pub(crate) fn check_bounds_lifetimes(&mut self, bounds: &[Bound]) {
        for bound in bounds {
            if let Bound::Lifetime(lifetime) = bound {
                self.lower_lifetime(lifetime);
            }
        }
    }

    fn lower_lifetime(&mut self, lifetime: &Lifetime) -> Region {
        let name = lifetime.kind.name.as_str();
        if name == "static" {
            return Region::Static;
        }
        if name == "_" {
            return Region::Elided;
        }
        if self.generics.has_lifetime(name) {
            return Region::Named(name.to_owned());
        }
        self.unknown_lifetime(lifetime.span, name);
        Region::Named(name.to_owned())
    }

    fn check_array_length(&mut self, length: &Expr) {
        match coralc_const::eval_array_length(length) {
            coralc_const::Outcome::Value(value) if value < 0 => {
                self.diagnostics.push(Diagnostic::error(
                    messages::TY_CONST_CODE,
                    messages::TY_CONST_NEGATIVE_LENGTH,
                    length.span,
                ));
            }
            // Lengths are `usize`; a folded value past its width wrapped.
            coralc_const::Outcome::Value(value) if value > i128::from(u64::MAX) => {
                self.diagnostics.push(Diagnostic::error(
                    messages::TY_CONST_CODE,
                    messages::TY_CONST_OVERFLOW,
                    length.span,
                ));
            }
            coralc_const::Outcome::Error(error) => {
                let message = match error {
                    coralc_const::ConstError::Overflow => messages::TY_CONST_OVERFLOW,
                    coralc_const::ConstError::DivisionByZero => messages::TY_CONST_DIVISION_BY_ZERO,
                    coralc_const::ConstError::NotConstant => messages::TY_CONST_NOT_CONSTANT,
                };
                self.diagnostics.push(Diagnostic::error(
                    messages::TY_CONST_CODE,
                    message,
                    length.span,
                ));
            }
            coralc_const::Outcome::Value(_) | coralc_const::Outcome::Deferred => {}
        }
    }

    fn lower_const_expr(&mut self, expr: &Expr) -> ConstArgTy {
        match &expr.kind {
            ExprKind::Literal(literal) => ConstArgTy::Literal(literal.kind.text.clone()),
            ExprKind::Paren(inner) => self.lower_const_expr(inner),
            ExprKind::Path(path) => self
                .lower_const_path(path)
                .unwrap_or_else(|| ConstArgTy::Expr(Box::new(expr.clone()))),
            _ => ConstArgTy::Expr(Box::new(expr.clone())),
        }
    }

    fn lower_const_path(&self, path: &ExprPath) -> Option<ConstArgTy> {
        let ExprPathKind::Plain { segments, .. } = &path.kind else {
            return None;
        };
        let names: Vec<String> = segments
            .iter()
            .map(|segment| path_ident_name(&segment.kind.ident.kind))
            .collect();
        if let [name] = names.as_slice()
            && let Some(index) = self.generics.const_index(name)
        {
            return Some(ConstArgTy::Param {
                index,
                name: name.clone(),
            });
        }
        Some(ConstArgTy::Path(names))
    }

    fn lower_const_arg(&mut self, arg: &ConstArg) -> ConstArgTy {
        match &arg.kind {
            ConstArgKind::Literal(literal) => ConstArgTy::Literal(literal.kind.text.clone()),
            ConstArgKind::Path(path) => match self.lower_const_path(path) {
                Some(value) => value,
                None => {
                    self.unknown_value(path.span, &const_path_label(path));
                    ConstArgTy::Error
                }
            },
            ConstArgKind::Shape(items) => ConstArgTy::Shape(
                items
                    .iter()
                    .map(|item| self.lower_const_arg(item))
                    .collect(),
            ),
            ConstArgKind::Block(expr) => self.lower_const_expr(expr),
        }
    }

    fn lower_generic_args(&mut self, args: &GenericArgs) -> Vec<GenericArgTy> {
        args.kind
            .args
            .iter()
            .map(|arg| self.lower_generic_arg(arg))
            .collect()
    }

    fn lower_generic_arg(&mut self, arg: &GenericArg) -> GenericArgTy {
        match &arg.kind {
            GenericArgKind::Lifetime(lifetime) => {
                GenericArgTy::Region(self.lower_lifetime(lifetime))
            }
            GenericArgKind::Type(ty) => GenericArgTy::Type(self.lower_type(ty)),
            GenericArgKind::Const(const_arg) => {
                GenericArgTy::Const(self.lower_const_arg(const_arg))
            }
            GenericArgKind::Assoc { name, ty } => GenericArgTy::Assoc {
                name: name.kind.name.clone(),
                ty: Box::new(self.lower_type(ty)),
            },
        }
    }

    fn lower_type_path(&mut self, path: &TypePath) -> Ty {
        match &path.kind {
            TypePathKind::Qualified {
                ty,
                trait_path,
                segments,
            } => {
                let self_ty = self.lower_type(ty);
                let assoc = segments
                    .last()
                    .map_or_else(String::new, |segment| segment_name(&segment.kind.ident));
                let trait_path = trait_path.as_ref().map_or_else(Vec::new, |path| {
                    let TypePathKind::Plain { segments, .. } = &path.kind else {
                        return Vec::new();
                    };
                    segments
                        .iter()
                        .map(|segment| segment_name(&segment.kind.ident))
                        .collect()
                });
                Ty::Projection {
                    self_ty: Box::new(self_ty),
                    trait_path,
                    assoc,
                }
            }
            TypePathKind::Plain {
                leading_colon,
                segments,
            } => {
                if segments.is_empty() {
                    self.unknown_type(path.span, "");
                    return Ty::Error;
                }
                self.lower_plain_path(path.span, *leading_colon, segments)
            }
        }
    }

    fn lower_plain_path(
        &mut self,
        span: Span,
        leading_colon: bool,
        segments: &[TypeSegment],
    ) -> Ty {
        let names: Vec<String> = segments
            .iter()
            .map(|segment| segment_name(&segment.kind.ident))
            .collect();
        let mut keyword_run = true;
        for segment in &segments[1..] {
            let is_keyword = !matches!(segment.kind.ident.kind, PathIdentKind::Ident(_));
            if is_keyword && !keyword_run {
                self.unknown_type(span, &names.join("::"));
                return Ty::Error;
            }
            if !is_keyword {
                keyword_run = false;
            }
        }

        let last = &segments[segments.len() - 1];
        let args = last
            .kind
            .args
            .as_ref()
            .map(|args| self.lower_generic_args(args));
        let parenthesized = last.kind.parenthesized.as_ref().map(|args| {
            let params = args
                .params
                .iter()
                .map(|param| self.lower_type(param))
                .collect::<Vec<_>>();
            let ret = args
                .ret
                .as_ref()
                .map_or(Ty::Unit, |ret| self.lower_type(ret));
            (params, ret)
        });

        // Device space types live in the builtin `gpu` namespace; type
        // checking classifies them by path (design §10.3) and the spatial
        // rules are enforced on bodies and signatures.
        if names.len() == 2
            && names[0] == "gpu"
            && matches!(
                names[1].as_str(),
                "Shared" | "Constant" | "DeviceSlice" | "Buffer"
            )
        {
            return Ty::External {
                path: names,
                args: args.unwrap_or_default(),
            };
        }

        if let Some((params, ret)) = parenthesized {
            if args.is_none()
                && matches!(
                    names.last().map(String::as_str),
                    Some("Fn" | "FnMut" | "FnOnce")
                )
            {
                return Ty::Fn {
                    params,
                    ret: Box::new(ret),
                };
            }
            return Ty::External {
                path: names,
                args: args.unwrap_or_default(),
            };
        }

        if leading_colon {
            return Ty::External {
                path: names,
                args: args.unwrap_or_default(),
            };
        }

        let first = &segments[0].kind.ident.kind;
        match first {
            PathIdentKind::SelfType => {
                if segments.len() == 1 {
                    return Ty::SelfType;
                }
                let assoc = names[names.len() - 1].clone();
                let trait_path = names[1..names.len() - 1].to_vec();
                return Ty::Projection {
                    self_ty: Box::new(Ty::SelfType),
                    trait_path,
                    assoc,
                };
            }
            PathIdentKind::SelfValue if segments.len() == 1 => {
                self.unknown_type(span, "self");
                return Ty::Error;
            }
            PathIdentKind::Crate | PathIdentKind::Super | PathIdentKind::SelfValue => {}
            PathIdentKind::Ident(_) => {}
        }

        if matches!(first, PathIdentKind::Ident(_)) && names.len() == 1 {
            let name = &names[0];
            if let Some(index) = self.generics.type_index(name) {
                return Ty::Param {
                    index,
                    name: name.clone(),
                };
            }
            if let Some(def) = self
                .table
                .scope(self.module)
                .and_then(|scope| scope.types.get(name))
                .copied()
            {
                return Ty::Adt {
                    def,
                    args: args.unwrap_or_default(),
                };
            }
            if let Some(def) = self
                .table
                .scope(self.module)
                .and_then(|scope| scope.import_defs.get(name))
                .copied()
            {
                return Ty::Adt {
                    def,
                    args: args.unwrap_or_default(),
                };
            }
            if let Some(builtin) = self.builtin_type(name, args.as_deref()) {
                return builtin;
            }
            if matches!(
                name.as_str(),
                "Box" | "Rc" | "Arc" | "Option" | "Result" | "Cell" | "RefCell" | "Pin"
            ) {
                return Ty::External {
                    path: vec![name.clone()],
                    args: args.unwrap_or_default(),
                };
            }
            let scope = self.table.scope(self.module);
            let deferred =
                scope.is_some_and(|scope| scope.imports.contains(name) || scope.has_glob);
            if deferred {
                return Ty::External {
                    path: vec![name.clone()],
                    args: args.unwrap_or_default(),
                };
            }
            self.unknown_type(span, name);
            return Ty::Error;
        }

        let (base, rest) = match first {
            PathIdentKind::Crate => (Vec::new(), &names[1..]),
            PathIdentKind::SelfValue => (self.module.to_vec(), &names[1..]),
            PathIdentKind::Super => {
                let mut base = self.module.to_vec();
                let mut index = 0;
                while index < names.len() && names[index] == "super" {
                    base.pop();
                    index += 1;
                }
                (base, &names[index..])
            }
            PathIdentKind::Ident(_) | PathIdentKind::SelfType => {
                (self.module.to_vec(), names.as_slice())
            }
        };

        match self.table.lookup_qualified(&base, rest) {
            Lookup::Def(def) => Ty::Adt {
                def,
                args: args.unwrap_or_default(),
            },
            Lookup::External => Ty::External {
                path: names,
                args: args.unwrap_or_default(),
            },
            Lookup::Missing => {
                let head = &names[0];
                let scope = self.table.scope(self.module);
                let external = scope.is_some_and(|scope| scope.imports.contains(head))
                    || matches!(head.as_str(), "std" | "core" | "alloc")
                    || scope.is_some_and(|scope| scope.has_glob);
                if external {
                    return Ty::External {
                        path: names,
                        args: args.unwrap_or_default(),
                    };
                }
                if let Some(def) = scope.and_then(|scope| scope.types.get(head)).copied() {
                    return Ty::Projection {
                        self_ty: Box::new(Ty::Adt {
                            def,
                            args: Vec::new(),
                        }),
                        trait_path: names[1..names.len() - 1].to_vec(),
                        assoc: names[names.len() - 1].clone(),
                    };
                }
                self.unknown_type(span, &names.join("::"));
                Ty::Error
            }
        }
    }

    fn builtin_type(&self, name: &str, args: Option<&[GenericArgTy]>) -> Option<Ty> {
        let ty = match name {
            "bool" => Ty::Bool,
            "char" => Ty::Char,
            "str" => Ty::Str,
            "String" => Ty::String,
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
            "f16" => Ty::Float(FloatTy::F16),
            "f32" => Ty::Float(FloatTy::F32),
            "f64" => Ty::Float(FloatTy::F64),
            "bf16" => Ty::External {
                path: vec!["bf16".to_owned()],
                args: Vec::new(),
            },
            "Vec" => {
                let inner = args
                    .and_then(|args| {
                        args.iter().find_map(|arg| match arg {
                            GenericArgTy::Type(ty) => Some(ty.clone()),
                            _ => None,
                        })
                    })
                    .unwrap_or(Ty::Error);
                Ty::Vec(Box::new(inner))
            }
            "Option" | "Result" | "DeviceSlice" => {
                let type_args: Vec<GenericArgTy> = args
                    .map(|args| {
                        args.iter()
                            .filter(|arg| matches!(arg, GenericArgTy::Type(_)))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                Ty::External {
                    path: vec![name.to_owned()],
                    args: type_args,
                }
            }
            "Device" | "Host" => Ty::External {
                path: vec![name.to_owned()],
                args: Vec::new(),
            },
            _ => return None,
        };
        Some(ty)
    }

    fn unknown_type(&mut self, span: Span, name: &str) {
        self.diagnostics.push(
            Diagnostic::error(messages::TY_CODE, messages::TY_UNKNOWN_TYPE, span)
                .with_arg("name", name.to_owned()),
        );
    }

    fn unknown_lifetime(&mut self, span: Span, name: &str) {
        self.diagnostics.push(
            Diagnostic::error(messages::TY_CODE, messages::TY_UNKNOWN_LIFETIME, span)
                .with_arg("name", name.to_owned()),
        );
    }

    fn unknown_value(&mut self, span: Span, name: &str) {
        self.diagnostics.push(
            Diagnostic::error(messages::TY_CODE, messages::TY_UNKNOWN_VALUE, span)
                .with_arg("name", name.to_owned()),
        );
    }
}

/// Path text of a const argument that lowering cannot express.
fn const_path_label(path: &ExprPath) -> String {
    let mut names: Vec<String> = Vec::new();
    if let ExprPathKind::Qualified { trait_path, .. } = &path.kind
        && let Some(TypePathKind::Plain { segments, .. }) =
            trait_path.as_ref().map(|path| &path.kind)
    {
        names.extend(
            segments
                .iter()
                .map(|segment| segment_name(&segment.kind.ident)),
        );
    }
    let segments = match &path.kind {
        ExprPathKind::Plain { segments, .. } | ExprPathKind::Qualified { segments, .. } => segments,
    };
    names.extend(
        segments
            .iter()
            .map(|segment| path_ident_name(&segment.kind.ident.kind)),
    );
    names.join("::")
}

fn segment_name(ident: &PathIdent) -> String {
    path_ident_name(&ident.kind)
}
