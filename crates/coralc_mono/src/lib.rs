//! Monomorphization for the Coral compiler.
//!
//! The collector starts at every non-generic body, follows the generic call
//! instantiations recorded by the type checker and the call targets carried by
//! each instance body, and emits one MonoMIR body per distinct instance.
//! Instances are deduplicated by definition plus lifetime-erased type
//! arguments; collection stops at the instance depth limit with E-TY-010. An
//! instantiation the front end cannot satisfy is reported rather than emitted.
//! Codegen units group the final instances by module.

mod dump;
mod substitute;

use std::collections::{BTreeMap, HashMap, VecDeque};

use coralc_diag::{Diagnostic, messages};
use coralc_mir::opt::{self, EffectSummary};
use coralc_mir::{Body, Callee, TerminatorKind};
use coralc_span::Span;
use coralc_typeck::{CallableKind, CheckOutput, ItemSignature, Ty};

use dump::render_ty;

pub use dump::dump;
pub use substitute::{erased_ty, substitute_body, substitute_ty};

/// Default instance depth limit (compiler design §6.4).
pub const INSTANCE_DEPTH_LIMIT: u32 = 128;

/// Identity of one monomorphized instance.
#[derive(Clone, Debug, PartialEq)]
pub struct InstanceKey {
    /// Index of the generic definition signature.
    pub signature: usize,
    /// Lifetime-erased concrete type arguments in declaration order.
    pub types: Vec<Ty>,
}

/// One monomorphized body.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    /// Instance identity.
    pub key: InstanceKey,
    /// Deterministic symbol such as `module::name::<i32>`.
    pub symbol: String,
    /// MonoMIR body with type parameters substituted and lifetimes erased.
    pub body: Body,
    /// Placeholder effect summary for later cross-procedure optimization.
    pub effects: EffectSummary,
}

/// Input to codegen-unit partitioning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodegenUnit {
    /// Unit name derived from the defining module.
    pub name: String,
    /// Indices into [`MonoOutput::instances`], ascending.
    pub instances: Vec<usize>,
}

/// Result of monomorphization.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MonoOutput {
    /// Instances sorted by definition then instance key.
    pub instances: Vec<Instance>,
    /// Codegen units grouped by module.
    pub units: Vec<CodegenUnit>,
    /// Monomorphization diagnostics.
    pub diagnostics: Vec<Diagnostic>,
}

/// Monomorphizes every reachable instance.
#[must_use]
pub fn monomorphize(bodies: &[Body], checked: &CheckOutput) -> MonoOutput {
    let mut collector = Collector::new(bodies, checked);
    collector.collect();
    collector.finish()
}

struct Pending {
    signature: usize,
    types: Vec<Ty>,
    /// Where the instantiation was requested, used by the collector's reports.
    span: Span,
    depth: u32,
    chain: Vec<String>,
}

/// One collected instance with its precomputed ordering key.
struct Emitted {
    /// Rendered instance arguments. The collector orders instances by
    /// definition then this text, so rendering it once at emission keeps the
    /// final sort linearithmic instead of re-rendering on every comparison.
    order: String,
    instance: Instance,
}

/// Instance keys bucketed by their rendered form.
///
/// `Ty` carries unevaluated expressions and is not `Hash`, so the collector
/// indexes on a render of the key and still compares keys with `PartialEq`.
type KeyIndex = HashMap<String, Vec<InstanceKey>>;

