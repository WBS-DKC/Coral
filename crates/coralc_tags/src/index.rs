//! Tag declarations, expansion and well-formedness checking.
//!
//! The index predeclares the built-in tags (`ascending`, `descending`,
//! `sorted`, `dirty`), classifies user declarations into guarantee and taint
//! atoms, and expands every tag into a propositional formula over atoms
//! (`Coral_标签系统规格.md` §3). Expansion is memoized and reports undefined
//! references, cycles, non-homogeneous definitions and modifier conflicts.

use std::collections::{BTreeMap, BTreeSet};

use coralc_ast::generics::Bound;
use coralc_ast::items::{ExternItemKind, Param, ParamKind, StructKind, Tag, VariantFields};
use coralc_ast::node::Ident;
use coralc_ast::path::{GenericArgKind, TypePath, TypePathKind};
use coralc_ast::tags::{TagClause, TagExpr, TagExprKind};
use coralc_ast::types::{BaseType, Type};
use coralc_diag::{Diagnostic, messages};
use coralc_hir::hir::{
    HirCrate, HirImplItemKind, HirItem, HirItemKind, HirModuleBody, HirTraitItemKind,
};
use coralc_span::Span;

use crate::formula::Formula;

/// Maximum number of atoms a single tag expression may expand to.
pub const ATOM_LIMIT: usize = 256;

/// Analysis class of a tag atom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TagClass {
    /// Three-valued must property of a value.
    Guarantee,
    /// Two-valued may taint (such as `dirty`).
    Taint,
}

/// Classification of an atomic tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtomInfo {
    /// Guarantee or taint.
    pub class: TagClass,
    /// Fragile atoms lose their guarantee on writes.
    pub fragile: bool,
    /// Infectious atoms survive deep copies.
    pub infectious: bool,
}

impl AtomInfo {
    const GUARANTEE_STABLE: Self = Self {
        class: TagClass::Guarantee,
        fragile: false,
        infectious: false,
    };

    const GUARANTEE_FRAGILE: Self = Self {
        class: TagClass::Guarantee,
        fragile: true,
        infectious: false,
    };

    const GUARANTEE_FRAGILE_INFECTIOUS: Self = Self {
        class: TagClass::Guarantee,
        fragile: true,
        infectious: true,
    };

    const TAINT: Self = Self {
        class: TagClass::Taint,
        fragile: false,
        infectious: true,
    };
}

/// One collected user declaration.
struct UserDecl {
    name: String,
    span: Span,
    fragile: bool,
    infectious: bool,
    definition: Option<TagExpr>,
}

/// Expanded tag table.
#[derive(Clone, Debug, Default)]
pub struct TagIndex {
    atoms: BTreeMap<String, AtomInfo>,
    expansions: BTreeMap<String, Formula>,
    invalid: BTreeSet<String>,
}

impl TagIndex {
    /// Builds the index from the crate, reporting well-formedness errors.
    #[must_use]
    pub fn build(krate: &HirCrate) -> (Self, Vec<Diagnostic>) {
        let mut index = Self::with_builtins();
        let mut diagnostics = Vec::new();
        let mut decls = Vec::new();
        collect_decls(&krate.items, &mut decls);
        let mut user: BTreeMap<String, UserDecl> = BTreeMap::new();
        for decl in decls {
            let name = decl.name.kind.name.clone();
            if index.expansions.contains_key(&name) {
                diagnostics.push(
                    Diagnostic::error(
                        messages::TAG_UNDEFINED_CODE,
                        messages::TAG_BUILTIN_REDEFINITION,
                        decl.name.span,
                    )
                    .with_arg("name", name),
                );
                continue;
            }
            if user.contains_key(&name) {
                diagnostics.push(
                    Diagnostic::error(
                        messages::TAG_UNDEFINED_CODE,
                        messages::TAG_DUPLICATE_DEFINITION,
                        decl.name.span,
                    )
                    .with_arg("name", name),
                );
                continue;
            }
            user.insert(
                name.clone(),
                UserDecl {
                    name,
                    span: decl.name.span,
                    fragile: decl.fragile,
                    infectious: decl.infectious,
                    definition: decl.definition.clone(),
                },
            );
        }

        let mut resolver = Resolver {
            atoms: &mut index.atoms,
            expansions: &mut index.expansions,
            invalid: &mut index.invalid,
            user: &user,
            diagnostics: &mut diagnostics,
            reported_undefined: BTreeSet::new(),
            visiting: Vec::new(),
        };
        for decl in user.values() {
            resolver.register_atom(decl);
        }
        let names: Vec<String> = user.keys().cloned().collect();
        for name in &names {
            let Some(decl) = user.get(name) else {
                continue;
            };
            if decl.definition.is_none() {
                continue;
            }
            if let Some(formula) = resolver.resolve_name(name) {
                resolver.check_definition(decl, &formula);
            }
        }
        (index, diagnostics)
    }

