//! Cross-procedure optimization over MonoMIR (design §7.5, §11.2, §12.11).
//!
//! [`optimize`] runs after monomorphization and before any backend
//! partitioning. It builds the instance call graph, refines the effect
//! summaries to a fixpoint and inlines small callables whose MonoMIR is
//! visible, recording every inline/refusal decision in an [`OptReport`] for
//! `--emit=opt-report`. `#[jit]`/`#[hot_reload]` boundaries, recursion,
//! missing MIR, cleanup edges and a code-size budget are refusals; the pass
//! never reads machine code and never changes observable behavior.

use std::collections::{BTreeMap, BTreeSet};

use coralc_mir::opt::{self, EffectSummary};
use coralc_mir::{Body, Callee, Terminator, TerminatorKind, inline_call};
use coralc_mono::MonoOutput;
use coralc_typeck::Ty;

/// Tuning for [`optimize`].
#[derive(Clone, Debug)]
pub struct OptOptions {
    /// Largest callee accepted for inlining, in basic blocks.
    pub max_callee_blocks: usize,
    /// Largest callee accepted for inlining, in statements.
    pub max_callee_statements: usize,
    /// Statement growth allowed per caller through inlining.
    pub max_growth_statements: usize,
    /// Callables that keep their call boundary, keyed by module path and
    /// name; the value names the barrier (`jit` or `hot_reload`).
    pub barriers: BTreeMap<(Vec<String>, String), String>,
    /// Backend label recorded in the report.
    pub backend: String,
    /// Target triple recorded in the report; `None` means the host.
    pub target: Option<String>,
    /// Whether the build is AOT-only, recorded in the report.
    pub aot_only: bool,
}

impl Default for OptOptions {
    fn default() -> Self {
        Self {
            max_callee_blocks: 8,
            max_callee_statements: 24,
            max_growth_statements: 64,
            barriers: BTreeMap::new(),
            backend: "cranelift".to_owned(),
            target: None,
            aot_only: false,
        }
    }
}

/// Deterministic optimization report (`--emit=opt-report`, design §12.11).
#[derive(Clone, Debug)]
pub struct OptReport {
    document: serde_json::Value,
}

impl OptReport {
    /// Renders the report as deterministic pretty-printed JSON.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(&self.document)
            .unwrap_or_else(|_| "{\"schema\": 1}".to_owned())
    }
}

/// Runs the optimization pass over `mono` and returns its report.
pub fn optimize(mono: &mut MonoOutput, options: &OptOptions) -> OptReport {
    let adjacency = call_graph(mono);
    let (components, component_of) = strongly_connected(&adjacency);
    let mut decisions = Vec::new();
    // Components arrive callers-first; reversing processes callees first so
    // every inlined call site already carries its optimized callee body.
    for group in components.iter().rev() {
        for &caller in group {
            let mut body = mono.instances[caller].body.clone();
            inline_caller(
                &mut body,
                caller,
                mono,
                options,
                &component_of,
                &mut decisions,
            );
            mono.instances[caller].body = body;
        }
    }
    refine_effects(mono);
    build_report(mono, options, decisions)
}

/// One recorded call-edge decision.
#[derive(Clone, Debug)]
struct Decision {
    caller: String,
    callee: String,
    action: Action,
    reason: Option<Refusal>,
    detail: Option<String>,
    barrier: Option<String>,
    side: Option<&'static str>,
    suggestion: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Inline,
    Refuse,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Inline => "inline",
            Self::Refuse => "refuse",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    NoMir,
    Barrier,
    Recursive,
    Cleanup,
    Budget,
}

impl Refusal {
    fn name(self) -> &'static str {
        match self {
            Self::NoMir => "no_mir",
            Self::Barrier => "barrier",
            Self::Recursive => "recursive",
            Self::Cleanup => "cleanup",
            Self::Budget => "budget",
        }
    }
}

fn suggest(barrier: &str, callee: &str) -> Option<String> {
    match barrier {
        "jit" => Some(format!(
            "consider `#[auto]` on `{callee}` so callers can bind an AOT image"
        )),
        "hot_reload" => Some(format!(
            "consider `#[aot]` on `{callee}` if live reload is not required"
        )),
        _ => None,
    }
}

