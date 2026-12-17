//! Canonical rendering of Coral signatures into metadata strings.
//!
//! Rendered strings contain no spans, node identifiers or source paths, so
//! metadata stays stable across edits that do not change the signature.

use coralc_ast::attr::{Attribute, AttributeInput, Field, Restriction, Visibility};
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
    ConstArgKind, ExprPath, ExprPathKind, ExprSegment, GenericArgKind, GenericArgs, PathIdentKind,
    TypePath, TypePathKind, TypeSegmentKind,
};
use coralc_ast::tags::{TagClause, TagExpr, TagExprKind};
use coralc_ast::types::{BaseType, Type};
use coralc_hir::hir::{HirTraitItem, HirTraitItemKind};
use coralc_lexer::token::{TokenKind, TokenTree};
use coralc_span::{Sources, Span};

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
pub(crate) fn render_attributes(attrs: &[Attribute], sources: Sources<'_>) -> Vec<String> {
    attrs
        .iter()
        .map(|attribute| {
            span_text(sources, attribute.span).unwrap_or_else(|| {
                if attribute.kind.inner {
                    "#![attribute]".to_owned()
                } else {
                    "#[attribute]".to_owned()
                }
            })
        })
        .collect()
}

/// Returns whether an attribute list carries a `#[repr(C)]` spec.
///
/// Detection reads the attribute path and its token structure, so a doc string
/// mentioning `repr(C)` does not count and whitespace inside `#[repr( C )]`
/// does not hide the request.
pub(crate) fn has_repr_c(attrs: &[Attribute], sources: Sources<'_>) -> bool {
    attrs.iter().any(|attribute| {
        is_repr_attribute(attribute)
            && matches!(&attribute.kind.input,
                Some(AttributeInput::Paren(trees))
                    if trees.iter().any(|tree| top_level_ident(tree, sources) == Some("C")))
    })
}

/// Returns whether the attribute is the bare `repr` path.
fn is_repr_attribute(attribute: &Attribute) -> bool {
    let path = &attribute.kind.path.kind;
    !path.leading_colon
        && path.segments.len() == 1
        && matches!(&path.segments[0].kind, PathIdentKind::Ident(name) if name == "repr")
}

/// Returns an identifier token's spelling, only for a plain token tree.
fn top_level_ident<'a>(tree: &TokenTree, sources: Sources<'a>) -> Option<&'a str> {
    match tree {
        TokenTree::Token(token) if matches!(token.kind, TokenKind::Ident) => {
            sources.span_text(token.span)
        }
        _ => None,
    }
}

/// Renders an optional extern ABI qualifier.
pub(crate) fn render_abi(qualifiers: &FnQualifiers, sources: Sources<'_>) -> Option<String> {
    match &qualifiers.extern_abi {
        None => None,
        Some(None) => Some("C".to_owned()),
        Some(Some(literal)) => abi_text(literal, sources).or_else(|| Some("C".to_owned())),
    }
}

/// Renders an ABI literal without surrounding quotes.
pub(crate) fn abi_text(literal: &Literal, sources: Sources<'_>) -> Option<String> {
    literal_text(literal, sources).map(|text| text.trim_matches('"').to_owned())
}

/// Renders a literal through its source span.
pub(crate) fn literal_text(literal: &Literal, sources: Sources<'_>) -> Option<String> {
    span_text(sources, literal.span)
}

/// Builds a function-like signature.
pub(crate) fn function_signature(
    generics: Option<&Generics>,
    params: &[Param],
    ret: Option<&Type>,
    contract: Option<&Contract>,
    where_clause: Option<&WhereClause>,
    sources: Sources<'_>,
) -> SignatureMetadata {
    let (parameters, lifetimes) = generics_parts(generics, sources);
    SignatureMetadata {
        generics: parameters,
        lifetimes,
        params: params
            .iter()
            .map(|parameter| render_param(parameter, sources))
            .collect(),
        ret: ret.map(|ty| render_type(ty, sources)),
        contracts: contract.map(|contract| render_contract(contract, sources)),
        where_clause: where_clause.map(|clause| render_where(clause, sources)),
        supertraits: Vec::new(),
    }
}