    /// Seeds the four predeclared tags.
    fn with_builtins() -> Self {
        let mut index = Self {
            atoms: BTreeMap::new(),
            expansions: BTreeMap::new(),
            invalid: BTreeSet::new(),
        };
        index.atoms.insert(
            "ascending".to_owned(),
            AtomInfo::GUARANTEE_FRAGILE_INFECTIOUS,
        );
        index.atoms.insert(
            "descending".to_owned(),
            AtomInfo::GUARANTEE_FRAGILE_INFECTIOUS,
        );
        index.atoms.insert("dirty".to_owned(), AtomInfo::TAINT);
        index
            .expansions
            .insert("ascending".to_owned(), Formula::atom("ascending"));
        index
            .expansions
            .insert("descending".to_owned(), Formula::atom("descending"));
        index
            .expansions
            .insert("dirty".to_owned(), Formula::atom("dirty"));
        index.expansions.insert(
            "sorted".to_owned(),
            Formula::atom("ascending").or(Formula::atom("descending")),
        );
        index
    }

    /// Returns the classification of an atomic tag.
    #[must_use]
    pub fn atom(&self, name: &str) -> Option<AtomInfo> {
        self.atoms.get(name).copied()
    }

    /// Iterates over all atoms in deterministic order.
    pub fn atoms(&self) -> impl Iterator<Item = (&str, &AtomInfo)> {
        self.atoms.iter().map(|(name, info)| (name.as_str(), info))
    }

    /// Returns whether `name` is a declared tag (atom or compound).
    #[must_use]
    pub fn is_declared(&self, name: &str) -> bool {
        self.expansions.contains_key(name)
    }

    /// Expands a tag name; `None` when the name was already reported invalid.
    #[must_use]
    pub fn expand_name(&self, name: &str) -> Option<Formula> {
        if self.invalid.contains(name) {
            return None;
        }
        self.expansions.get(name).cloned()
    }

    /// Expands a tag expression; `None` when the expression is invalid.
    #[must_use]
    pub fn expand(&self, expr: &TagExpr) -> Option<Formula> {
        match &expr.kind {
            TagExprKind::Atom(name) => self.expand_name(&name.kind.name),
            TagExprKind::Not(inner) => Some(!self.expand(inner)?),
            TagExprKind::Diff(left, right) => {
                let left = self.expand(left)?;
                let right = self.expand(right)?;
                Some(left.and(!right))
            }
            TagExprKind::And(left, right) => Some(self.expand(left)?.and(self.expand(right)?)),
            TagExprKind::Or(left, right) => Some(self.expand(left)?.or(self.expand(right)?)),
            TagExprKind::Paren(inner) => self.expand(inner),
        }
    }

    /// Expands a control clause, negating `without` clauses.
    #[must_use]
    pub fn expand_clause(&self, clause: &TagClause) -> Option<Formula> {
        let formula = self.expand(&clause.tag)?;
        Some(if clause.positive { formula } else { !formula })
    }
}

/// Renders a tag expression in source-like notation.
#[must_use]
pub fn tag_text(expr: &TagExpr) -> String {
    match &expr.kind {
        TagExprKind::Atom(name) => name.kind.name.clone(),
        TagExprKind::Not(inner) => format!("!{}", tag_text_prec(inner, 3)),
        TagExprKind::Diff(left, right) => {
            format!("{} - {}", tag_text_prec(left, 2), tag_text_prec(right, 2))
        }
        TagExprKind::And(left, right) => {
            format!("{} & {}", tag_text_prec(left, 2), tag_text_prec(right, 2))
        }
        TagExprKind::Or(left, right) => {
            format!("{} | {}", tag_text_prec(left, 1), tag_text_prec(right, 1))
        }
        TagExprKind::Paren(inner) => format!("({})", tag_text(inner)),
    }
}

