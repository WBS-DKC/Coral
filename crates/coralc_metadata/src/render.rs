//! Canonical rendering of Coral signatures into metadata strings.
//!
//! Rendered strings contain no spans, node identifiers or source paths, so
//! metadata stays stable across edits that do not change the signature.

use coralc_ast::attr::{Attribute, Field, Restriction, Visibility};
use coralc_ast::generics::{
    Bound, Bounds, ClauseModifier, Contract, ContractTarget, GenericParamKind, Generics,
    WhereClause, WherePredicateKind,
};
use coralc_ast::items::{
    AssocTypeDecl, FnQualifiers, Param, ParamKind, SelfReceiver, StructKind, TraitSignature,
    VariantFields,
};
use coralc_ast::node::Literal;
use coralc_ast::path::{
    ConstArgKind, ExprPath, ExprPathKind, GenericArgKind, GenericArgs, PathIdentKind, TypePath,
    TypePathKind, TypeSegmentKind,
};
use coralc_ast::tags::{TagClause, TagExpr, TagExprKind};
use coralc_ast::types::{BaseType, Type};
use coralc_hir::hir::{HirTraitItem, HirTraitItemKind};
use coralc_span::{SourceFile, Span};

use crate::SignatureMetadata;

/// Renders an item visibility for metadata.
pub(crate) fn render_visibility(visibility: &Option<Visibility>) -> String {
    match visibility {
        None => "private".to_owned(),
        Some(visibility) => match visibility.kind.restriction {
            None => "pub".to_owned(),
            Some(Restriction::Crate) => "pub(crate)".to_owned(),
            Some(Restriction::Super) => "pub(super)".to_owned(),
            Some(Restriction::SelfValue) => "pub(self)".to_owned(),
        },
    }
}

/// Renders outer attributes, using source text when available.
pub(crate) fn render_attributes(attrs: &[Attribute], source: &SourceFile) -> Vec<String> {
    attrs
        .iter()
        .map(|attribute| {
            span_text(source, attribute.span).unwrap_or_else(|| {
                if attribute.kind.inner {
                    "#![attribute]".to_owned()
                } else {
                    "#[attribute]".to_owned()
                }
            })
        })
        .collect()
}

/// Returns whether rendered attributes request C layout.
pub(crate) fn has_repr_c(attributes: &[String]) -> bool {
    attributes.iter().any(|attribute| {
        attribute.contains("repr(") && (attribute.contains("C,") || attribute.contains("C)"))
    })
}

/// Renders an optional extern ABI qualifier.
pub(crate) fn render_abi(qualifiers: &FnQualifiers, source: &SourceFile) -> Option<String> {
    match &qualifiers.extern_abi {
        None => None,
        Some(None) => Some("C".to_owned()),
        Some(Some(literal)) => abi_text(literal, source).or_else(|| Some("C".to_owned())),
    }
}

/// Renders an ABI literal without surrounding quotes.
pub(crate) fn abi_text(literal: &Literal, source: &SourceFile) -> Option<String> {
    literal_text(literal, source).map(|text| text.trim_matches('"').to_owned())
}

/// Renders a literal through its source span.
pub(crate) fn literal_text(literal: &Literal, source: &SourceFile) -> Option<String> {
    span_text(source, literal.span)
}

/// Builds a function-like signature.
pub(crate) fn function_signature(
    generics: Option<&Generics>,
    params: &[Param],
    ret: Option<&Type>,
    contract: Option<&Contract>,
    where_clause: Option<&WhereClause>,
    source: &SourceFile,
) -> SignatureMetadata {
    let (parameters, lifetimes) = generics_parts(generics, source);
    SignatureMetadata {
        generics: parameters,
        lifetimes,
        params: params
            .iter()
            .map(|parameter| render_param(parameter, source))
            .collect(),
        ret: ret.map(|ty| render_type(ty, source)),
        contracts: contract.map(|contract| render_contract(contract, source)),
        where_clause: where_clause.map(|clause| render_where(clause, source)),
        supertraits: Vec::new(),
    }
}