/// Classifies and splices the call sites of one caller body.
fn inline_caller(
    body: &mut Body,
    caller: usize,
    mono: &MonoOutput,
    options: &OptOptions,
    component_of: &[usize],
    decisions: &mut Vec<Decision>,
) {
    let caller_symbol = mono.instances[caller].symbol.clone();
    let caller_barrier = barrier_of(options, body).map(str::to_owned);
    let mut growth = 0_usize;
    let mut candidates: Vec<(usize, usize)> = Vec::new();
    for (block_index, block) in body.blocks.iter().enumerate() {
        let Some(Terminator {
            kind: TerminatorKind::Call { callee, unwind, .. },
            ..
        }) = &block.terminator
        else {
            continue;
        };
        match callee {
            Callee::Function {
                module,
                name,
                type_args,
                ..
            } => {
                let callee_index = match match_instance(mono, module, name, type_args) {
                    Matched::Unique(index) => index,
                    Matched::Missing => {
                        decisions.push(Decision {
                            caller: caller_symbol.clone(),
                            callee: display(module, name),
                            action: Action::Refuse,
                            reason: Some(Refusal::NoMir),
                            detail: Some("missing_instance".to_owned()),
                            barrier: None,
                            side: None,
                            suggestion: None,
                        });
                        continue;
                    }
                    Matched::Ambiguous => {
                        decisions.push(Decision {
                            caller: caller_symbol.clone(),
                            callee: display(module, name),
                            action: Action::Refuse,
                            reason: Some(Refusal::NoMir),
                            detail: Some("ambiguous_instance".to_owned()),
                            barrier: None,
                            side: None,
                            suggestion: None,
                        });
                        continue;
                    }
                };
                let callee_instance = &mono.instances[callee_index];
                let callee_symbol = callee_instance.symbol.clone();
                if let Some(barrier) = &caller_barrier {
                    decisions.push(Decision {
                        caller: caller_symbol.clone(),
                        callee: callee_symbol,
                        action: Action::Refuse,
                        reason: Some(Refusal::Barrier),
                        detail: None,
                        barrier: Some(barrier.clone()),
                        side: Some("caller"),
                        suggestion: None,
                    });
                    continue;
                }
                if let Some(barrier) = barrier_of(options, &callee_instance.body) {
                    decisions.push(Decision {
                        caller: caller_symbol.clone(),
                        callee: callee_symbol.clone(),
                        action: Action::Refuse,
                        reason: Some(Refusal::Barrier),
                        detail: None,
                        barrier: Some(barrier.to_owned()),
                        side: Some("callee"),
                        suggestion: suggest(barrier, &callee_symbol),
                    });
                    continue;
                }
                if component_of[callee_index] == component_of[caller] {
                    decisions.push(Decision {
                        caller: caller_symbol.clone(),
                        callee: callee_symbol,
                        action: Action::Refuse,
                        reason: Some(Refusal::Recursive),
                        detail: None,
                        barrier: None,
                        side: None,
                        suggestion: None,
                    });
                    continue;
                }
                let callee_body = &callee_instance.body;
                if unwind.is_some() {
                    decisions.push(cleanup(caller_symbol.clone(), callee_symbol, "unwind"));
                    continue;
                }
                if callee_body.is_async {
                    decisions.push(cleanup(caller_symbol.clone(), callee_symbol, "async"));
                    continue;
                }
                if callee_body.blocks.is_empty() {
                    decisions.push(Decision {
                        caller: caller_symbol.clone(),
                        callee: callee_symbol,
                        action: Action::Refuse,
                        reason: Some(Refusal::NoMir),
                        detail: Some("empty_body".to_owned()),
                        barrier: None,
                        side: None,
                        suggestion: None,
                    });
                    continue;
                }
                if has_unwind(callee_body) {
                    decisions.push(cleanup(caller_symbol.clone(), callee_symbol, "unwind"));
                    continue;
                }
                let statements = count_statements(callee_body);
                if callee_body.blocks.len() > options.max_callee_blocks
                    || statements > options.max_callee_statements
                {
                    decisions.push(budget(caller_symbol.clone(), callee_symbol, "size"));
                    continue;
                }
                if growth + statements > options.max_growth_statements {
                    decisions.push(budget(caller_symbol.clone(), callee_symbol, "growth"));
                    continue;
                }
                growth += statements;
                decisions.push(Decision {
                    caller: caller_symbol.clone(),
                    callee: callee_symbol,
                    action: Action::Inline,
                    reason: None,
                    detail: None,
                    barrier: None,
                    side: None,
                    suggestion: None,
                });
                candidates.push((block_index, callee_index));
            }
            Callee::External(name) => {
                decisions.push(opaque(caller_symbol.clone(), name.clone(), "external"));
            }
            Callee::Method(name) => {
                decisions.push(opaque(caller_symbol.clone(), name.clone(), "method"));
            }
            Callee::Intrinsic(name) => {
                decisions.push(opaque(caller_symbol.clone(), name.clone(), "intrinsic"));
            }
        }
    }
    // Splicing only appends blocks, so the recorded indices stay valid.
    for (block_index, callee_index) in candidates {
        let callee_body = mono.instances[callee_index].body.clone();
        inline_call(body, block_index, &callee_body);
    }
}

