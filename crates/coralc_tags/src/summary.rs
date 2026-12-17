//! Callable summaries: parameter modes, tag clauses and contracts.
//!
//! Every `fn`, `proc`, trait method, impl method and extern declaration is
//! reduced to the facts the dataflow needs at call sites
//! (`Coral_标签系统规格.md` §6.4): parameter access modes, requirement
//! clauses, the return guarantee and `ensures`/`preserves`/`break` items with
//! their target parameters. Summaries are indexed by HIR identity and, for
//! calls, by module path and method name.

use std::collections::BTreeMap;

use coralc_ast::attr::Attribute;
use coralc_ast::generics::{ClauseModifier, Contract, ContractTarget};
use coralc_ast::items::{ExternItemKind, Param, ParamKind};
use coralc_ast::path::PathIdentKind;
use coralc_ast::patterns::{Pattern, PatternKind};
use coralc_ast::tags::{TagClause, TagExpr};
use coralc_ast::types::{BaseType, Type};
use coralc_diag::{Diagnostic, messages};
use coralc_hir::hir::{
    HirCrate, HirId, HirImpl, HirItem, HirItemKind, HirModuleBody, HirTrait, HirTraitItemKind,
};
use coralc_span::Span;

use crate::formula::Formula;
use crate::index::{TagIndex, clause_text, tag_text};

/// How a parameter is passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamMode {
    /// By value; the callee receives a deep copy or a moved value.
    Value,
    /// Shared reference.
    RefShared,
    /// Mutable reference.
    RefMut,
}

/// Expanded tag attached to a clause.
#[derive(Clone, Debug, PartialEq)]
pub struct ContractTag {
    /// Propositional expansion.
    pub formula: Formula,
    /// Source-like text used in diagnostics.
    pub text: String,
}

/// Requirement clause of one parameter.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamSummary {
    /// Pass mode.
    pub mode: ParamMode,
    /// Requirement checked on every call.
    pub requirement: Option<ContractTag>,
}

/// One contract item resolved to a parameter index.
#[derive(Clone, Debug, PartialEq)]
pub struct ContractItemSummary {
    /// Clause keyword.
    pub modifier: ClauseModifier,
    /// Index of the target parameter.
    pub target: usize,
    /// Expanded tag.
    pub tag: ContractTag,
}

/// Facts about one callable.
#[derive(Clone, Debug, PartialEq)]
pub struct CallableSummary {
    /// Declared name.
    pub name: String,
    /// Parameters in declaration order, receiver first.
    pub params: Vec<ParamSummary>,
    /// Return guarantee clause.
    pub ret: Option<ContractTag>,
    /// `ensures`, `preserves` and `break` items.
    pub contract: Vec<ContractItemSummary>,
    /// Whether the callable carries `#[trusted]`.
    pub trusted: bool,
    /// Whether a body exists in this crate.
    pub has_body: bool,
    /// Span of the declared name.
    pub span: Span,
}

/// Lookup tables over all callable summaries.
#[derive(Clone, Debug, Default)]
pub struct SummaryIndex {
    entries: BTreeMap<HirId, CallableSummary>,
    functions: BTreeMap<(String, String), HirId>,
    methods: BTreeMap<String, Vec<HirId>>,
    externs: BTreeMap<String, CallableSummary>,
}

impl SummaryIndex {
    /// Summary of the item that owns a body.
    #[must_use]
    pub fn get(&self, hir: HirId) -> Option<&CallableSummary> {
        self.entries.get(&hir)
    }

    /// Summary of a free function by its MIR module path and name.
    #[must_use]
    pub fn function(&self, module: &[String], name: &str) -> Option<&CallableSummary> {
        let key = (module.join("::"), name.to_owned());
        self.functions
            .get(&key)
            .and_then(|hir| self.entries.get(hir))
    }