/// Builds a signature with only generics and a value type.
pub(crate) fn value_signature(ty: &Type, source: &SourceFile) -> SignatureMetadata {
    SignatureMetadata {
        generics: Vec::new(),
        lifetimes: Vec::new(),
        params: Vec::new(),
        ret: Some(render_type(ty, source)),
        contracts: None,
        where_clause: None,
        supertraits: Vec::new(),
    }
}

/// Builds an empty signature for modules.
pub(crate) fn empty_signature() -> SignatureMetadata {
    SignatureMetadata {
        generics: Vec::new(),
        lifetimes: Vec::new(),
        params: Vec::new(),
        ret: None,
        contracts: None,
        where_clause: None,
        supertraits: Vec::new(),
    }
}

/// Builds a struct-like signature whose params are fields.
pub(crate) fn struct_signature(
    generics: Option<&Generics>,
    kind: &StructKind,
    source: &SourceFile,
) -> SignatureMetadata {
    let (parameters, lifetimes) = generics_parts(generics, source);
    let params = match kind {
        StructKind::Named(fields) => fields
            .iter()
            .map(|field| {
                format!(
                    "{}: {}",
                    field.kind.name.kind.name,
                    render_type(&field.kind.ty, source)
                )
            })
            .collect(),
        StructKind::Tuple(fields) => fields
            .iter()
            .enumerate()
            .map(|(index, field)| format!("{index}: {}", render_type(&field.kind.ty, source)))
            .collect(),
        StructKind::Unit => Vec::new(),
    };
    SignatureMetadata {
        generics: parameters,
        lifetimes,
        params,
        ret: None,
        contracts: None,
        where_clause: None,
        supertraits: Vec::new(),
    }
}

/// Builds an enum signature whose params are variants.
pub(crate) fn enum_signature(
    generics: Option<&Generics>,
    variants: &[coralc_ast::items::Variant],
    source: &SourceFile,
) -> SignatureMetadata {
    let (parameters, lifetimes) = generics_parts(generics, source);
    let params = variants
        .iter()
        .map(|variant| {
            let name = &variant.kind.name.kind.name;
            match &variant.kind.fields {
                VariantFields::Unit => name.clone(),
                VariantFields::Tuple(fields) => {
                    let rendered: Vec<_> = fields
                        .iter()
                        .map(|field| render_type(&field.kind.ty, source))
                        .collect();
                    format!("{name}({})", rendered.join(", "))
                }
                VariantFields::Struct(fields) => {
                    let rendered: Vec<_> = fields
                        .iter()
                        .map(|field| {
                            format!(
                                "{}: {}",
                                field.kind.name.kind.name,
                                render_type(&field.kind.ty, source)
                            )
                        })
                        .collect();
                    format!("{name} {{ {} }}", rendered.join(", "))
                }
            }
        })
        .collect();
    SignatureMetadata {
        generics: parameters,
        lifetimes,
        params,
        ret: None,
        contracts: None,
        where_clause: None,
        supertraits: Vec::new(),
    }
}

/// Builds a union signature whose params are fields.
pub(crate) fn union_signature(
    generics: Option<&Generics>,
    fields: &[Field],
    source: &SourceFile,
) -> SignatureMetadata {
    let (parameters, lifetimes) = generics_parts(generics, source);
    let params = fields
        .iter()
        .map(|field| {
            format!(
                "{}: {}",
                field.kind.name.kind.name,
                render_type(&field.kind.ty, source)
            )
        })
        .collect();
    SignatureMetadata {
        generics: parameters,
        lifetimes,
        params,
        ret: None,
        contracts: None,
        where_clause: None,
        supertraits: Vec::new(),
    }
}