fn cleanup(caller: String, callee: String, detail: &str) -> Decision {
    Decision {
        caller,
        callee,
        action: Action::Refuse,
        reason: Some(Refusal::Cleanup),
        detail: Some(detail.to_owned()),
        barrier: None,
        side: None,
        suggestion: None,
    }
}

fn budget(caller: String, callee: String, detail: &str) -> Decision {
    Decision {
        caller,
        callee,
        action: Action::Refuse,
        reason: Some(Refusal::Budget),
        detail: Some(detail.to_owned()),
        barrier: None,
        side: None,
        suggestion: None,
    }
}

fn opaque(caller: String, callee: String, detail: &str) -> Decision {
    Decision {
        caller,
        callee,
        action: Action::Refuse,
        reason: Some(Refusal::NoMir),
        detail: Some(detail.to_owned()),
        barrier: None,
        side: None,
        suggestion: None,
    }
}

/// Whether `(module, name, type_args)` names exactly one instance.
enum Matched {
    Unique(usize),
    Missing,
    Ambiguous,
}

fn match_instance(mono: &MonoOutput, module: &[String], name: &str, type_args: &[Ty]) -> Matched {
    let mut found = None;
    let mut count = 0_usize;
    for (index, instance) in mono.instances.iter().enumerate() {
        if instance.body.module.as_slice() != module || instance.body.name != name {
            continue;
        }
        let same = instance.key.types.len() == type_args.len()
            && instance
                .key
                .types
                .iter()
                .zip(type_args)
                .all(|(left, right)| coralc_mono::erased_ty(left) == coralc_mono::erased_ty(right));
        if same {
            count += 1;
            found = Some(index);
        }
    }
    match (count, found) {
        (0, _) => Matched::Missing,
        (1, Some(index)) => Matched::Unique(index),
        _ => Matched::Ambiguous,
    }
}

fn call_graph(mono: &MonoOutput) -> Vec<Vec<usize>> {
    let mut adjacency: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); mono.instances.len()];
    for (caller, instance) in mono.instances.iter().enumerate() {
        for block in &instance.body.blocks {
            let Some(Terminator {
                kind:
                    TerminatorKind::Call {
                        callee:
                            Callee::Function {
                                module,
                                name,
                                type_args,
                                ..
                            },
                        ..
                    },
                ..
            }) = &block.terminator
            else {
                continue;
            };
            if let Matched::Unique(target) = match_instance(mono, module, name, type_args) {
                adjacency[caller].insert(target);
            }
        }
    }
    adjacency
        .into_iter()
        .map(|targets| targets.into_iter().collect())
        .collect()
}

/// Kosaraju over the instance call graph.
///
/// Returns the components in caller-first topological order together with
/// the component id of every instance.
fn strongly_connected(adjacency: &[Vec<usize>]) -> (Vec<Vec<usize>>, Vec<usize>) {
    let count = adjacency.len();
    let mut visited = vec![false; count];
    let mut finished = Vec::with_capacity(count);
    for start in 0..count {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let mut stack = vec![(start, 0_usize)];
        while let Some((node, next)) = stack.last_mut() {
            if *next < adjacency[*node].len() {
                let target = adjacency[*node][*next];
                *next += 1;
                if !visited[target] {
                    visited[target] = true;
                    stack.push((target, 0));
                }
            } else {
                finished.push(*node);
                stack.pop();
            }
        }
    }
    let mut reverse = vec![Vec::new(); count];
    for (source, targets) in adjacency.iter().enumerate() {
        for &target in targets {
            reverse[target].push(source);
        }
    }
    let mut component_of = vec![usize::MAX; count];
    let mut components = Vec::new();
    for &start in finished.iter().rev() {
        if component_of[start] != usize::MAX {
            continue;
        }
        let id = components.len();
        let mut members = Vec::new();
        let mut stack = vec![start];
        component_of[start] = id;
        while let Some(node) = stack.pop() {
            members.push(node);
            for &target in &reverse[node] {
                if component_of[target] == usize::MAX {
                    component_of[target] = id;
                    stack.push(target);
                }
            }
        }
        members.sort_unstable();
        components.push(members);
    }
    (components, component_of)
}