    /// Summary of a method by name. MIR records only the bare callee name, so a
    /// name declared by several impls cannot be pinned to one receiver type; the
    /// call then yields no summary rather than another type's contract.
    #[must_use]
    pub fn method(&self, name: &str) -> Option<&CallableSummary> {
        let decls = self.methods.get(name)?;
        let first = decls.first().and_then(|hir| self.entries.get(hir))?;
        let shape = contract_shape(first);
        let agrees = decls
            .iter()
            .skip(1)
            .filter_map(|hir| self.entries.get(hir))
            .all(|other| contract_shape(other) == shape);
        agrees.then_some(first)
    }

    /// Declarations reachable under a method name, in registration order.
    #[must_use]
    pub fn method_declarations(&self, name: &str) -> &[HirId] {
        self.methods.get(name).map_or(&[], Vec::as_slice)
    }

    /// Summary of an `extern` declaration by name.
    #[must_use]
    pub fn external(&self, name: &str) -> Option<&CallableSummary> {
        self.externs.get(name)
    }

    /// Iterates over every summary in HIR order.
    pub fn iter(&self) -> impl Iterator<Item = (&HirId, &CallableSummary)> {
        self.entries.iter()
    }
}

/// Builds summaries for every callable reachable from the crate root.
#[must_use]
pub fn build(krate: &HirCrate, index: &TagIndex) -> (SummaryIndex, Vec<Diagnostic>) {
    let mut walker = Walker {
        index,
        summaries: SummaryIndex::default(),
        diagnostics: Vec::new(),
    };
    walker.items(&krate.items, &[]);
    (walker.summaries, walker.diagnostics)
}

struct Walker<'a> {
    index: &'a TagIndex,
    summaries: SummaryIndex,
    diagnostics: Vec<Diagnostic>,
}