/// Builds a trait signature with supertraits and associated item headers.
pub(crate) fn trait_signature(
    generics: Option<&Generics>,
    supertraits: Option<&Bounds>,
    items: &[HirTraitItem],
    source: &SourceFile,
) -> SignatureMetadata {
    let (parameters, lifetimes) = generics_parts(generics, source);
    let traits = supertraits
        .map(|bounds| bound_strings(bounds, source))
        .unwrap_or_default();
    let params = items
        .iter()
        .map(|item| match &item.kind {
            HirTraitItemKind::Method(method) => format!(
                "fn {}{}({}){}{}",
                method.name.kind.name,
                render_generics_inline(method.generics.as_ref(), source),
                method
                    .params
                    .iter()
                    .map(|parameter| render_param(parameter, source))
                    .collect::<Vec<_>>()
                    .join(", "),
                render_ret(method.ret.as_ref(), source),
                method
                    .where_clause
                    .as_ref()
                    .map(|clause| format!(" {}", render_where(clause, source)))
                    .unwrap_or_default()
            ),
            HirTraitItemKind::Signature(signature) => render_trait_signature(signature, source),
            HirTraitItemKind::AssocType(declaration) => render_assoc_type_decl(declaration, source),
        })
        .collect();
    SignatureMetadata {
        generics: parameters,
        lifetimes,
        params,
        ret: None,
        contracts: None,
        where_clause: None,
        supertraits: traits,
    }
}

/// Builds a signature for a type alias.
pub(crate) fn alias_signature(
    generics: Option<&Generics>,
    ty: &Type,
    where_clause: Option<&WhereClause>,
    source: &SourceFile,
) -> SignatureMetadata {
    let (parameters, lifetimes) = generics_parts(generics, source);
    SignatureMetadata {
        generics: parameters,
        lifetimes,
        params: Vec::new(),
        ret: Some(render_type(ty, source)),
        contracts: None,
        where_clause: where_clause.map(|clause| render_where(clause, source)),
        supertraits: Vec::new(),
    }
}

/// Renders a parameter.
pub(crate) fn render_param(parameter: &Param, source: &SourceFile) -> String {
    match &parameter.kind {
        ParamKind::Receiver(receiver) => render_receiver(receiver),
        ParamKind::Typed { pattern, ty } => {
            let pattern = span_text(source, pattern.span).unwrap_or_else(|| "_".to_owned());
            match ty {
                Some(ty) => format!("{pattern}: {}", render_type(ty, source)),
                None => pattern,
            }
        }
    }
}

fn render_receiver(receiver: &SelfReceiver) -> String {
    let mut rendered = String::new();
    if receiver.by_ref {
        rendered.push('&');
    }
    if let Some(lifetime) = &receiver.lifetime {
        rendered.push_str(&format!("'{} ", lifetime.kind.name));
    }
    if receiver.mutable {
        rendered.push_str("mut ");
    }
    rendered.push_str("self");
    rendered
}

fn render_trait_signature(signature: &TraitSignature, source: &SourceFile) -> String {
    format!(
        "fn {}{}({}){}",
        signature.name.kind.name,
        render_generics_inline(signature.generics.as_ref(), source),
        signature
            .params
            .iter()
            .map(|parameter| render_param(parameter, source))
            .collect::<Vec<_>>()
            .join(", "),
        render_ret(signature.ret.as_ref(), source)
    )
}

fn render_assoc_type_decl(declaration: &AssocTypeDecl, source: &SourceFile) -> String {
    let bounds = declaration
        .bounds
        .as_ref()
        .map(|bounds| format!(": {}", render_bounds(bounds, source)))
        .unwrap_or_default();
    format!("type {}{bounds}", declaration.name.kind.name)
}

