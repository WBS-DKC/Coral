//! Monomorphization for the Coral compiler.
//!
//! The collector starts at every non-generic body, follows the generic call
//! instantiations recorded by the type checker, and emits one MonoMIR body
//! per distinct instance. Instances are deduplicated by definition plus
//! lifetime-erased type arguments; collection stops at the instance depth
//! limit with E-TY-010. Codegen units group the final instances by module.

mod dump;
mod substitute;

use std::collections::{BTreeMap, VecDeque};

use coralc_diag::{Diagnostic, messages};
use coralc_mir::Body;
use coralc_mir::opt::{self, EffectSummary};
use coralc_typeck::{CheckOutput, ItemSignature, Ty};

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
    depth: u32,
    chain: Vec<String>,
}

struct Collector<'a> {
    bodies: &'a [Body],
    checked: &'a CheckOutput,
    body_by_signature: BTreeMap<usize, usize>,
    seen: Vec<InstanceKey>,
    reported: Vec<InstanceKey>,
    instances: Vec<Instance>,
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
        Self {
            bodies,
            checked,
            body_by_signature,
            seen: Vec::new(),
            reported: Vec::new(),
            instances: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn collect(&mut self) {
        let mut queue = VecDeque::new();
        for (signature, item) in self.checked.signatures.iter().enumerate() {
            if is_generic(item) {
                continue;
            }
            if !self.body_by_signature.contains_key(&signature) {
                continue;
            }
            queue.push_back(Pending {
                signature,
                types: Vec::new(),
                depth: 1,
                chain: vec![self.symbol(signature, &[])],
            });
        }
        while let Some(pending) = queue.pop_front() {
            let key = InstanceKey {
                signature: pending.signature,
                types: pending.types.clone(),
            };
            if self.seen.contains(&key) {
                continue;
            }
            self.seen.push(key.clone());
            let Some(&body_index) = self.body_by_signature.get(&pending.signature) else {
                continue;
            };
            let hir = self.bodies[body_index].hir;
            let mut body = self.bodies[body_index].clone();
            substitute_body(&mut body, &pending.types);
            opt::normalize(&mut body);
            let effects = opt::summarize(&body);
            let symbol = self.symbol(pending.signature, &pending.types);
            self.instances.push(Instance {
                key,
                symbol,
                body,
                effects,
            });
            let Some(typed) = self.checked.bodies.iter().find(|body| body.hir == hir) else {
                continue;
            };
            for instantiation in typed.call_instantiations.values() {
                let types: Vec<Ty> = instantiation
                    .types
                    .iter()
                    .map(|ty| substitute_ty(ty, &pending.types))
                    .collect();
                let child_key = InstanceKey {
                    signature: instantiation.signature,
                    types: types.clone(),
                };
                if self.seen.contains(&child_key) || self.reported.contains(&child_key) {
                    continue;
                }
                let child_symbol = self.symbol(instantiation.signature, &types);
                let mut chain = pending.chain.clone();
                chain.push(child_symbol);
                let depth = pending.depth + 1;
                if depth > INSTANCE_DEPTH_LIMIT {
                    self.report(instantiation, &types, &chain);
                    continue;
                }
                queue.push_back(Pending {
                    signature: instantiation.signature,
                    types,
                    depth,
                    chain,
                });
            }
        }
    }

    fn report(
        &mut self,
        instantiation: &coralc_typeck::CallInstantiation,
        types: &[Ty],
        chain: &[String],
    ) {
        let signature = &self.checked.signatures[instantiation.signature];
        self.reported.push(InstanceKey {
            signature: instantiation.signature,
            types: types.to_vec(),
        });
        self.diagnostics.push(
            Diagnostic::error(
                messages::TY_MONO_CODE,
                messages::TY_MONO_RECURSION,
                instantiation.span,
            )
            .with_arg("name", signature.name.clone())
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
            left.key.signature.cmp(&right.key.signature).then_with(|| {
                format!("{:?}", left.key.types).cmp(&format!("{:?}", right.key.types))
            })
        });
        let mut grouped: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, instance) in self.instances.iter().enumerate() {
            let module = &self.checked.signatures[instance.key.signature].module;
            let name = if module.is_empty() {
                "crate".to_owned()
            } else {
                module.join("::")
            };
            grouped.entry(name).or_default().push(index);
        }
        let units = grouped
            .into_iter()
            .map(|(name, instances)| CodegenUnit { name, instances })
            .collect();
        MonoOutput {
            instances: self.instances,
            units,
            diagnostics: self.diagnostics,
        }
    }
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