struct Collector<'a> {
    bodies: &'a [Body],
    checked: &'a CheckOutput,
    body_by_signature: BTreeMap<usize, usize>,
    /// Index of each typed body by HIR identity: one probe per instance
    /// instead of a scan over every definition in the crate.
    typed_by_hir: HashMap<u32, usize>,
    /// Signature addressable by the `(module, name)` pair a MIR call target
    /// carries. Ambiguous names are absent: they cannot be resolved reliably.
    signature_by_path: BTreeMap<(Vec<String>, String), usize>,
    queue: VecDeque<Pending>,
    instances: Vec<Emitted>,
    seen: KeyIndex,
    reported: KeyIndex,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Collector<'a> {
    fn new(bodies: &'a [Body], checked: &'a CheckOutput) -> Self {
        let mut body_by_signature = BTreeMap::new();
        for (index, body) in bodies.iter().enumerate() {
            if let Some(&signature) = checked.signature_by_hir.get(&body.hir) {
                body_by_signature.entry(signature).or_insert(index);
            }
        }
        let mut typed_by_hir = HashMap::with_capacity(checked.bodies.len());
        for (index, typed) in checked.bodies.iter().enumerate() {
            typed_by_hir.entry(typed.hir.get()).or_insert(index);
        }
        let mut signature_by_path: BTreeMap<(Vec<String>, String), usize> = BTreeMap::new();
        let mut ambiguous: Vec<(Vec<String>, String)> = Vec::new();
        for (index, signature) in checked.signatures.iter().enumerate() {
            let path = (signature.module.clone(), signature.name.clone());
            if signature_by_path.insert(path.clone(), index).is_some() {
                ambiguous.push(path);
            }
        }
        for path in ambiguous {
            signature_by_path.remove(&path);
        }
        Self {
            bodies,
            checked,
            body_by_signature,
            typed_by_hir,
            signature_by_path,
            queue: VecDeque::new(),
            instances: Vec::new(),
            seen: KeyIndex::new(),
            reported: KeyIndex::new(),
            diagnostics: Vec::new(),
        }
    }

    fn collect(&mut self) {
        for (signature, item) in self.checked.signatures.iter().enumerate() {
            if is_generic(item) {
                continue;
            }
            if !self.body_by_signature.contains_key(&signature) {
                continue;
            }
            let chain = vec![self.symbol(signature, &[])];
            self.queue.push_back(Pending {
                signature,
                types: Vec::new(),
                span: self.checked.signatures[signature].span,
                depth: 1,
                chain,
            });
        }
        while let Some(pending) = self.queue.pop_front() {
            let key = InstanceKey {
                signature: pending.signature,
                types: pending.types.clone(),
            };
            if seen(&self.seen, &key) {
                continue;
            }
            insert(&mut self.seen, key.clone());
            if self.arguments_unresolved(pending.signature, &pending.types) {
                self.report(messages::TY_UNKNOWN_TYPE, pending.signature, pending.span);
                continue;
            }
            let Some(&body_index) = self.body_by_signature.get(&pending.signature) else {
                self.report_missing_body(pending.signature, pending.span);
                continue;
            };
            let hir = self.bodies[body_index].hir;
            let mut body = self.bodies[body_index].clone();
            substitute_body(&mut body, &pending.types);
            opt::normalize(&mut body);
            let effects = opt::summarize(&body);
            let symbol = self.symbol(pending.signature, &pending.types);
            let order = format!("{:?}", key.types);
            self.instances.push(Emitted {
                order,
                instance: Instance {
                    key,
                    symbol,
                    body,
                    effects,
                },
            });
            if let Some(&typed) = self.typed_by_hir.get(&hir.get()) {
                for instantiation in self.checked.bodies[typed].call_instantiations.values() {
                    let types = self.arguments(&instantiation.types, &pending.types);
                    self.enqueue(
                        instantiation.signature,
                        types,
                        instantiation.span,
                        pending.depth,
                        &pending.chain,
                    );
                }
            }
            for (signature, types, span) in self.unrecorded_callees(body_index, &pending.types) {
                self.enqueue(signature, types, span, pending.depth, &pending.chain);
            }
        }
    }

    /// Generic callees of a collected body that carry no recorded instantiation.
    ///
    /// A const-only generic parameter never appears in a type, so the type
    /// checker has nothing to record and the call would keep a target with no
    /// emitted instance; following the MIR target instead gives every such call
    /// site an instance of its definition.
    fn unrecorded_callees(&self, body_index: usize, args: &[Ty]) -> Vec<(usize, Vec<Ty>, Span)> {
        let mut found = Vec::new();
        for block in &self.bodies[body_index].blocks {
            let Some(terminator) = &block.terminator else {
                continue;
            };
            let TerminatorKind::Call { callee, .. } = &terminator.kind else {
                continue;
            };
            let Callee::Function {
                module,
                name,
                type_args,
                ..
            } = callee
            else {
                continue;
            };
            let Some(&signature) = self.signature_by_path.get(&(module.clone(), name.clone()))
            else {
                continue;
            };
            let definition = &self.checked.signatures[signature];
            // Type-generic callees arrive through the recorded instantiation,
            // which states their arguments in the caller's parameter space.
            if !definition.generics.types.is_empty() || definition.generics.consts.is_empty() {
                continue;
            }
            found.push((signature, self.arguments(type_args, args), terminator.span));
        }
        found
    }

    /// Maps callee arguments written in the pending instance's own parameter
    /// space into the space of the crate definitions.
    fn arguments(&self, types: &[Ty], args: &[Ty]) -> Vec<Ty> {
        types.iter().map(|ty| substitute_ty(ty, args)).collect()
    }

    fn enqueue(
        &mut self,
        signature: usize,
        types: Vec<Ty>,
        span: Span,
        depth: u32,
        chain: &[String],
    ) {
        let child = InstanceKey {
            signature,
            types: types.clone(),
        };
        if seen(&self.seen, &child) || seen(&self.reported, &child) {
            return;
        }
        let mut chain = chain.to_vec();
        chain.push(self.symbol(signature, &types));
        let depth = depth + 1;
        if depth > INSTANCE_DEPTH_LIMIT {
            self.report_recursion(signature, &types, span, &chain);
            return;
        }
        self.queue.push_back(Pending {
            signature,
            types,
            span,
            depth,
            chain,
        });
    }

    /// Whether an instance is keyed on something the front end never resolved.
    ///
    /// Every unknown name lowers to the same [`Ty::Error`], so building an
    /// instance from one merges distinct callees into a single body and leaves
    /// codegen to guess a layout for a type nobody can see.
    fn arguments_unresolved(&self, signature: usize, types: &[Ty]) -> bool {
        types.len() < self.checked.signatures[signature].generics.types.len()
            || types.iter().any(|ty| matches!(ty, Ty::Error))
    }

    /// Reports an instantiated callable that owns no body, naming the callee.
    fn report_missing_body(&mut self, signature: usize, span: Span) {
        // A bodyless declaration is legal: extern blocks and trait or impl
        // methods are defined elsewhere, so only items owe a body here.
        if matches!(
            self.checked.signatures[signature].kind,
            CallableKind::Function | CallableKind::Proc
        ) {
            self.report(messages::TY_UNKNOWN_VALUE, signature, span);
        }
    }

    fn report(&mut self, message: &'static str, signature: usize, span: Span) {
        self.diagnostics.push(
            Diagnostic::error(messages::TY_CODE, message, span)
                .with_arg("name", self.checked.signatures[signature].name.clone()),
        );
    }

    fn report_recursion(&mut self, signature: usize, types: &[Ty], span: Span, chain: &[String]) {
        insert(
            &mut self.reported,
            InstanceKey {
                signature,
                types: types.to_vec(),
            },
        );
        let name = self.checked.signatures[signature].name.clone();
        self.diagnostics.push(
            Diagnostic::error(messages::TY_MONO_CODE, messages::TY_MONO_RECURSION, span)
                .with_arg("name", name)
                .with_arg("limit", i64::from(INSTANCE_DEPTH_LIMIT))
                .with_arg("chain", format_chain(chain)),
        );
    }

    fn symbol(&self, signature: usize, types: &[Ty]) -> String {
        let signature = &self.checked.signatures[signature];
        let mut path = signature.module.clone();
        path.push(signature.name.clone());
        let mut text = path.join("::");
        if !types.is_empty() {
            let args: Vec<String> = types
                .iter()
                .map(|ty| render_ty(ty, &self.checked.def_names))
                .collect();
            text.push_str(&format!("::<{}>", args.join(", ")));
        }
        text
    }

    fn finish(mut self) -> MonoOutput {
        self.instances.sort_by(|left, right| {
            instance_order(&left.instance, &left.order, &right.instance, &right.order)
        });
        let mut instances = Vec::with_capacity(self.instances.len());
        let mut grouped: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for emitted in self.instances {
            let module = &self.checked.signatures[emitted.instance.key.signature].module;
            let name = if module.is_empty() {
                "crate".to_owned()
            } else {
                module.join("::")
            };
            grouped.entry(name).or_default().push(instances.len());
            instances.push(emitted.instance);
        }
        let units = grouped
            .into_iter()
            .map(|(name, instances)| CodegenUnit { name, instances })
            .collect();
        MonoOutput {
            instances,
            units,
            diagnostics: self.diagnostics,
        }
    }
}