/// Renders a type expression.
pub(crate) fn render_type(ty: &Type, source: &SourceFile) -> String {
    let base = match &ty.kind.base {
        BaseType::Reference {
            lifetime,
            mutable,
            inner,
        } => {
            let lifetime = lifetime
                .as_ref()
                .map(|lifetime| format!("'{} ", lifetime.kind.name))
                .unwrap_or_default();
            let mutable = if *mutable { "mut " } else { "" };
            format!("&{lifetime}{mutable}{}", render_type(inner, source))
        }
        BaseType::Pointer { mutable, inner } => {
            let kind = if *mutable { "*mut" } else { "*const" };
            format!("{kind} {}", render_type(inner, source))
        }
        BaseType::Array { element, length } => format!(
            "[{}; {}]",
            render_type(element, source),
            span_text(source, length.span).unwrap_or_else(|| "_".to_owned())
        ),
        BaseType::Slice(element) => format!("[{}]", render_type(element, source)),
        BaseType::Tuple(items) => {
            let rendered: Vec<_> = items.iter().map(|item| render_type(item, source)).collect();
            if rendered.len() == 1 {
                format!("({},)", rendered[0])
            } else {
                format!("({})", rendered.join(", "))
            }
        }
        BaseType::Function { params, ret } => {
            let params: Vec<_> = params
                .iter()
                .map(|param| render_type(param, source))
                .collect();
            let ret = ret
                .as_ref()
                .map(|ret| format!(" -> {}", render_type(ret, source)))
                .unwrap_or_default();
            format!("fn({}){ret}", params.join(", "))
        }
        BaseType::Dyn(bounds) => {
            format!("dyn {}", render_bound_list(bounds, source))
        }
        BaseType::ImplTrait(bounds) => {
            format!("impl {}", render_bound_list(bounds, source))
        }
        BaseType::Never => "!".to_owned(),
        BaseType::Infer => "_".to_owned(),
        BaseType::Path(path) => render_type_path(path, source),
        BaseType::Paren(inner) => format!("({})", render_type(inner, source)),
    };
    ty.kind
        .tag_clause
        .as_ref()
        .map(|clause| format!("{base} {}", render_tag_clause(clause, source)))
        .unwrap_or(base)
}

/// Renders a type path.
pub(crate) fn render_type_path(path: &TypePath, source: &SourceFile) -> String {
    match &path.kind {
        TypePathKind::Plain {
            leading_colon,
            segments,
        } => {
            let joined = segments
                .iter()
                .map(|segment| render_type_segment(segment, source))
                .collect::<Vec<_>>()
                .join("::");
            if *leading_colon {
                format!("::{joined}")
            } else {
                joined
            }
        }
        TypePathKind::Qualified {
            ty,
            trait_path,
            segments,
        } => {
            let qualifier = match trait_path {
                Some(trait_path) => format!(
                    "<{} as {}>",
                    render_type(ty, source),
                    render_type_path(trait_path, source)
                ),
                None => format!("<{}>", render_type(ty, source)),
            };
            let joined = segments
                .iter()
                .map(|segment| render_type_segment(segment, source))
                .collect::<Vec<_>>()
                .join("::");
            format!("{qualifier}::{joined}")
        }
    }
}

fn render_type_segment(segment: &coralc_ast::path::TypeSegment, source: &SourceFile) -> String {
    let TypeSegmentKind {
        ident,
        args,
        parenthesized,
    } = &segment.kind;
    let mut rendered = render_path_ident(ident);
    if let Some(args) = args {
        rendered.push_str(&render_generic_args(args, source));
    }
    if let Some(args) = parenthesized {
        let params: Vec<_> = args
            .params
            .iter()
            .map(|param| render_type(param, source))
            .collect();
        let ret = args
            .ret
            .as_ref()
            .map(|ret| format!(" -> {}", render_type(ret, source)))
            .unwrap_or_default();
        rendered.push_str(&format!("({}){ret}", params.join(", ")));
    }
    rendered
}