impl Walker<'_> {
    fn items(&mut self, items: &[HirItem], module: &[String]) {
        for item in items {
            match &item.kind {
                HirItemKind::Function(function) => self.register(
                    item.id,
                    module,
                    &function.name,
                    &function.params,
                    function.ret.as_ref(),
                    function.contract.as_ref(),
                    &function.attrs,
                    function.body.is_some(),
                ),
                HirItemKind::Proc(proc) => self.register(
                    item.id,
                    module,
                    &proc.name,
                    &proc.params,
                    proc.ret.as_ref(),
                    proc.contract.as_ref(),
                    &proc.attrs,
                    true,
                ),
                HirItemKind::Trait(trait_item) => self.trait_item(trait_item, module),
                HirItemKind::Impl(impl_item) => self.impl_item(impl_item, module),
                HirItemKind::ExternBlock(block) => {
                    for declaration in &block.items {
                        if let ExternItemKind::Function(function) = &declaration.kind {
                            let summary = self.summarize(
                                &function.name,
                                &function.params,
                                function.ret.as_ref(),
                                function.contract.as_ref(),
                                &function.attrs,
                                false,
                            );
                            self.summaries
                                .externs
                                .entry(function.name.kind.name.clone())
                                .or_insert(summary);
                        }
                    }
                }
                HirItemKind::Module(module_item) => {
                    if let HirModuleBody::Inline(items) = &module_item.body {
                        let mut path = module.to_vec();
                        path.push(module_item.name.kind.name.clone());
                        self.items(items, &path);
                    }
                }
                // Remaining kinds declare no callable with a contract.
                HirItemKind::Struct(_)
                | HirItemKind::Enum(_)
                | HirItemKind::Union(_)
                | HirItemKind::TypeAlias(_)
                | HirItemKind::Const(_)
                | HirItemKind::Static(_)
                | HirItemKind::Tag(_)
                | HirItemKind::Use(_)
                | HirItemKind::MacroDef(_)
                | HirItemKind::InnerAttribute(_) => {}
            }
        }
    }

    fn trait_item(&mut self, trait_item: &HirTrait, module: &[String]) {
        for member in &trait_item.items {
            match &member.kind {
                HirTraitItemKind::Method(method) => self.register(
                    member.id,
                    module,
                    &method.name,
                    &method.params,
                    method.ret.as_ref(),
                    method.contract.as_ref(),
                    &method.attrs,
                    true,
                ),
                HirTraitItemKind::Signature(signature) => self.register(
                    member.id,
                    module,
                    &signature.name,
                    &signature.params,
                    signature.ret.as_ref(),
                    signature.contract.as_ref(),
                    &signature.attrs,
                    false,
                ),
                HirTraitItemKind::AssocType(_) => {}
            }
        }
    }

    fn impl_item(&mut self, impl_item: &HirImpl, module: &[String]) {
        for member in &impl_item.items {
            match &member.kind {
                coralc_hir::hir::HirImplItemKind::Method(method) => self.register(
                    member.id,
                    module,
                    &method.name,
                    &method.params,
                    method.ret.as_ref(),
                    method.contract.as_ref(),
                    &method.attrs,
                    true,
                ),
                coralc_hir::hir::HirImplItemKind::AssocType(_) => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn register(
        &mut self,
        hir: HirId,
        module: &[String],
        name: &coralc_ast::node::Ident,
        params: &[Param],
        ret: Option<&Type>,
        contract: Option<&Contract>,
        attrs: &[Attribute],
        has_body: bool,
    ) {
        let summary = self.summarize(name, params, ret, contract, attrs, has_body);
        let key = name.kind.name.clone();
        self.summaries
            .functions
            .entry((module.join("::"), key.clone()))
            .or_insert(hir);
        self.summaries.methods.entry(key).or_default().push(hir);
        self.summaries.entries.entry(hir).or_insert(summary);
    }

    fn summarize(
        &mut self,
        name: &coralc_ast::node::Ident,
        params: &[Param],
        ret: Option<&Type>,
        contract: Option<&Contract>,
        attrs: &[Attribute],
        has_body: bool,
    ) -> CallableSummary {
        let mut param_summaries = Vec::with_capacity(params.len());
        for param in params {
            let (mode, clause) = match &param.kind {
                ParamKind::Receiver(receiver) => (
                    if receiver.by_ref {
                        if receiver.mutable {
                            ParamMode::RefMut
                        } else {
                            ParamMode::RefShared
                        }
                    } else {
                        ParamMode::Value
                    },
                    None,
                ),
                ParamKind::Typed { ty, .. } => match ty {
                    Some(ty) => (param_mode(ty), type_clause(ty)),
                    None => (ParamMode::Value, None),
                },
            };
            let requirement = clause.and_then(|clause| self.expand_clause(clause));
            param_summaries.push(ParamSummary { mode, requirement });
        }
        let ret_tag = ret
            .and_then(type_clause)
            .and_then(|c| self.expand_clause(c));
        let mut items = Vec::new();
        if let Some(contract) = contract {
            for clause in &contract.kind.clauses {
                for item in &clause.kind.items {
                    let Some(target) = resolve_target(params, &item.kind.target) else {
                        if let ContractTarget::Ident(ident) = &item.kind.target {
                            self.diagnostics.push(
                                Diagnostic::error(
                                    messages::TAG_INVALID_TARGET_CODE,
                                    messages::TAG_INVALID_TARGET,
                                    ident.span,
                                )
                                .with_arg("name", ident.kind.name.clone()),
                            );
                        }
                        continue;
                    };
                    let Some(tag) = self.expand_tag(&item.kind.tag) else {
                        continue;
                    };
                    items.push(ContractItemSummary {
                        modifier: clause.kind.modifier,
                        target,
                        tag,
                    });
                }
            }
        }
        CallableSummary {
            name: name.kind.name.clone(),
            params: param_summaries,
            ret: ret_tag,
            contract: items,
            trusted: has_trusted(attrs),
            has_body,
            span: name.span,
        }
    }

    fn expand_clause(&mut self, clause: &TagClause) -> Option<ContractTag> {
        match self.index.expand_clause(clause) {
            Some(formula) => Some(ContractTag {
                formula,
                text: clause_text(clause),
            }),
            None => {
                self.report_undefined(&clause.tag);
                None
            }
        }
    }

    fn expand_tag(&mut self, tag: &TagExpr) -> Option<ContractTag> {
        match self.index.expand(tag) {
            Some(formula) => Some(ContractTag {
                formula,
                text: tag_text(tag),
            }),
            None => {
                self.report_undefined(tag);
                None
            }
        }
    }

    fn report_undefined(&mut self, tag: &TagExpr) {
        let text = tag_text(tag);
        self.diagnostics.push(
            Diagnostic::error(
                messages::TAG_UNDEFINED_CODE,
                messages::TAG_UNDEFINED,
                tag.span,
            )
            .with_arg("name", text),
        );
    }
}

/// Pass mode of a parameter type.
#[must_use]
pub fn param_mode(ty: &Type) -> ParamMode {
    let mut current = ty;
    loop {
        match &current.kind.base {
            BaseType::Paren(inner) => current = inner,
            BaseType::Reference { mutable, .. } => {
                return if *mutable {
                    ParamMode::RefMut
                } else {
                    ParamMode::RefShared
                };
            }
            _ => return ParamMode::Value,
        }
    }
}

/// Tag clause attached to the complete parameter type.
fn type_clause(ty: &Type) -> Option<&TagClause> {
    match &ty.kind.tag_clause {
        Some(clause) => Some(clause),
        None => match &ty.kind.base {
            BaseType::Paren(inner) => type_clause(inner),
            _ => None,
        },
    }
}

fn resolve_target(params: &[Param], target: &ContractTarget) -> Option<usize> {
    match target {
        ContractTarget::SelfValue => Some(0),
        ContractTarget::Ident(ident) => params.iter().position(|param| match &param.kind {
            ParamKind::Receiver(_) => false,
            ParamKind::Typed { pattern, .. } => {
                pattern_binding_name(pattern) == Some(ident.kind.name.as_str())
            }
        }),
    }
}

fn pattern_binding_name(pattern: &Pattern) -> Option<&str> {
    match &pattern.kind {
        PatternKind::Ident { name, .. } => Some(name.kind.name.as_str()),
        PatternKind::Paren(inner) => pattern_binding_name(inner),
        _ => None,
    }
}

/// What a call site may learn from a summary. `span` and `has_body` differ
/// between declarations that promise the same thing, so they stay out.
fn contract_shape(summary: &CallableSummary) -> String {
    let mut parts = vec![if summary.trusted { "trusted" } else { "-" }.to_owned()];
    for param in &summary.params {
        parts.push(format!(
            "{:?}:{}",
            param.mode,
            param
                .requirement
                .as_ref()
                .map_or(String::new(), |tag| tag.text.clone())
        ));
    }
    parts.push(format!(
        "ret:{}",
        summary
            .ret
            .as_ref()
            .map_or(String::new(), |tag| tag.text.clone())
    ));
    for item in &summary.contract {
        parts.push(format!(
            "{:?}{}:{}",
            item.modifier, item.target, item.tag.text
        ));
    }
    parts.join("|")
}

fn has_trusted(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.kind.path.kind.segments.last().is_some_and(
            |segment| matches!(&segment.kind, PathIdentKind::Ident(name) if name == "trusted"),
        )
    })
}