/// Renders a clause in source-like notation; `without` clauses render the
/// negated formula so diagnostics name the actual requirement or guarantee.
#[must_use]
pub fn clause_text(clause: &TagClause) -> String {
    if clause.positive {
        tag_text(&clause.tag)
    } else {
        format!("!{}", tag_text_prec(&clause.tag, 3))
    }
}

fn tag_text_prec(expr: &TagExpr, parent: u8) -> String {
    let precedence = match &expr.kind {
        TagExprKind::Or(_, _) => 1,
        TagExprKind::Diff(_, _) | TagExprKind::And(_, _) => 2,
        TagExprKind::Paren(_) => 4,
        _ => 3,
    };
    let text = tag_text(expr);
    if precedence < parent {
        format!("({text})")
    } else {
        text
    }
}

fn collect_decls<'a>(items: &'a [HirItem], out: &mut Vec<&'a Tag>) {
    for item in items {
        match &item.kind {
            HirItemKind::Tag(tag) => out.push(tag),
            HirItemKind::Module(module) => {
                if let HirModuleBody::Inline(items) = &module.body {
                    collect_decls(items, out);
                }
            }
            _ => {}
        }
    }
}

/// Reports undeclared tag names referenced by type annotations.
///
/// Signatures own their outer clause through the callable summaries and `#`
/// checks own theirs through the dataflow; every other clause — aggregate
/// fields, `const`/`static`/alias types, nested clauses of a signature type —
/// reaches no expansion, so it is resolved here (`E-TAG-001`).
#[must_use]
pub fn check_clauses(krate: &HirCrate, index: &TagIndex) -> Vec<Diagnostic> {
    let mut sweep = ClauseSweep {
        index,
        diagnostics: Vec::new(),
    };
    sweep.items(&krate.items);
    sweep.diagnostics
}

struct ClauseSweep<'a> {
    index: &'a TagIndex,
    diagnostics: Vec<Diagnostic>,
}