/// Renders an expression path used as a const argument.
fn render_expr_path(path: &ExprPath, source: &SourceFile) -> String {
    match &path.kind {
        ExprPathKind::Plain {
            leading_colon,
            segments,
        } => {
            let joined = segments
                .iter()
                .map(|segment| {
                    let mut rendered = render_path_ident(&segment.kind.ident);
                    if let Some(generics) = &segment.kind.generics {
                        rendered.push_str("::");
                        rendered.push_str(&render_generic_args(generics, source));
                    }
                    rendered
                })
                .collect::<Vec<_>>()
                .join("::");
            if *leading_colon {
                format!("::{joined}")
            } else {
                joined
            }
        }
        ExprPathKind::Qualified {
            ty,
            trait_path,
            segments,
        } => {
            let qualifier = match trait_path {
                Some(trait_path) => format!(
                    "<{} as {}>",
                    render_type(ty, source),
                    render_type_path(trait_path, source)
                ),
                None => format!("<{}>", render_type(ty, source)),
            };
            let joined = segments
                .iter()
                .map(|segment| {
                    let mut rendered = render_path_ident(&segment.kind.ident);
                    if let Some(generics) = &segment.kind.generics {
                        rendered.push_str("::");
                        rendered.push_str(&render_generic_args(generics, source));
                    }
                    rendered
                })
                .collect::<Vec<_>>()
                .join("::");
            format!("{qualifier}::{joined}")
        }
    }
}

fn render_generic_args(args: &GenericArgs, source: &SourceFile) -> String {
    let rendered: Vec<_> = args
        .kind
        .args
        .iter()
        .map(|arg| match &arg.kind {
            GenericArgKind::Lifetime(lifetime) => format!("'{}", lifetime.kind.name),
            GenericArgKind::Type(ty) => render_type(ty, source),
            GenericArgKind::Const(value) => render_const_arg(value, source),
            GenericArgKind::Assoc { name, ty } => {
                format!("{} = {}", name.kind.name, render_type(ty, source))
            }
        })
        .collect();
    format!("<{}>", rendered.join(", "))
}

fn render_const_arg(value: &coralc_ast::path::ConstArg, source: &SourceFile) -> String {
    match &value.kind {
        ConstArgKind::Literal(literal) => {
            literal_text(literal, source).unwrap_or_else(|| "_".to_owned())
        }
        ConstArgKind::Path(path) => render_expr_path(path, source),
        ConstArgKind::Shape(items) => {
            let rendered: Vec<_> = items
                .iter()
                .map(|item| render_const_arg(item, source))
                .collect();
            format!("[{}]", rendered.join(", "))
        }
        ConstArgKind::Block(expr) => {
            span_text(source, expr.span).unwrap_or_else(|| "{ _ }".to_owned())
        }
    }
}

/// Renders a tag expression.
pub(crate) fn render_tag(tag: &TagExpr) -> String {
    match &tag.kind {
        TagExprKind::Atom(ident) => ident.kind.name.clone(),
        TagExprKind::Not(inner) => format!("!{}", render_tag(inner)),
        TagExprKind::Diff(left, right) => format!("{} - {}", render_tag(left), render_tag(right)),
        TagExprKind::And(left, right) => format!("{} & {}", render_tag(left), render_tag(right)),
        TagExprKind::Or(left, right) => format!("{} | {}", render_tag(left), render_tag(right)),
        TagExprKind::Paren(inner) => format!("({})", render_tag(inner)),
    }
}

fn render_tag_clause(clause: &TagClause, _source: &SourceFile) -> String {
    let keyword = if clause.positive { "with" } else { "without" };
    format!("{keyword} {}", render_tag(&clause.tag))
}

/// Renders a bounds list such as `Send + 'a`.
pub(crate) fn render_bounds(bounds: &Bounds, source: &SourceFile) -> String {
    render_bound_list(&bounds.kind.bounds, source)
}

fn render_bound_list(bounds: &[Bound], source: &SourceFile) -> String {
    bound_strings_inner(bounds, source).join(" + ")
}

fn bound_strings(bounds: &Bounds, source: &SourceFile) -> Vec<String> {
    bound_strings_inner(&bounds.kind.bounds, source)
}

fn bound_strings_inner(bounds: &[Bound], source: &SourceFile) -> Vec<String> {
    bounds
        .iter()
        .map(|bound| match bound {
            Bound::Lifetime(lifetime) => format!("'{}", lifetime.kind.name),
            Bound::Trait { questioned, path } => {
                let prefix = if *questioned { "?" } else { "" };
                format!("{prefix}{}", render_type_path(path, source))
            }
        })
        .collect()
}