/// Builds a signature with only generics and a value type.
pub(crate) fn value_signature(ty: &Type, sources: Sources<'_>) -> SignatureMetadata {
    SignatureMetadata {
        generics: Vec::new(),
        lifetimes: Vec::new(),
        params: Vec::new(),
        ret: Some(render_type(ty, sources)),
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

/// Renders named fields as `name: type` parameter strings.
fn named_field_params(fields: &[Field], sources: Sources<'_>) -> Vec<String> {
    fields
        .iter()
        .map(|field| {
            format!(
                "{}: {}",
                field.kind.name.kind.name,
                render_type(&field.kind.ty, sources)
            )
        })
        .collect()
}

/// Joins expression path segments with `::`, rendering turbofish arguments.
fn join_expr_segments(segments: &[ExprSegment], sources: Sources<'_>) -> String {
    segments
        .iter()
        .map(|segment| {
            let mut rendered = render_path_ident(&segment.kind.ident);
            if let Some(generics) = &segment.kind.generics {
                rendered.push_str("::");
                rendered.push_str(&render_generic_args(generics, sources));
            }
            rendered
        })
        .collect::<Vec<_>>()
        .join("::")
}

/// Builds a struct-like signature whose params are fields.
pub(crate) fn struct_signature(
    generics: Option<&Generics>,
    kind: &StructKind,
    sources: Sources<'_>,
) -> SignatureMetadata {
    let (parameters, lifetimes) = generics_parts(generics, sources);
    let params = match kind {
        StructKind::Named(fields) => named_field_params(fields, sources),
        StructKind::Tuple(fields) => fields
            .iter()
            .enumerate()
            .map(|(index, field)| format!("{index}: {}", render_type(&field.kind.ty, sources)))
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
    sources: Sources<'_>,
) -> SignatureMetadata {
    let (parameters, lifetimes) = generics_parts(generics, sources);
    let params = variants
        .iter()
        .map(|variant| {
            let name = &variant.kind.name.kind.name;
            match &variant.kind.fields {
                VariantFields::Unit => name.clone(),
                VariantFields::Tuple(fields) => {
                    let rendered: Vec<_> = fields
                        .iter()
                        .map(|field| render_type(&field.kind.ty, sources))
                        .collect();
                    format!("{name}({})", rendered.join(", "))
                }
                VariantFields::Struct(fields) => {
                    let rendered = named_field_params(fields, sources);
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
    sources: Sources<'_>,
) -> SignatureMetadata {
    let (parameters, lifetimes) = generics_parts(generics, sources);
    let params = named_field_params(fields, sources);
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
    sources: Sources<'_>,
) -> SignatureMetadata {
    let (parameters, lifetimes) = generics_parts(generics, sources);
    let traits = supertraits
        .map(|bounds| bound_strings(bounds, sources))
        .unwrap_or_default();
    let params = items
        .iter()
        .map(|item| match &item.kind {
            HirTraitItemKind::Method(method) => format!(
                "fn {}{}({}){}{}",
                method.name.kind.name,
                render_generics_inline(method.generics.as_ref(), sources),
                method
                    .params
                    .iter()
                    .map(|parameter| render_param(parameter, sources))
                    .collect::<Vec<_>>()
                    .join(", "),
                render_ret(method.ret.as_ref(), sources),
                method
                    .where_clause
                    .as_ref()
                    .map(|clause| format!(" {}", render_where(clause, sources)))
                    .unwrap_or_default()
            ),
            HirTraitItemKind::Signature(signature) => render_trait_signature(signature, sources),
            HirTraitItemKind::AssocType(declaration) => {
                render_assoc_type_decl(declaration, sources)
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
        supertraits: traits,
    }
}

/// Builds a signature for a type alias.
pub(crate) fn alias_signature(
    generics: Option<&Generics>,
    ty: &Type,
    where_clause: Option<&WhereClause>,
    sources: Sources<'_>,
) -> SignatureMetadata {
    let (parameters, lifetimes) = generics_parts(generics, sources);
    SignatureMetadata {
        generics: parameters,
        lifetimes,
        params: Vec::new(),
        ret: Some(render_type(ty, sources)),
        contracts: None,
        where_clause: where_clause.map(|clause| render_where(clause, sources)),
        supertraits: Vec::new(),
    }
}

/// Renders a parameter.
pub(crate) fn render_param(parameter: &Param, sources: Sources<'_>) -> String {
    match &parameter.kind {
        ParamKind::Receiver(receiver) => render_receiver(receiver),
        ParamKind::Typed { pattern, ty } => {
            let pattern = span_text(sources, pattern.span).unwrap_or_else(|| "_".to_owned());
            match ty {
                Some(ty) => format!("{pattern}: {}", render_type(ty, sources)),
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

fn render_trait_signature(signature: &TraitSignature, sources: Sources<'_>) -> String {
    format!(
        "fn {}{}({}){}",
        signature.name.kind.name,
        render_generics_inline(signature.generics.as_ref(), sources),
        signature
            .params
            .iter()
            .map(|parameter| render_param(parameter, sources))
            .collect::<Vec<_>>()
            .join(", "),
        render_ret(signature.ret.as_ref(), sources)
    )
}

fn render_assoc_type_decl(declaration: &AssocTypeDecl, sources: Sources<'_>) -> String {
    let bounds = declaration
        .bounds
        .as_ref()
        .map(|bounds| format!(": {}", render_bounds(bounds, sources)))
        .unwrap_or_default();
    format!("type {}{bounds}", declaration.name.kind.name)
}

/// Renders a type expression.
pub(crate) fn render_type(ty: &Type, sources: Sources<'_>) -> String {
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
            format!("&{lifetime}{mutable}{}", render_type(inner, sources))
        }
        BaseType::Pointer { mutable, inner } => {
            let kind = if *mutable { "*mut" } else { "*const" };
            format!("{kind} {}", render_type(inner, sources))
        }
        BaseType::Array { element, length } => format!(
            "[{}; {}]",
            render_type(element, sources),
            span_text(sources, length.span).unwrap_or_else(|| "_".to_owned())
        ),
        BaseType::Slice(element) => format!("[{}]", render_type(element, sources)),
        BaseType::Tuple(items) => {
            let rendered: Vec<_> = items
                .iter()
                .map(|item| render_type(item, sources))
                .collect();
            if rendered.len() == 1 {
                format!("({},)", rendered[0])
            } else {
                format!("({})", rendered.join(", "))
            }
        }
        BaseType::Function { params, ret } => {
            let params: Vec<_> = params
                .iter()
                .map(|param| render_type(param, sources))
                .collect();
            let ret = ret
                .as_ref()
                .map(|ret| format!(" -> {}", render_type(ret, sources)))
                .unwrap_or_default();
            format!("fn({}){ret}", params.join(", "))
        }
        BaseType::Dyn(bounds) => {
            format!("dyn {}", render_bound_list(bounds, sources))
        }
        BaseType::ImplTrait(bounds) => {
            format!("impl {}", render_bound_list(bounds, sources))
        }
        BaseType::Never => "!".to_owned(),
        BaseType::Infer => "_".to_owned(),
        BaseType::Path(path) => render_type_path(path, sources),
        BaseType::Paren(inner) => format!("({})", render_type(inner, sources)),
    };
    ty.kind
        .tag_clause
        .as_ref()
        .map(|clause| format!("{base} {}", render_tag_clause(clause, sources)))
        .unwrap_or(base)
}

/// Renders a type path.
pub(crate) fn render_type_path(path: &TypePath, sources: Sources<'_>) -> String {
    match &path.kind {
        TypePathKind::Plain {
            leading_colon,
            segments,
        } => {
            let joined = segments
                .iter()
                .map(|segment| render_type_segment(segment, sources))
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
                    render_type(ty, sources),
                    render_type_path(trait_path, sources)
                ),
                None => format!("<{}>", render_type(ty, sources)),
            };
            let joined = segments
                .iter()
                .map(|segment| render_type_segment(segment, sources))
                .collect::<Vec<_>>()
                .join("::");
            format!("{qualifier}::{joined}")
        }
    }
}

fn render_type_segment(segment: &coralc_ast::path::TypeSegment, sources: Sources<'_>) -> String {
    let TypeSegmentKind {
        ident,
        args,
        parenthesized,
    } = &segment.kind;
    let mut rendered = render_path_ident(ident);
    if let Some(args) = args {
        rendered.push_str(&render_generic_args(args, sources));
    }
    if let Some(args) = parenthesized {
        let params: Vec<_> = args
            .params
            .iter()
            .map(|param| render_type(param, sources))
            .collect();
        let ret = args
            .ret
            .as_ref()
            .map(|ret| format!(" -> {}", render_type(ret, sources)))
            .unwrap_or_default();
        rendered.push_str(&format!("({}){ret}", params.join(", ")));
    }
    rendered
}

/// Renders an expression path used as a const argument.
fn render_expr_path(path: &ExprPath, sources: Sources<'_>) -> String {
    match &path.kind {
        ExprPathKind::Plain {
            leading_colon,
            segments,
        } => {
            let joined = join_expr_segments(segments, sources);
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
                    render_type(ty, sources),
                    render_type_path(trait_path, sources)
                ),
                None => format!("<{}>", render_type(ty, sources)),
            };
            let joined = join_expr_segments(segments, sources);
            format!("{qualifier}::{joined}")
        }
    }
}

fn render_generic_args(args: &GenericArgs, sources: Sources<'_>) -> String {
    let rendered: Vec<_> = args
        .kind
        .args
        .iter()
        .map(|arg| match &arg.kind {
            GenericArgKind::Lifetime(lifetime) => format!("'{}", lifetime.kind.name),
            GenericArgKind::Type(ty) => render_type(ty, sources),
            GenericArgKind::Const(value) => render_const_arg(value, sources),
            GenericArgKind::Assoc { name, ty } => {
                format!("{} = {}", name.kind.name, render_type(ty, sources))
            }
        })
        .collect();
    format!("<{}>", rendered.join(", "))
}

fn render_const_arg(value: &coralc_ast::path::ConstArg, sources: Sources<'_>) -> String {
    match &value.kind {
        ConstArgKind::Literal(literal) => {
            literal_text(literal, sources).unwrap_or_else(|| "_".to_owned())
        }
        ConstArgKind::Path(path) => render_expr_path(path, sources),
        ConstArgKind::Shape(items) => {
            let rendered: Vec<_> = items
                .iter()
                .map(|item| render_const_arg(item, sources))
                .collect();
            format!("[{}]", rendered.join(", "))
        }
        ConstArgKind::Block(expr) => {
            span_text(sources, expr.span).unwrap_or_else(|| "{ _ }".to_owned())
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

fn render_tag_clause(clause: &TagClause, _sources: Sources<'_>) -> String {
    let keyword = if clause.positive { "with" } else { "without" };
    format!("{keyword} {}", render_tag(&clause.tag))
}

/// Renders a bounds list such as `Send + 'a`.
pub(crate) fn render_bounds(bounds: &Bounds, sources: Sources<'_>) -> String {
    render_bound_list(&bounds.kind.bounds, sources)
}

fn render_bound_list(bounds: &[Bound], sources: Sources<'_>) -> String {
    bound_strings_inner(bounds, sources).join(" + ")
}

fn bound_strings(bounds: &Bounds, sources: Sources<'_>) -> Vec<String> {
    bound_strings_inner(&bounds.kind.bounds, sources)
}

fn bound_strings_inner(bounds: &[Bound], sources: Sources<'_>) -> Vec<String> {
    bounds
        .iter()
        .map(|bound| match bound {
            Bound::Lifetime(lifetime) => format!("'{}", lifetime.kind.name),
            Bound::Trait { questioned, path } => {
                let prefix = if *questioned { "?" } else { "" };
                format!("{prefix}{}", render_type_path(path, sources))
            }
        })
        .collect()
}

pub(crate) fn generics_parts(
    generics: Option<&Generics>,
    sources: Sources<'_>,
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
                    rendered.push_str(&format!(": {}", render_bounds(bounds, sources)));
                }
                parameters.push(rendered);
            }
            GenericParamKind::Const { name, ty, .. } => {
                parameters.push(format!(
                    "const {}: {}",
                    name.kind.name,
                    render_type(ty, sources)
                ));
            }
        }
    }
    (parameters, lifetimes)
}

fn render_generics_inline(generics: Option<&Generics>, sources: Sources<'_>) -> String {
    let (parameters, lifetimes) = generics_parts(generics, sources);
    let all: Vec<_> = lifetimes.into_iter().chain(parameters).collect();
    if all.is_empty() {
        String::new()
    } else {
        format!("<{}>", all.join(", "))
    }
}

pub(crate) fn render_where(clause: &WhereClause, sources: Sources<'_>) -> String {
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
                    render_type(ty, sources),
                    render_bounds(bounds, sources)
                )
            }
        })
        .collect();
    format!("where {}", predicates.join(", "))
}

fn render_contract(contract: &Contract, _sources: Sources<'_>) -> String {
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

fn render_ret(ret: Option<&Type>, sources: Sources<'_>) -> String {
    ret.map(|ret| format!(" -> {}", render_type(ret, sources)))
        .unwrap_or_default()
}

fn render_path_ident(ident: &coralc_ast::path::PathIdent) -> String {
    ident.kind.as_name().to_owned()
}

fn span_text(sources: Sources<'_>, span: Span) -> Option<String> {
    let text = sources.span_text(span)?;
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}