impl ClauseSweep<'_> {
    fn items(&mut self, items: &[HirItem]) {
        for item in items {
            match &item.kind {
                HirItemKind::Struct(struct_item) => match &struct_item.kind {
                    StructKind::Named(fields) => {
                        for field in fields {
                            self.ty(&field.kind.ty, true);
                        }
                    }
                    StructKind::Tuple(fields) => {
                        for field in fields {
                            self.ty(&field.kind.ty, true);
                        }
                    }
                    StructKind::Unit => {}
                },
                HirItemKind::Union(union_item) => {
                    for field in &union_item.fields {
                        self.ty(&field.kind.ty, true);
                    }
                }
                HirItemKind::Enum(enum_item) => {
                    for variant in &enum_item.variants {
                        match &variant.kind.fields {
                            VariantFields::Unit => {}
                            VariantFields::Tuple(fields) => {
                                for field in fields {
                                    self.ty(&field.kind.ty, true);
                                }
                            }
                            VariantFields::Struct(fields) => {
                                for field in fields {
                                    self.ty(&field.kind.ty, true);
                                }
                            }
                        }
                    }
                }
                HirItemKind::Const(constant) => self.ty(&constant.ty, true),
                HirItemKind::Static(stat) => self.ty(&stat.ty, true),
                HirItemKind::TypeAlias(alias) => self.ty(&alias.ty, true),
                HirItemKind::Function(function) => {
                    self.signature(&function.params, function.ret.as_ref());
                }
                HirItemKind::Proc(proc) => self.signature(&proc.params, proc.ret.as_ref()),
                HirItemKind::Trait(trait_item) => {
                    for member in &trait_item.items {
                        match &member.kind {
                            HirTraitItemKind::Method(method) => {
                                self.signature(&method.params, method.ret.as_ref());
                            }
                            HirTraitItemKind::Signature(signature) => {
                                self.signature(&signature.params, signature.ret.as_ref());
                            }
                            HirTraitItemKind::AssocType(_) => {}
                        }
                    }
                }
                HirItemKind::Impl(impl_item) => {
                    for member in &impl_item.items {
                        match &member.kind {
                            HirImplItemKind::Method(method) => {
                                self.signature(&method.params, method.ret.as_ref());
                            }
                            HirImplItemKind::AssocType(alias) => self.ty(&alias.ty, true),
                        }
                    }
                }
                HirItemKind::ExternBlock(block) => {
                    for declaration in &block.items {
                        if let ExternItemKind::Static(stat) = &declaration.kind {
                            self.ty(&stat.ty, true);
                        }
                    }
                }
                HirItemKind::Module(module_item) => {
                    if let HirModuleBody::Inline(items) = &module_item.body {
                        self.items(items);
                    }
                }
                // Tag definitions, contracts and checks are resolved where
                // they are expanded.
                HirItemKind::Tag(_)
                | HirItemKind::Use(_)
                | HirItemKind::MacroDef(_)
                | HirItemKind::InnerAttribute(_) => {}
            }
        }
    }

    fn signature(&mut self, params: &[Param], ret: Option<&Type>) {
        for param in params {
            if let ParamKind::Typed { ty: Some(ty), .. } = &param.kind {
                self.ty(ty, false);
            }
        }
        if let Some(ret) = ret {
            self.ty(ret, false);
        }
    }

    /// Walks one type; `own_clause` is false when the summary owns the clause
    /// attached to the complete type.
    fn ty(&mut self, ty: &Type, own_clause: bool) {
        if own_clause && let Some(clause) = &ty.kind.tag_clause {
            self.clause(clause);
        }
        match &ty.kind.base {
            BaseType::Reference { inner, .. }
            | BaseType::Pointer { inner, .. }
            | BaseType::Slice(inner)
            | BaseType::Paren(inner) => self.ty(inner, true),
            BaseType::Array { element, .. } => self.ty(element, true),
            BaseType::Tuple(items) => {
                for item in items {
                    self.ty(item, true);
                }
            }
            BaseType::Function { params, ret } => {
                for param in params {
                    self.ty(param, true);
                }
                if let Some(ret) = ret {
                    self.ty(ret, true);
                }
            }
            BaseType::Dyn(bounds) | BaseType::ImplTrait(bounds) => {
                for bound in bounds {
                    if let Bound::Trait { path, .. } = bound {
                        self.path(path);
                    }
                }
            }
            BaseType::Path(path) => self.path(path),
            BaseType::Never | BaseType::Infer => {}
        }
    }

    fn path(&mut self, path: &TypePath) {
        let (qualifier, segments) = match &path.kind {
            TypePathKind::Plain { segments, .. } => (None, segments),
            TypePathKind::Qualified { ty, segments, .. } => (Some(ty.as_ref()), segments),
        };
        if let Some(ty) = qualifier {
            self.ty(ty, true);
        }
        for segment in segments {
            if let Some(args) = &segment.kind.args {
                for arg in &args.kind.args {
                    match &arg.kind {
                        GenericArgKind::Type(ty) | GenericArgKind::Assoc { ty, .. } => {
                            self.ty(ty, true);
                        }
                        GenericArgKind::Lifetime(_) | GenericArgKind::Const(_) => {}
                    }
                }
            }
            if let Some(parenthesized) = &segment.kind.parenthesized {
                for param in &parenthesized.params {
                    self.ty(param, true);
                }
                if let Some(ret) = &parenthesized.ret {
                    self.ty(ret, true);
                }
            }
        }
    }

    fn clause(&mut self, clause: &TagClause) {
        self.expr(&clause.tag);
    }

    fn expr(&mut self, expr: &TagExpr) {
        match &expr.kind {
            TagExprKind::Atom(name) => self.atom(name),
            TagExprKind::Not(inner) | TagExprKind::Paren(inner) => self.expr(inner),
            TagExprKind::Diff(left, right)
            | TagExprKind::And(left, right)
            | TagExprKind::Or(left, right) => {
                self.expr(left);
                self.expr(right);
            }
        }
    }

    fn atom(&mut self, name: &Ident) {
        if self.index.is_declared(&name.kind.name) {
            return;
        }
        self.diagnostics.push(
            Diagnostic::error(
                messages::TAG_UNDEFINED_CODE,
                messages::TAG_UNDEFINED,
                name.span,
            )
            .with_arg("name", name.kind.name.clone()),
        );
    }
}