fn instance_order(
    left: &Instance,
    left_order: &str,
    right: &Instance,
    right_order: &str,
) -> std::cmp::Ordering {
    left.key
        .signature
        .cmp(&right.key.signature)
        .then_with(|| left_order.cmp(right_order))
}

/// Rendered form of an instance key, used only to pick a bucket.
fn key_text(key: &InstanceKey) -> String {
    format!("{} {:?}", key.signature, key.types)
}

fn seen(index: &KeyIndex, key: &InstanceKey) -> bool {
    index
        .get(&key_text(key))
        .is_some_and(|bucket| bucket.iter().any(|stored| stored == key))
}

fn insert(index: &mut KeyIndex, key: InstanceKey) {
    index.entry(key_text(&key)).or_default().push(key);
}

fn is_generic(signature: &ItemSignature) -> bool {
    !signature.generics.types.is_empty() || !signature.generics.consts.is_empty()
}

fn format_chain(chain: &[String]) -> String {
    let shown: Vec<&str> = if chain.len() > 4 {
        let last = chain.last().map_or("", String::as_str);
        chain
            .iter()
            .take(3)
            .map(String::as_str)
            .chain(std::iter::once("..."))
            .chain(std::iter::once(last))
            .collect()
    } else {
        chain.iter().map(String::as_str).collect()
    };
    shown.join(" -> ")
}