/// Refines the effect summaries over the final call graph.
fn refine_effects(mono: &mut MonoOutput) {
    let count = mono.instances.len();
    let mut summaries: Vec<EffectSummary> = mono
        .instances
        .iter()
        .map(|instance| opt::summarize(&instance.body))
        .collect();
    let adjacency = call_graph(mono);
    loop {
        let mut changed = false;
        for caller in 0..count {
            for &callee in &adjacency[caller] {
                let source = summaries[callee];
                changed |= merge(&mut summaries[caller], source);
            }
        }
        if !changed {
            break;
        }
    }
    for (instance, summary) in mono.instances.iter_mut().zip(summaries) {
        instance.effects = summary;
    }
}

fn merge(target: &mut EffectSummary, source: EffectSummary) -> bool {
    let mut changed = false;
    if source.reads && !target.reads {
        target.reads = true;
        changed = true;
    }
    if source.writes && !target.writes {
        target.writes = true;
        changed = true;
    }
    if source.may_panic && !target.may_panic {
        target.may_panic = true;
        changed = true;
    }
    if source.calls && !target.calls {
        target.calls = true;
        changed = true;
    }
    changed
}

fn barrier_of<'a>(options: &'a OptOptions, body: &Body) -> Option<&'a str> {
    options
        .barriers
        .get(&(body.module.clone(), body.name.clone()))
        .map(String::as_str)
}

fn has_unwind(body: &Body) -> bool {
    body.blocks.iter().any(|block| {
        matches!(
            &block.terminator,
            Some(Terminator {
                kind: TerminatorKind::Call {
                    unwind: Some(_),
                    ..
                },
                ..
            })
        )
    })
}

fn count_statements(body: &Body) -> usize {
    body.blocks.iter().map(|block| block.statements.len()).sum()
}

fn display(module: &[String], name: &str) -> String {
    if module.is_empty() {
        name.to_owned()
    } else {
        format!("{}::{name}", module.join("::"))
    }
}

fn build_report(mono: &MonoOutput, options: &OptOptions, decisions: Vec<Decision>) -> OptReport {
    let mut ordered = decisions;
    ordered.sort_by(|left, right| {
        (
            &left.caller,
            &left.callee,
            left.action.name(),
            left.reason.map(Refusal::name),
            left.detail.as_deref(),
            left.barrier.as_deref(),
            left.side,
        )
            .cmp(&(
                &right.caller,
                &right.callee,
                right.action.name(),
                right.reason.map(Refusal::name),
                right.detail.as_deref(),
                right.barrier.as_deref(),
                right.side,
            ))
    });
    let instances: Vec<serde_json::Value> = mono
        .instances
        .iter()
        .map(|instance| {
            let barrier = barrier_of(options, &instance.body);
            serde_json::json!({
                "symbol": instance.symbol,
                "origin": if instance.body.module.is_empty() {
                    "crate".to_owned()
                } else {
                    instance.body.module.join("::")
                },
                "blocks": instance.body.blocks.len(),
                "statements": count_statements(&instance.body),
                "effects": {
                    "reads": instance.effects.reads,
                    "writes": instance.effects.writes,
                    "may_panic": instance.effects.may_panic,
                    "calls": instance.effects.calls,
                },
                "image": if barrier.is_some() { "jit" } else { "aot" },
                "barrier": barrier,
            })
        })
        .collect();
    let decisions_json: Vec<serde_json::Value> = ordered
        .iter()
        .map(|decision| {
            serde_json::json!({
                "caller": decision.caller,
                "callee": decision.callee,
                "action": decision.action.name(),
                "reason": decision.reason.map(Refusal::name),
                "detail": decision.detail,
                "barrier": decision.barrier,
                "side": decision.side,
                "suggestion": decision.suggestion,
            })
        })
        .collect();
    let opaque: Vec<serde_json::Value> = ordered
        .iter()
        .filter(|decision| decision.reason == Some(Refusal::Barrier))
        .map(|decision| {
            serde_json::json!({
                "caller": decision.caller,
                "callee": decision.callee,
                "barrier": decision.barrier,
                "side": decision.side,
                "suggestion": decision.suggestion,
            })
        })
        .collect();
    let document = serde_json::json!({
        "schema": 1,
        "backend": options.backend,
        "target": options.target,
        "aot_only": options.aot_only,
        "instances": instances,
        "decisions": decisions_json,
        "opaque_hot_edges": opaque,
    });
    OptReport { document }
}