#[cfg(test)]
mod tests {
    use coralc_span::SourceMap;

    use super::*;
    use crate::index::TagIndex;
    use crate::test_support::parse_crate;

    fn summaries_of(source_text: &str) -> (SummaryIndex, Vec<Diagnostic>) {
        let mut map = SourceMap::new();
        let id = map.add_file("test.coral", source_text);
        let source = map.file(id).expect("registered file");
        let krate = parse_crate(source);
        let (index, index_diagnostics) = TagIndex::build(&krate);
        assert!(index_diagnostics.is_empty(), "{index_diagnostics:?}");
        build(&krate, &index)
    }

    fn first<'a>(summaries: &'a SummaryIndex, name: &str) -> &'a CallableSummary {
        summaries
            .entries
            .values()
            .find(|summary| summary.name == name)
            .expect("summary exists")
    }

    #[test]
    fn records_parameter_modes_and_requirements() {
        let (summaries, diagnostics) =
            summaries_of("fn search(arr: &[i32] with sorted, key: &i32, mut out: i32) {}");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let summary = first(&summaries, "search");
        assert_eq!(summary.params[0].mode, ParamMode::RefShared);
        assert_eq!(
            summary.params[0]
                .requirement
                .as_ref()
                .map(|tag| tag.text.as_str()),
            Some("sorted")
        );
        assert_eq!(summary.params[1].mode, ParamMode::RefShared);
        assert!(summary.params[1].requirement.is_none());
        assert_eq!(summary.params[2].mode, ParamMode::Value);
        assert!(!summary.trusted);
        assert!(summary.has_body);
    }

    #[test]
    fn records_return_clause_and_contract_targets() {
        let (summaries, diagnostics) =
            summaries_of("fn make(v: &mut Vec<i32>) -> Vec<i32> with sorted ensures v: dirty { }");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let summary = first(&summaries, "make");
        assert_eq!(
            summary.ret.as_ref().map(|tag| tag.text.as_str()),
            Some("sorted")
        );
        assert_eq!(summary.contract.len(), 1);
        assert_eq!(summary.contract[0].modifier, ClauseModifier::Ensures);
        assert_eq!(summary.contract[0].target, 0);
        assert_eq!(summary.contract[0].tag.text, "dirty");
    }

    #[test]
    fn resolves_named_contract_targets() {
        let (summaries, diagnostics) = summaries_of(
            "fn shift(v: &mut Vec<i32>, amount: usize) ensures v: sorted; break amount: dirty { }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let summary = first(&summaries, "shift");
        assert_eq!(summary.params[0].mode, ParamMode::RefMut);
        assert_eq!(summary.contract.len(), 2);
        assert_eq!(summary.contract[0].target, 0);
        assert_eq!(summary.contract[1].target, 1);
    }

    #[test]
    fn marks_trusted_functions() {
        let (summaries, _diagnostics) =
            summaries_of("#[trusted] fn raw() -> i32 { 0 }\nfn plain() {}");
        assert!(first(&summaries, "raw").trusted);
        assert!(!first(&summaries, "plain").trusted);
    }

    #[test]
    fn indexes_methods_and_module_functions() {
        let (summaries, diagnostics) = summaries_of(
            "mod util { fn helper(v: &[i32] with sorted) {} }\nimpl V { fn take(&mut self) ensures self: ascending { } }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(summaries.function(&["util".to_owned()], "helper").is_some());
        assert!(summaries.function(&[], "helper").is_none());
        let method = summaries.method("take").expect("method summary");
        assert_eq!(method.params[0].mode, ParamMode::RefMut);
        assert_eq!(method.contract[0].target, 0);
    }

    #[test]
    fn colliding_method_names_transfer_no_contract() {
        let (summaries, diagnostics) = summaries_of(
            "impl A { fn peek(&self) -> i32 with dirty { 0 } }
impl B { fn peek(&self) -> i32 { 1 } }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(summaries.method_declarations("peek").len(), 2);
        assert!(
            summaries.method("peek").is_none(),
            "a bare name must not hand A's guarantee to B's call"
        );
    }

    #[test]
    fn equal_method_contracts_still_resolve() {
        let (summaries, diagnostics) = summaries_of(
            "impl A { fn peek(&self) -> i32 with dirty { 0 } }
impl B { fn peek(&self) -> i32 with dirty { 1 } }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(summaries.method_declarations("peek").len(), 2);
        let method = summaries.method("peek").expect("same contract");
        assert_eq!(
            method.ret.as_ref().map(|tag| tag.text.as_str()),
            Some("dirty")
        );
    }

    #[test]
    fn reports_undefined_clause_references() {
        let (_summaries, diagnostics) = summaries_of("fn f(x: &[i32] with missing) {}");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].message_id.as_str(), messages::TAG_UNDEFINED);
        assert_eq!(diagnostics[0].code.as_str(), messages::TAG_UNDEFINED_CODE);
    }

    #[test]
    fn summarizes_extern_declarations() {
        let (summaries, diagnostics) =
            summaries_of("extern \"C\" { fn gpu_sync(handle: usize) -> i32; }");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let summary = summaries.external("gpu_sync").expect("extern summary");
        assert_eq!(summary.params.len(), 1);
        assert_eq!(summary.params[0].mode, ParamMode::Value);
        assert!(!summary.has_body);
    }
}