struct Resolver<'a> {
    atoms: &'a mut BTreeMap<String, AtomInfo>,
    expansions: &'a mut BTreeMap<String, Formula>,
    invalid: &'a mut BTreeSet<String>,
    user: &'a BTreeMap<String, UserDecl>,
    diagnostics: &'a mut Vec<Diagnostic>,
    reported_undefined: BTreeSet<String>,
    visiting: Vec<String>,
}

impl Resolver<'_> {
    fn register_atom(&mut self, decl: &UserDecl) {
        if decl.definition.is_some() {
            return;
        }
        let info = match (decl.fragile, decl.infectious) {
            (true, true) => AtomInfo::GUARANTEE_FRAGILE_INFECTIOUS,
            (true, false) => AtomInfo::GUARANTEE_FRAGILE,
            (false, true) => AtomInfo::TAINT,
            (false, false) => AtomInfo::GUARANTEE_STABLE,
        };
        self.atoms.insert(decl.name.clone(), info);
        self.expansions
            .insert(decl.name.clone(), Formula::atom(decl.name.clone()));
    }

    /// Expands a declared compound, memoizing and reporting failures.
    fn resolve_name(&mut self, name: &str) -> Option<Formula> {
        if let Some(formula) = self.expansions.get(name) {
            return if self.invalid.contains(name) {
                None
            } else {
                Some(formula.clone())
            };
        }
        let definition = self
            .user
            .get(name)
            .and_then(|decl| decl.definition.as_ref())?;
        self.visiting.push(name.to_owned());
        let formula = self.resolve_expr(definition);
        self.visiting.pop();
        match &formula {
            Some(resolved) => {
                self.expansions.insert(name.to_owned(), resolved.clone());
            }
            None => {
                self.invalid.insert(name.to_owned());
                self.expansions.insert(name.to_owned(), Formula::False);
            }
        }
        formula
    }

    fn resolve_expr(&mut self, expr: &TagExpr) -> Option<Formula> {
        match &expr.kind {
            TagExprKind::Atom(name) => self.resolve_ref(name),
            TagExprKind::Not(inner) => Some(!self.resolve_expr(inner)?),
            TagExprKind::Diff(left, right) => {
                let left = self.resolve_expr(left)?;
                let right = self.resolve_expr(right)?;
                Some(left.and(!right))
            }
            TagExprKind::And(left, right) => {
                let left = self.resolve_expr(left)?;
                Some(left.and(self.resolve_expr(right)?))
            }
            TagExprKind::Or(left, right) => {
                let left = self.resolve_expr(left)?;
                Some(left.or(self.resolve_expr(right)?))
            }
            TagExprKind::Paren(inner) => self.resolve_expr(inner),
        }
    }

    fn resolve_ref(&mut self, name: &Ident) -> Option<Formula> {
        let spelling = name.kind.name.clone();
        if let Some(formula) = self.expansions.get(&spelling) {
            return if self.invalid.contains(&spelling) {
                None
            } else {
                Some(formula.clone())
            };
        }
        if !self.user.contains_key(&spelling) {
            if self.reported_undefined.insert(spelling.clone()) {
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TAG_UNDEFINED_CODE,
                        messages::TAG_UNDEFINED,
                        name.span,
                    )
                    .with_arg("name", spelling),
                );
            }
            return None;
        }
        if self.visiting.contains(&spelling) {
            self.diagnostics.push(
                Diagnostic::error(messages::TAG_CYCLE_CODE, messages::TAG_CYCLE, name.span)
                    .with_arg("name", spelling),
            );
            return None;
        }
        self.resolve_name(&spelling)
    }

    fn check_definition(&mut self, decl: &UserDecl, formula: &Formula) {
        if decl.definition.is_none() {
            return;
        }
        let atom_names: BTreeSet<&str> = formula.atoms();
        if atom_names.len() > ATOM_LIMIT {
            self.diagnostics.push(
                Diagnostic::error(
                    messages::TAG_MODIFIER_CODE,
                    messages::TAG_EXPRESSION_LIMIT,
                    decl.span,
                )
                .with_arg("limit", i64::try_from(ATOM_LIMIT).unwrap_or(256))
                .with_arg("name", decl.name.clone()),
            );
            return;
        }
        let mut classes = BTreeSet::new();
        let mut all_fragile = true;
        let mut all_infectious = true;
        for atom in &atom_names {
            let Some(info) = self.atoms.get(*atom) else {
                continue;
            };
            classes.insert(info.class);
            all_fragile &= info.fragile;
            all_infectious &= info.infectious;
        }
        if classes.len() > 1 {
            self.diagnostics.push(
                Diagnostic::error(
                    messages::TAG_MODIFIER_CODE,
                    messages::TAG_MIXED_CLASSES,
                    decl.span,
                )
                .with_arg("name", decl.name.clone()),
            );
            return;
        }
        match classes.iter().next() {
            None => {}
            Some(TagClass::Guarantee) => {
                if all_fragile && !decl.fragile {
                    self.push_missing(decl, "fragile");
                } else if !all_fragile && decl.fragile {
                    self.push_unexpected(decl, "fragile");
                }
                if all_infectious && !decl.infectious {
                    self.push_missing(decl, "infectious");
                } else if !all_infectious && decl.infectious {
                    self.push_unexpected(decl, "infectious");
                }
            }
            Some(TagClass::Taint) => {
                if decl.fragile {
                    self.diagnostics.push(
                        Diagnostic::error(
                            messages::TAG_MODIFIER_CODE,
                            messages::TAG_MODIFIER_CONFLICT,
                            decl.span,
                        )
                        .with_arg("name", decl.name.clone()),
                    );
                } else if !decl.infectious {
                    self.push_missing(decl, "infectious");
                }
            }
        }
    }

    fn push_missing(&mut self, decl: &UserDecl, modifier: &str) {
        self.diagnostics.push(
            Diagnostic::error(
                messages::TAG_MODIFIER_CODE,
                messages::TAG_MISSING_MODIFIER,
                decl.span,
            )
            .with_arg("modifier", modifier)
            .with_arg("name", decl.name.clone()),
        );
    }

    fn push_unexpected(&mut self, decl: &UserDecl, modifier: &str) {
        self.diagnostics.push(
            Diagnostic::error(
                messages::TAG_MODIFIER_CODE,
                messages::TAG_UNEXPECTED_MODIFIER,
                decl.span,
            )
            .with_arg("modifier", modifier)
            .with_arg("name", decl.name.clone()),
        );
    }
}