pub(crate) fn generics_parts(
    generics: Option<&Generics>,
    source: &SourceFile,
) -> (Vec<String>, Vec<String>) {
    let Some(generics) = generics else {
        return (Vec::new(), Vec::new());
    };
    let mut parameters = Vec::new();
    let mut lifetimes = Vec::new();
    for parameter in &generics.kind.params {
        match &parameter.kind {
            GenericParamKind::Lifetime { name, bounds, .. } => {
                let mut rendered = format!("'{}", name.kind.name);
                if !bounds.is_empty() {
                    let bounds: Vec<_> = bounds
                        .iter()
                        .map(|bound| format!("'{}", bound.kind.name))
                        .collect();
                    rendered.push_str(&format!(": {}", bounds.join(" + ")));
                }
                lifetimes.push(rendered);
            }
            GenericParamKind::Type { name, bounds, .. } => {
                let mut rendered = name.kind.name.clone();
                if let Some(bounds) = bounds {
                    rendered.push_str(&format!(": {}", render_bounds(bounds, source)));
                }
                parameters.push(rendered);
            }
            GenericParamKind::Const { name, ty, .. } => {
                parameters.push(format!(
                    "const {}: {}",
                    name.kind.name,
                    render_type(ty, source)
                ));
            }
        }
    }
    (parameters, lifetimes)
}

fn render_generics_inline(generics: Option<&Generics>, source: &SourceFile) -> String {
    let (parameters, lifetimes) = generics_parts(generics, source);
    let all: Vec<_> = lifetimes.into_iter().chain(parameters).collect();
    if all.is_empty() {
        String::new()
    } else {
        format!("<{}>", all.join(", "))
    }
}

pub(crate) fn render_where(clause: &WhereClause, source: &SourceFile) -> String {
    let predicates: Vec<_> = clause
        .kind
        .predicates
        .iter()
        .map(|predicate| match &predicate.kind {
            WherePredicateKind::Lifetime { lifetime, bounds } => {
                let bounds: Vec<_> = bounds
                    .iter()
                    .map(|bound| format!("'{}", bound.kind.name))
                    .collect();
                format!("'{}: {}", lifetime.kind.name, bounds.join(" + "))
            }
            WherePredicateKind::Type { ty, bounds } => {
                format!(
                    "{}: {}",
                    render_type(ty, source),
                    render_bounds(bounds, source)
                )
            }
        })
        .collect();
    format!("where {}", predicates.join(", "))
}

fn render_contract(contract: &Contract, _source: &SourceFile) -> String {
    let mut clauses = Vec::new();
    for clause in &contract.kind.clauses {
        let keyword = match clause.kind.modifier {
            ClauseModifier::Ensures => "ensures",
            ClauseModifier::Preserves => "preserves",
            ClauseModifier::Break => "break",
        };
        let items: Vec<_> = clause
            .kind
            .items
            .iter()
            .map(|item| {
                let target = match &item.kind.target {
                    ContractTarget::Ident(ident) => ident.kind.name.clone(),
                    ContractTarget::SelfValue => "self".to_owned(),
                };
                format!("{target}: {}", render_tag(&item.kind.tag))
            })
            .collect();
        clauses.push(format!("{keyword} {}", items.join(", ")));
    }
    clauses.join(" ")
}

fn render_ret(ret: Option<&Type>, source: &SourceFile) -> String {
    ret.map(|ret| format!(" -> {}", render_type(ret, source)))
        .unwrap_or_default()
}

fn render_path_ident(ident: &coralc_ast::path::PathIdent) -> String {
    match &ident.kind {
        PathIdentKind::Ident(name) => name.clone(),
        PathIdentKind::SelfValue => "self".to_owned(),
        PathIdentKind::SelfType => "Self".to_owned(),
        PathIdentKind::Super => "super".to_owned(),
        PathIdentKind::Crate => "crate".to_owned(),
    }
}

fn span_text(source: &SourceFile, span: Span) -> Option<String> {
    let text = source.span_text(span)?;
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}