#[cfg(test)]
mod tests {
    use coralc_ast::node::{IdentKind, NodeId};
    use coralc_diag::DiagnosticArg;
    use coralc_span::{FileId, SourceMap};

    use super::*;
    use crate::test_support::parse_crate;

    fn index_of(source_text: &str) -> (TagIndex, Vec<Diagnostic>) {
        let mut map = SourceMap::new();
        let id = map.add_file("test.coral", source_text);
        let source = map.file(id).expect("registered file");
        let krate = parse_crate(source);
        TagIndex::build(&krate)
    }

    fn clause_diagnostics_of(source_text: &str) -> Vec<String> {
        let mut map = SourceMap::new();
        let id = map.add_file("test.coral", source_text);
        let source = map.file(id).expect("registered file");
        let krate = parse_crate(source);
        let (index, _) = TagIndex::build(&krate);
        check_clauses(&krate, &index)
            .into_iter()
            .map(|diagnostic| {
                let Some(DiagnosticArg::String(name)) = diagnostic.args.get("name") else {
                    panic!("undefined-tag diagnostic carries a name argument");
                };
                format!("{} ({})", diagnostic.message_id.as_str(), name)
            })
            .collect()
    }

    fn atom_expr(text: &str) -> TagExpr {
        let span = Span::new(FileId::new(0), 0, 1);
        TagExpr::new(
            NodeId::new(0),
            span,
            TagExprKind::Atom(Ident::new(
                NodeId::new(0),
                span,
                IdentKind {
                    name: text.to_owned(),
                },
            )),
        )
    }

    #[test]
    fn builtin_tags_expand() {
        let (index, diagnostics) = index_of("fn main() {}");
        assert!(diagnostics.is_empty());
        let formula = index.expand(&atom_expr("sorted")).expect("sorted expands");
        assert_eq!(formula.render(), "ascending | descending");
        assert_eq!(
            index.atom("ascending"),
            Some(AtomInfo::GUARANTEE_FRAGILE_INFECTIOUS)
        );
        assert_eq!(index.atom("dirty"), Some(AtomInfo::TAINT));
    }

    #[test]
    fn user_declarations_register() {
        let (index, diagnostics) = index_of("tag aligned; tag pinned fragile; fn main() {}");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(index.atom("aligned"), Some(AtomInfo::GUARANTEE_STABLE));
        assert_eq!(index.atom("pinned"), Some(AtomInfo::GUARANTEE_FRAGILE));
    }

    #[test]
    fn reports_undefined_reference() {
        let (_index, diagnostics) = index_of("tag bad = missing | ascending;");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].message_id.as_str(), messages::TAG_UNDEFINED);
    }

    #[test]
    fn reports_cycles() {
        let (_index, diagnostics) = index_of("tag a = b; tag b = a; fn main() {}");
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message_id.as_str() == messages::TAG_CYCLE),
            "{diagnostics:?}"
        );
    }

    #[test]
    fn reports_builtin_redefinition() {
        let (_index, diagnostics) = index_of("tag sorted;");
        assert_eq!(
            diagnostics[0].message_id.as_str(),
            messages::TAG_BUILTIN_REDEFINITION
        );
    }

    #[test]
    fn reports_taint_compound_without_infectious() {
        let (_index, diagnostics) = index_of("tag sanitized = !dirty;");
        assert_eq!(
            diagnostics[0].message_id.as_str(),
            messages::TAG_MISSING_MODIFIER
        );
    }

    #[test]
    fn reports_mixed_classes() {
        let (_index, diagnostics) = index_of("tag mixed fragile infectious = ascending | dirty;");
        assert_eq!(
            diagnostics[0].message_id.as_str(),
            messages::TAG_MIXED_CLASSES
        );
    }

    #[test]
    fn accepts_homogeneous_compounds() {
        let (index, diagnostics) =
            index_of("tag ordered fragile infectious = ascending | descending;");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let formula = index.expand_name("ordered").expect("declared");
        assert_eq!(formula.render(), "ascending | descending");
    }

    #[test]
    fn clause_sweep_reports_undeclared_atoms() {
        for source in [
            "struct S { data: Vec<i32> with aligend }",
            "union U { data: Vec<i32> with aligend }",
            "enum E { A { data: Vec<i32> with aligend } }",
            "enum E { A(Vec<i32> with aligend) }",
            "const C: Vec<i32> with aligend = Vec::new();",
            "static S: Vec<i32> with aligend = Vec::new();",
            "type Aliased = Vec<i32> with aligend;",
            "type Aliased = (i32, Vec<i32> with aligend);",
            "type Aliased = Vec<Vec<i32> with aligend>;",
            "fn f(v: Vec<(i32, Vec<i32> with aligend)>) {}",
            "mod nested { struct S { data: Vec<i32> with aligend } }",
        ] {
            assert_eq!(
                clause_diagnostics_of(source),
                vec!["tag.undefined (aligend)"],
                "source: {source}"
            );
        }
    }

    #[test]
    fn clause_sweep_leaves_declared_and_owned_clauses() {
        assert!(
            clause_diagnostics_of("tag aligend; struct S { data: Vec<i32> with aligend }")
                .is_empty()
        );
        assert!(clause_diagnostics_of("struct S { data: Vec<i32> with sorted }").is_empty());
        assert!(
            clause_diagnostics_of(
                "tag aligend; fn f(v: Vec<i32> with aligend) -> i32 with aligend { 0 }"
            )
            .is_empty()
        );
        assert!(
            clause_diagnostics_of("fn f(v: Vec<i32> with sorted) -> Vec<i32> with sorted { v }")
                .is_empty()
        );
    }

    #[test]
    fn clause_sweep_reports_both_operands_of_a_compound() {
        assert_eq!(
            clause_diagnostics_of("type Aliased = Vec<i32> with (ascended | descended);"),
            vec!["tag.undefined (ascended)", "tag.undefined (descended)",]
        );
    }
}
