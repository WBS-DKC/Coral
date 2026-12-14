//! Whole-body tag dataflow and cross-call contract checking.
//!
//! Each MIR body is analyzed with a forward must-analysis over the three
//! valued state lattice (`Coral_标签系统规格.md` §5, §6): a fixpoint pass
//! joins states at control-flow merges, then a deterministic replay in block
//! order emits `E-TAG-003`..`E-TAG-011`, `E-TAG-013`, `W-TAG-001` and the
//! return obligations `E-TAG-005`/`E-TAG-006`. Calls use the summaries from
//! [`crate::summary`]; constructors recognized by [`crate::construct`] seed
//! temporaries; the whitelist of §8 fixes the effects of standard methods.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use coralc_ast::generics::ClauseModifier;
use coralc_ast::tags::TagExpr;
use coralc_diag::{Diagnostic, DiagnosticArg, Provenance, Severity, messages, sort_diagnostics};
use coralc_hir::hir::HirCrate;
use coralc_mir::model::{
    AggregateKind, Body, Callee, Local, Mutability, Operand, Place, Projection, Rvalue,
    StatementKind, Storage, Terminator, TerminatorKind,
};
use coralc_span::{Sources, Span};

use crate::assert;
use crate::construct::{self, Constructor};
use crate::formula::{self, Formula, Verdict};
use crate::index::{TagClass, TagIndex, tag_text};
use crate::state::{TagState, Truth};
use crate::summary::{self, CallableSummary, ParamMode, SummaryIndex};

/// Upper bound on fixpoint block visits; the lattice is finite, so this never
/// triggers on valid input and only protects against future lattice bugs.
const VISIT_BUDGET: usize = 200_000;

/// Per-body tag-state report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BodyReport {
    /// Body name.
    pub name: String,
    /// Rendered report lines.
    pub lines: Vec<String>,
}

/// Complete result of the tag analysis.
#[derive(Clone, Debug, Default)]
pub struct TagOutput {
    /// Diagnostics in deterministic source order.
    pub diagnostics: Vec<Diagnostic>,
    /// `--emit=tag-state` reports in body order.
    pub reports: Vec<BodyReport>,
}

/// Runs the complete tag analysis over a lowered crate and its MIR bodies.
#[must_use]
pub fn check<'a>(krate: &HirCrate, bodies: &[Body], sources: impl Into<Sources<'a>>) -> TagOutput {
    let sources = sources.into();
    let (index, mut diagnostics) = TagIndex::build(krate);
    let (summaries, summary_diagnostics) = summary::build(krate, &index);
    diagnostics.extend(summary_diagnostics);
    for (_, summary) in summaries.iter() {
        if summary.trusted {
            diagnostics.push(
                Diagnostic::new(
                    messages::TAG_TRUSTED_CODE,
                    messages::TAG_TRUSTED_FUNCTION,
                    Severity::Info,
                    summary.span,
                )
                .with_arg("name", summary.name.clone()),
            );
        }
    }
    let constructors = construct::build(krate, sources);
    let mut reports = Vec::new();
    for body in bodies {
        let flow = Flow::new(body, &index, &summaries, &constructors);
        let (body_diagnostics, report) = flow.run();
        diagnostics.extend(body_diagnostics);
        reports.push(report);
    }
    diagnostics.extend(assert::check(krate, &index));
    sort_diagnostics(&mut diagnostics);
    TagOutput {
        diagnostics,
        reports,
    }
}

/// Why a guarantee atom of one local became `?` (§7.4 state provenance).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Cause {
    /// The local entered with an undetermined atom (parameter boundary).
    Entry,
    /// A control-flow merge disagreed on the atom.
    BranchMerge,
    /// A mutating operation invalidated a fragile atom.
    Invalidated {
        /// Span of the operation.
        span: Span,
    },
    /// A call without a matching contract left the atom open.
    UnknownCall {
        /// Span of the call.
        span: Span,
        /// Callee as written or reconstructed.
        callee: String,
    },
}

/// Abstract states of every local in one program point.
#[derive(Clone, Debug, PartialEq)]
struct StateMap {
    locals: Vec<TagState>,
    moved: BTreeSet<Local>,
    causes: BTreeMap<(Local, String), Cause>,
}

impl StateMap {
    fn join(&self, other: &Self, index: &TagIndex) -> Self {
        let locals: Vec<TagState> = self
            .locals
            .iter()
            .zip(&other.locals)
            .map(|(left, right)| left.join(right, index))
            .collect();
        let moved = self.moved.union(&other.moved).copied().collect();
        let mut causes = self.causes.clone();
        for (key, cause) in &other.causes {
            match causes.get(key) {
                Some(existing) if existing == cause => {}
                Some(_) => {
                    causes.insert(key.clone(), Cause::BranchMerge);
                }
                None => {
                    causes.insert(key.clone(), cause.clone());
                }
            }
        }
        for (local, (left, right)) in self.locals.iter().zip(&other.locals).enumerate() {
            for (name, info) in index.atoms() {
                if info.class == TagClass::Guarantee
                    && left.truth(name) != right.truth(name)
                    && locals
                        .get(local)
                        .is_some_and(|state| state.truth(name) == Truth::Unknown)
                {
                    causes.insert((local, name.to_owned()), Cause::BranchMerge);
                }
            }
        }
        Self {
            locals,
            moved,
            causes,
        }
    }
}

struct Flow<'a> {
    body: &'a Body,
    index: &'a TagIndex,
    summaries: &'a SummaryIndex,
    seeds: Vec<Option<Constructor>>,
    ref_targets: BTreeMap<Local, (Place, Mutability)>,
}

impl<'a> Flow<'a> {
    fn new(
        body: &'a Body,
        index: &'a TagIndex,
        summaries: &'a SummaryIndex,
        constructors: &BTreeMap<u32, Constructor>,
    ) -> Self {
        let seeds = body
            .locals
            .iter()
            .map(|decl| constructors.get(&decl.span.start).cloned())
            .collect();
        let mut ref_targets = BTreeMap::new();
        for block in &body.blocks {
            for statement in &block.statements {
                if let StatementKind::Assign(place, Rvalue::Ref(source, mutability)) =
                    &statement.kind
                    && place.projections.is_empty()
                {
                    ref_targets.insert(place.local, (source.clone(), *mutability));
                }
            }
        }
        // `let r = &mut a` lowers to `_t = ref mut _a; _r = copy _t` (§4.2):
        // propagate the reference target through copies and moves so writes
        // through `_r` reach `_a` (§6.3, §6.5).
        for block in &body.blocks {
            for statement in &block.statements {
                let StatementKind::Assign(place, rvalue) = &statement.kind else {
                    continue;
                };
                let source = match rvalue {
                    Rvalue::Use(Operand::Copy(source) | Operand::Move(source))
                    | Rvalue::Copy(source)
                    | Rvalue::Move(source)
                        if source.projections.is_empty() =>
                    {
                        source
                    }
                    _ => continue,
                };
                if !place.projections.is_empty() || ref_targets.contains_key(&place.local) {
                    continue;
                }
                if let Some(target) = ref_targets.get(&source.local).cloned() {
                    ref_targets.insert(place.local, target);
                }
            }
        }
        Self {
            body,
            index,
            summaries,
            seeds,
            ref_targets,
        }
    }

    fn run(&self) -> (Vec<Diagnostic>, BodyReport) {
        let entry = self.entry_state();
        let mut in_states: Vec<Option<StateMap>> = vec![None; self.body.blocks.len()];
        let mut queue = VecDeque::new();
        if !self.body.blocks.is_empty() {
            in_states[0] = Some(entry);
            queue.push_back(0);
        }
        let mut visits = 0usize;
        while let Some(block) = queue.pop_front() {
            visits += 1;
            if visits > VISIT_BUDGET {
                break;
            }
            let Some(input) = in_states[block].clone() else {
                continue;
            };
            let output = self.transfer(block, input, None);
            for successor in self.successors(block) {
                let merged = match &in_states[successor] {
                    Some(existing) => existing.join(&output, self.index),
                    None => output.clone(),
                };
                if in_states[successor].as_ref() != Some(&merged) {
                    in_states[successor] = Some(merged);
                    queue.push_back(successor);
                }
            }
        }

        let mut diagnostics = Vec::new();
        let mut report = BodyReport {
            name: self.body.name.clone(),
            lines: vec![format!("fn {}", self.body.name)],
        };
        let mut contradiction_reported = false;
        for (block, slot) in in_states.iter().enumerate() {
            let Some(state) = slot.clone() else {
                continue;
            };
            if !contradiction_reported
                && let Some(local) = (0..state.locals.len()).find(|local| {
                    !formula::consistent(
                        &state.locals[*local].base(self.index),
                        state.locals[*local].facts(),
                    )
                })
            {
                // §7.1: judge nothing before checking `base(σ) ∧ H` for
                // satisfiability; contradictory knowledge is E-TAG-013.
                let tag = state.locals[local]
                    .facts()
                    .iter()
                    .map(Formula::render)
                    .collect::<Vec<_>>()
                    .join(" and ");
                diagnostics.push(
                    Diagnostic::error(
                        messages::TAG_KNOWLEDGE_CODE,
                        messages::TAG_KNOWLEDGE_CONFLICT,
                        self.body.span,
                    )
                    .with_arg("name", self.local_display(local))
                    .with_arg("tag", tag)
                    .with_note(messages::TAG_HELP_CONFLICT, BTreeMap::new()),
                );
                contradiction_reported = true;
            }
            report.lines.push(format!("bb{block}:"));
            for local in 0..self.body.locals.len() {
                if !matches!(
                    self.body.locals[local].storage,
                    Storage::Param | Storage::Local | Storage::Return
                ) {
                    continue;
                }
                let moved = if state.moved.contains(&local) {
                    " (moved)"
                } else {
                    ""
                };
                report.lines.push(format!(
                    "  {}{moved}: {}",
                    self.local_display(local),
                    state.locals[local].render(self.index)
                ));
            }
            self.transfer(block, state, Some(&mut diagnostics));
        }
        (diagnostics, report)
    }

    fn successors(&self, block: usize) -> Vec<usize> {
        let Some(terminator) = &self.body.blocks[block].terminator else {
            return Vec::new();
        };
        match &terminator.kind {
            TerminatorKind::Goto(target) => vec![*target],
            TerminatorKind::SwitchInt {
                targets, otherwise, ..
            } => {
                let mut result: Vec<usize> = targets.iter().map(|(_, target)| *target).collect();
                result.push(*otherwise);
                result
            }
            TerminatorKind::Call { target, .. } | TerminatorKind::Drop { target, .. } => {
                vec![*target]
            }
            TerminatorKind::Return | TerminatorKind::Unreachable => Vec::new(),
        }
    }

    fn entry_state(&self) -> StateMap {
        let mut locals: Vec<TagState> = (0..self.body.locals.len())
            .map(|_| TagState::fresh(self.index))
            .collect();
        let mut causes = BTreeMap::new();
        for (local, seed) in self.seeds.iter().enumerate() {
            if let Some(seed) = seed {
                locals[local] = self.seed_state(seed);
            }
        }
        match self.summaries.get(self.body.hir) {
            Some(summary) => {
                for (position, param) in summary.params.iter().enumerate() {
                    let local = position + 1;
                    if local >= locals.len() {
                        break;
                    }
                    let requirements: Vec<Formula> = param
                        .requirement
                        .as_ref()
                        .map(|tag| vec![tag.formula.clone()])
                        .unwrap_or_default();
                    let mut state = TagState::entry(self.index, &requirements, true);
                    for item in &summary.contract {
                        if item.target == position && item.modifier == ClauseModifier::Preserves {
                            state.add_fact(item.tag.formula.clone());
                            state.apply_literals(&item.tag.formula, self.index);
                        }
                    }
                    self.note_entry_causes(&state, local, &mut causes);
                    locals[local] = state;
                }
            }
            None => {
                // Untracked callable (closure): parameters are a trust
                // boundary, so taints are conservatively assumed present.
                for local in 1..=self.body.arg_count.min(locals.len().saturating_sub(1)) {
                    locals[local].set_all_taints(self.index, true);
                    self.note_entry_causes(&locals[local], local, &mut causes);
                }
            }
        }
        StateMap {
            locals,
            moved: BTreeSet::new(),
            causes,
        }
    }

    /// Marks every still-undetermined guarantee atom of a parameter as an
    /// entry-boundary cause (§7.1: requirements may leave atoms open).
    fn note_entry_causes(
        &self,
        state: &TagState,
        local: Local,
        causes: &mut BTreeMap<(Local, String), Cause>,
    ) {
        for (name, info) in self.index.atoms() {
            if info.class == TagClass::Guarantee && state.truth(name) == Truth::Unknown {
                causes.insert((local, name.to_owned()), Cause::Entry);
            }
        }
    }

    fn seed_state(&self, constructor: &Constructor) -> TagState {
        let mut state = TagState::fresh(self.index);
        match constructor {
            Constructor::Empty | Constructor::Repeated => {
                state.force_atom(self.index, "ascending", Truth::Yes);
                state.force_atom(self.index, "descending", Truth::Yes);
            }
            Constructor::Literals(values) => {
                let (ascending, descending) = construct::direction(values);
                state.force_atom(self.index, "ascending", ascending);
                state.force_atom(self.index, "descending", descending);
            }
            Constructor::Opaque | Constructor::CleanString | Constructor::InterpolatedString => {}
        }
        state
    }

    fn transfer(
        &self,
        block: usize,
        mut state: StateMap,
        mut diagnostics: Option<&mut Vec<Diagnostic>>,
    ) -> StateMap {
        let basic_block = &self.body.blocks[block];
        for statement in &basic_block.statements {
            match &statement.kind {
                StatementKind::Assign(place, rvalue) => {
                    self.apply_assign(&mut state, place, rvalue, statement.span);
                }
                StatementKind::TagCheck { place, tag } => {
                    if let Some(diagnostics) = diagnostics.as_deref_mut() {
                        self.apply_tag_check(&mut state, place, tag, statement.span, diagnostics);
                    }
                }
                StatementKind::Trust { place, tag } => {
                    self.apply_trust(
                        &mut state,
                        place,
                        tag,
                        statement.span,
                        diagnostics.as_deref_mut(),
                    );
                }
                StatementKind::StorageLive(_)
                | StatementKind::StorageDead(_)
                | StatementKind::SetDropFlag(_, _)
                | StatementKind::Await(_)
                | StatementKind::Nop => {}
            }
        }
        if let Some(terminator) = &basic_block.terminator {
            match &terminator.kind {
                TerminatorKind::Call {
                    callee, args, dest, ..
                } => {
                    if let Some(diagnostics) = diagnostics.as_deref_mut() {
                        self.apply_call(&mut state, callee, args, dest, terminator, diagnostics);
                    } else {
                        // Fixpoint pass: skip diagnostics but keep effects.
                        let mut sink = Vec::new();
                        self.apply_call(&mut state, callee, args, dest, terminator, &mut sink);
                    }
                }
                TerminatorKind::Return => {
                    if let Some(diagnostics) = diagnostics {
                        self.check_return_obligations(&state, terminator.span, diagnostics);
                    }
                }
                _ => {}
            }
        }
        state
    }

    // ----- assignments and reads -------------------------------------------

    fn apply_assign(&self, state: &mut StateMap, place: &Place, rvalue: &Rvalue, span: Span) {
        if !place.projections.is_empty() {
            self.apply_projected_write(state, place, rvalue, span);
            return;
        }
        let dest = place.local;
        if matches!(
            self.body.locals.get(dest).map(|decl| decl.storage),
            Some(Storage::Temp)
        ) && self.seeds[dest].is_some()
        {
            // Reads feeding a macro construction only join taints.
            if let Some(source) = self.rvalue_source_state(state, rvalue)
                && let Some(slot) = state.locals.get_mut(dest)
            {
                slot.join_taints(&source, self.index);
            }
            return;
        }
        let transfer = self.transports_value(dest, rvalue);
        let Some(new_state) = self.eval_rvalue(state, rvalue, transfer) else {
            return;
        };
        if dest < state.locals.len() {
            let fallback = Cause::Invalidated { span };
            let source = self
                .rvalue_source_place(rvalue)
                .and_then(|place| self.resolved_local(place));
            state.locals[dest] = new_state;
            self.record_unknown_causes(state, dest, fallback, source);
            if let Rvalue::Move(source) | Rvalue::Use(Operand::Move(source)) = rvalue {
                self.mark_moved(state, source);
            }
        }
    }

    fn apply_projected_write(
        &self,
        state: &mut StateMap,
        place: &Place,
        rvalue: &Rvalue,
        span: Span,
    ) {
        // §6.5: the write invalidates fragile atoms of the root regardless of
        // the source; the source state only joins taints.
        let source = self
            .rvalue_source_state(state, rvalue)
            .unwrap_or_else(|| TagState::fresh(self.index));
        // Projections on a reference local (`*r = e`, `r[0] = e`, `r.f = e`)
        // write the referent (§6.3); MIR omits the implicit dereference.
        let target = self
            .ref_targets
            .get(&place.local)
            .filter(|_| !place.projections.is_empty())
            .map_or(place.local, |(target, _)| target.local);
        let before = state.locals.get(target).cloned();
        if let Some(slot) = state.locals.get_mut(target) {
            slot.apply_write(&source, self.index);
        }
        if let Some(before) = before {
            self.note_invalidations(state, target, &before, Cause::Invalidated { span });
        }
    }

    /// Whether an assignment transports the value instead of deep-copying it.
    ///
    /// The return slot receives the return expression unchanged: §7.1 checks
    /// the verdict on the expression itself, so the internal store must not
    /// apply the `=` deep-copy effect. Assignments whose source is a temporary
    /// take the temporary over (§6.2, `let y = expr;` with a temporary value)
    /// instead of copying it, so established guarantees survive.
    fn transports_value(&self, dest: Local, rvalue: &Rvalue) -> bool {
        let place = match rvalue {
            Rvalue::Use(Operand::Copy(place)) | Rvalue::Copy(place) => place,
            _ => return false,
        };
        dest == self.body.return_local
            || self
                .body
                .locals
                .get(place.local)
                .is_some_and(|decl| decl.storage == Storage::Temp)
    }

    fn eval_rvalue(&self, state: &StateMap, rvalue: &Rvalue, transfer: bool) -> Option<TagState> {
        let fresh = || TagState::fresh(self.index);
        let snapshot = |place: &Place| {
            self.resolved_state(state, place)
                .cloned()
                .unwrap_or_else(|| TagState::fresh(self.index))
        };
        Some(match rvalue {
            Rvalue::Use(Operand::Copy(place)) | Rvalue::Copy(place) => {
                if transfer || self.ref_targets.contains_key(&place.local) {
                    snapshot(place)
                } else {
                    snapshot(place).deep_copy(self.index)
                }
            }
            Rvalue::Use(Operand::Move(place)) | Rvalue::Move(place) => snapshot(place),
            Rvalue::Use(Operand::Constant(_)) | Rvalue::Use(Operand::FnRef(_)) => fresh(),
            Rvalue::Ref(source, _) => snapshot(source),
            Rvalue::BinaryOp(_, _, _)
            | Rvalue::UnaryOp(_, _)
            | Rvalue::Cast(_, _)
            | Rvalue::Len(_)
            | Rvalue::Discriminant(_)
            | Rvalue::DropFlag(_)
            | Rvalue::TensorOp(_, _) => fresh(),
            Rvalue::Repeat(operand, _) => {
                let mut result = fresh();
                result.force_atom(self.index, "ascending", Truth::Yes);
                result.force_atom(self.index, "descending", Truth::Yes);
                if let Some(source) = self.operand_state(state, operand) {
                    result.join_taints(&source, self.index);
                }
                result
            }
            Rvalue::Aggregate(kind, operands) => {
                let mut result = fresh();
                if *kind == AggregateKind::Array {
                    let values: Option<Vec<i128>> = operands
                        .iter()
                        .map(|operand| match operand {
                            Operand::Constant(text) => construct::parse_int_constant(text),
                            _ => None,
                        })
                        .collect();
                    if let Some(values) = values {
                        let (ascending, descending) = construct::direction(&values);
                        result.force_atom(self.index, "ascending", ascending);
                        result.force_atom(self.index, "descending", descending);
                    }
                }
                result.join_taints(&self.join_operand_states(state, operands), self.index);
                result
            }
        })
    }

    /// Reads the taint-carrying state an assignment copies from.
    fn rvalue_source_state(&self, state: &StateMap, rvalue: &Rvalue) -> Option<TagState> {
        match rvalue {
            Rvalue::Use(operand) => self.operand_state(state, operand),
            Rvalue::Copy(place) | Rvalue::Move(place) => self.resolved_state(state, place).cloned(),
            Rvalue::Ref(source, _) => self.resolved_state(state, source).cloned(),
            Rvalue::Aggregate(_, operands) => Some(self.join_operand_states(state, operands)),
            Rvalue::Repeat(operand, _) => self.operand_state(state, operand),
            _ => None,
        }
    }

    fn operand_place<'o>(&self, operand: &'o Operand) -> Option<&'o Place> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => Some(place),
            Operand::Constant(_) | Operand::FnRef(_) => None,
        }
    }

    fn operand_state(&self, state: &StateMap, operand: &Operand) -> Option<TagState> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                self.resolved_state(state, place).cloned()
            }
            Operand::Constant(_) | Operand::FnRef(_) => None,
        }
    }

    fn join_operand_states(&self, state: &StateMap, operands: &[Operand]) -> TagState {
        let mut joined = TagState::fresh(self.index);
        for operand in operands {
            if let Some(source) = self.operand_state(state, operand) {
                joined.join_taints(&source, self.index);
            }
        }
        joined
    }

    /// Resolves a place to the state it denotes, following tracked borrows.
    fn resolved_state<'b>(&self, state: &'b StateMap, place: &Place) -> Option<&'b TagState> {
        self.resolved_state_inner(state, place, 0)
    }

    fn resolved_state_inner<'b>(
        &self,
        state: &'b StateMap,
        place: &Place,
        depth: usize,
    ) -> Option<&'b TagState> {
        if depth > 8 {
            return None;
        }
        if place.projections.is_empty() {
            if let Some((target, _)) = self.ref_targets.get(&place.local) {
                return self.resolved_state_inner(state, target, depth + 1);
            }
            return state.locals.get(place.local);
        }
        if matches!(place.projections.as_slice(), [Projection::Deref]) {
            if let Some((target, _)) = self.ref_targets.get(&place.local) {
                return self.resolved_state_inner(state, target, depth + 1);
            }
            return state.locals.get(place.local);
        }
        None
    }

    fn mark_moved(&self, state: &mut StateMap, place: &Place) {
        let Some(decl) = self.body.locals.get(place.local) else {
            return;
        };
        if !matches!(decl.storage, Storage::Local | Storage::Param) {
            return;
        }
        if place.projections.is_empty() {
            state.moved.insert(place.local);
            return;
        }
        // §6.7: a partial move invalidates the fragile atoms of the scrutinee
        // and clears `H`.
        if let Some(slot) = state.locals.get_mut(place.local) {
            slot.apply_mut_default(self.index);
        }
    }

    // ----- provenance helpers ----------------------------------------------

    /// Returns the place an assignment reads its state from.
    fn rvalue_source_place<'r>(&self, rvalue: &'r Rvalue) -> Option<&'r Place> {
        match rvalue {
            Rvalue::Use(Operand::Copy(place) | Operand::Move(place))
            | Rvalue::Copy(place)
            | Rvalue::Move(place)
            | Rvalue::Ref(place, _) => Some(place),
            _ => None,
        }
    }

    /// Returns the local whose state a place denotes, following `&`/`&mut`
    /// temporaries created by `Ref` assignments.
    fn resolved_local(&self, place: &Place) -> Option<Local> {
        let deref_only = place.projections.is_empty()
            || matches!(place.projections.as_slice(), [Projection::Deref]);
        if deref_only && let Some((target, _)) = self.ref_targets.get(&place.local) {
            if target.projections.is_empty() {
                return Some(target.local);
            }
            return None;
        }
        if place.projections.is_empty()
            || matches!(place.projections.as_slice(), [Projection::Deref])
        {
            return Some(place.local);
        }
        None
    }

    /// Records the cause of every still-undetermined guarantee atom after an
    /// assignment: the source cause when knowledge was copied, the operation
    /// fallback otherwise.
    fn record_unknown_causes(
        &self,
        state: &mut StateMap,
        dest: Local,
        fallback: Cause,
        source: Option<Local>,
    ) {
        let Some(slot) = state.locals.get(dest) else {
            return;
        };
        let unknown: Vec<String> = self
            .index
            .atoms()
            .filter(|(name, info)| {
                info.class == TagClass::Guarantee && slot.truth(name) == Truth::Unknown
            })
            .map(|(name, _)| name.to_owned())
            .collect();
        for name in unknown {
            let cause = source
                .and_then(|source| state.causes.get(&(source, name.clone())).cloned())
                .unwrap_or_else(|| fallback.clone());
            state.causes.insert((dest, name), cause);
        }
    }

    /// Marks the guarantee atoms that a mutation turned from a definite value
    /// into `?` with the given cause.
    fn note_invalidations(
        &self,
        state: &mut StateMap,
        local: Local,
        before: &TagState,
        cause: Cause,
    ) {
        let Some(after) = state.locals.get(local) else {
            return;
        };
        let invalidated: Vec<String> = self
            .index
            .atoms()
            .filter(|(name, info)| {
                info.class == TagClass::Guarantee
                    && before.truth(name) != Truth::Unknown
                    && after.truth(name) == Truth::Unknown
            })
            .map(|(name, _)| name.to_owned())
            .collect();
        for name in invalidated {
            state.causes.insert((local, name), cause.clone());
        }
    }

    /// Builds the structured state provenance attached to tag diagnostics
    /// (§7.4: position, current atom state with the origin of every `?`).
    fn provenance(&self, state: &StateMap, place: &Place, formula: &Formula) -> Provenance {
        let mut atoms = serde_json::Map::new();
        let mut causes = Vec::new();
        let resolved = self.resolved_state(state, place);
        if let Some(slot) = resolved {
            for (name, info) in self.index.atoms() {
                let symbol = match info.class {
                    TagClass::Guarantee => match slot.truth(name) {
                        Truth::Yes => "+",
                        Truth::No => "-",
                        Truth::Unknown => "?",
                    },
                    TagClass::Taint => {
                        if slot.taint(name) {
                            "+"
                        } else {
                            "-"
                        }
                    }
                };
                atoms.insert(name.to_owned(), serde_json::Value::from(symbol));
            }
            if let Some(local) = self.resolved_local(place) {
                for atom in formula.atoms() {
                    if slot.truth(atom) != Truth::Unknown {
                        continue;
                    }
                    if let Some(cause) = state.causes.get(&(local, atom.to_owned())) {
                        let mut entry = serde_json::Map::new();
                        entry.insert("atom".to_owned(), serde_json::Value::from(atom));
                        match cause {
                            Cause::Entry => {
                                entry.insert("kind".to_owned(), "entry".into());
                            }
                            Cause::BranchMerge => {
                                entry.insert("kind".to_owned(), "branch-merge".into());
                            }
                            Cause::Invalidated { span } => {
                                entry.insert("kind".to_owned(), "invalidated".into());
                                entry.insert(
                                    "span".to_owned(),
                                    serde_json::json!([span.start, span.end]),
                                );
                            }
                            Cause::UnknownCall { span, callee } => {
                                entry.insert("kind".to_owned(), "unknown-call".into());
                                entry.insert("callee".to_owned(), callee.as_str().into());
                                entry.insert(
                                    "span".to_owned(),
                                    serde_json::json!([span.start, span.end]),
                                );
                            }
                        }
                        causes.push(serde_json::Value::Object(entry));
                    }
                }
            }
        }
        let facts: Vec<serde_json::Value> = resolved
            .map(|slot| {
                let mut rendered: Vec<String> = slot.facts().iter().map(Formula::render).collect();
                rendered.sort();
                rendered.into_iter().map(serde_json::Value::from).collect()
            })
            .unwrap_or_default();
        Provenance(serde_json::json!({
            "stage": "tags",
            "place": self.display_place(place),
            "atoms": serde_json::Value::Object(atoms),
            "facts": facts,
            "causes": causes,
        }))
    }

    /// Renders a place for provenance, resolving `&`/`&mut` temporaries to
    /// the borrowed place.
    fn display_place(&self, place: &Place) -> String {
        if place.projections.is_empty()
            && let Some((target, _)) = self.ref_targets.get(&place.local)
        {
            return self.place_name(target);
        }
        self.place_name(place)
    }

    /// Attaches the §11.3 explanation to a tag diagnostic: the current atom
    /// state, the origin of every `?` atom of the obligation, and a repair
    /// hint selected by the dominant origin.
    fn explain(
        &self,
        mut diagnostic: Diagnostic,
        state: &StateMap,
        place: &Place,
        formula: &Formula,
    ) -> Diagnostic {
        let Some(slot) = self.resolved_state(state, place) else {
            return diagnostic.with_note(messages::TAG_HELP_REPAIR, BTreeMap::new());
        };
        let mut atoms: Vec<String> = self
            .index
            .atoms()
            .map(|(name, info)| {
                let value = match info.class {
                    TagClass::Guarantee => match slot.truth(name) {
                        Truth::Yes => "+",
                        Truth::No => "-",
                        Truth::Unknown => "?",
                    },
                    TagClass::Taint => {
                        if slot.taint(name) {
                            "+"
                        } else {
                            "-"
                        }
                    }
                };
                format!("{name}={value}")
            })
            .collect();
        atoms.sort();
        diagnostic = diagnostic.with_note(
            messages::TAG_STATE,
            BTreeMap::from([("atoms".to_owned(), DiagnosticArg::String(atoms.join(", ")))]),
        );
        let Some(local) = self.resolved_local(place) else {
            return diagnostic.with_note(messages::TAG_HELP_REPAIR, BTreeMap::new());
        };
        let mut hint = messages::TAG_HELP_REPAIR;
        let mut seen = BTreeSet::new();
        for atom in formula.atoms() {
            if slot.truth(atom) != Truth::Unknown || !seen.insert(atom.to_owned()) {
                continue;
            }
            let Some(cause) = state.causes.get(&(local, atom.to_owned())) else {
                continue;
            };
            let args =
                || BTreeMap::from([("atom".to_owned(), DiagnosticArg::String(atom.to_owned()))]);
            match cause {
                Cause::Entry => {
                    diagnostic = diagnostic.with_note(messages::TAG_ORIGIN_ENTRY, args());
                }
                Cause::BranchMerge => {
                    diagnostic = diagnostic.with_note(messages::TAG_ORIGIN_BRANCH_MERGE, args());
                    hint = messages::TAG_HELP_BRANCH_MERGE;
                }
                Cause::Invalidated { span } => {
                    diagnostic =
                        diagnostic.with_label(*span, messages::TAG_ORIGIN_INVALIDATED, args());
                    hint = messages::TAG_HELP_REBUILD;
                }
                Cause::UnknownCall { span, callee } => {
                    diagnostic = diagnostic.with_label(
                        *span,
                        messages::TAG_ORIGIN_UNKNOWN_CALL,
                        BTreeMap::from([
                            ("atom".to_owned(), DiagnosticArg::String(atom.to_owned())),
                            ("callee".to_owned(), DiagnosticArg::String(callee.clone())),
                        ]),
                    );
                    hint = messages::TAG_HELP_UNKNOWN_CALL;
                }
            }
        }
        diagnostic.with_note(hint, BTreeMap::new())
    }

    // ----- tag checks and trust --------------------------------------------

    fn apply_tag_check(
        &self,
        state: &mut StateMap,
        place: &Place,
        tag: &TagExpr,
        span: Span,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let name = self.place_name(place);
        if state.moved.contains(&place.local) {
            diagnostics.push(
                Diagnostic::error(
                    messages::TAG_INVALID_PLACE_CODE,
                    messages::TAG_INVALID_PLACE,
                    span,
                )
                .with_arg("name", name),
            );
            return;
        }
        if place
            .projections
            .iter()
            .any(|projection| matches!(projection, Projection::Index(_)))
        {
            diagnostics.push(
                Diagnostic::error(
                    messages::TAG_ELEMENT_LEVEL_CODE,
                    messages::TAG_ELEMENT_LEVEL,
                    span,
                )
                .with_arg("name", name),
            );
            return;
        }
        let Some(formula) = self.index.expand(tag) else {
            self.report_undefined(tag, span, diagnostics);
            return;
        };
        let text = tag_text(tag);
        let check_state = self
            .resolved_state(state, place)
            .cloned()
            .unwrap_or_else(|| TagState::fresh(self.index));
        match check_state.verdict(&formula, self.index) {
            Verdict::True => {}
            Verdict::False => {
                let mut diagnostic = Diagnostic::error(
                    messages::TAG_CHECK_FALSE_CODE,
                    messages::TAG_CHECK_FALSE,
                    span,
                )
                .with_arg("tag", text);
                diagnostic.provenance = Some(self.provenance(state, place, &formula));
                diagnostics.push(self.explain(diagnostic, state, place, &formula));
            }
            Verdict::Unknown => {
                let mut diagnostic = Diagnostic::error(
                    messages::TAG_CHECK_UNKNOWN_CODE,
                    messages::TAG_CHECK_UNKNOWN,
                    span,
                )
                .with_arg("tag", text);
                diagnostic.provenance = Some(self.provenance(state, place, &formula));
                diagnostics.push(self.explain(diagnostic, state, place, &formula));
            }
        }
    }

    fn apply_trust(
        &self,
        state: &mut StateMap,
        place: &Place,
        tag: &TagExpr,
        span: Span,
        mut diagnostics: Option<&mut Vec<Diagnostic>>,
    ) {
        let name = self.place_name(place);
        if state.moved.contains(&place.local) {
            if let Some(diagnostics) = diagnostics.as_deref_mut() {
                diagnostics.push(
                    Diagnostic::error(
                        messages::TAG_INVALID_PLACE_CODE,
                        messages::TAG_INVALID_PLACE,
                        span,
                    )
                    .with_arg("name", name),
                );
            }
            return;
        }
        if place
            .projections
            .iter()
            .any(|projection| matches!(projection, Projection::Index(_)))
        {
            if let Some(diagnostics) = diagnostics.as_deref_mut() {
                diagnostics.push(
                    Diagnostic::error(
                        messages::TAG_ELEMENT_LEVEL_CODE,
                        messages::TAG_ELEMENT_LEVEL,
                        span,
                    )
                    .with_arg("name", name),
                );
            }
            return;
        }
        let Some(formula) = self.index.expand(tag) else {
            if let Some(diagnostics) = diagnostics.as_deref_mut() {
                self.report_undefined(tag, span, diagnostics);
            }
            return;
        };
        let text = tag_text(tag);
        let plain = place.projections.is_empty()
            || (matches!(place.projections.as_slice(), [Projection::Deref])
                && !self.ref_targets.contains_key(&place.local));
        if let Some(diagnostics) = diagnostics {
            diagnostics.push(
                Diagnostic::new(
                    messages::TAG_TRUST_CODE,
                    messages::TAG_TRUST_RECORDED,
                    Severity::Info,
                    span,
                )
                .with_arg("name", name.clone())
                .with_arg("tag", text.clone()),
            );
            let consistent = state
                .locals
                .get(place.local)
                .is_none_or(|slot| slot.trust_consistent(&formula, self.index));
            if plain && !consistent {
                let mut diagnostic = Diagnostic::error(
                    messages::TAG_KNOWLEDGE_CODE,
                    messages::TAG_KNOWLEDGE_CONFLICT,
                    span,
                )
                .with_arg("name", name.clone())
                .with_arg("tag", text.clone());
                diagnostic.provenance = Some(self.provenance(state, place, &formula));
                diagnostics
                    .push(diagnostic.with_note(messages::TAG_HELP_CONFLICT, BTreeMap::new()));
            }
        }
        if !plain {
            // Field projections are legal attachments, but this analysis only
            // tracks whole locals; the claim is recorded without state effect.
            return;
        }
        let Some(slot) = state.locals.get_mut(place.local) else {
            return;
        };
        slot.add_fact(formula.clone());
        slot.apply_literals(&formula, self.index);
    }

    fn report_undefined(&self, tag: &TagExpr, span: Span, diagnostics: &mut Vec<Diagnostic>) {
        diagnostics.push(
            Diagnostic::error(messages::TAG_UNDEFINED_CODE, messages::TAG_UNDEFINED, span)
                .with_arg("name", tag_text(tag)),
        );
    }

    // ----- calls ------------------------------------------------------------

    fn apply_call(
        &self,
        state: &mut StateMap,
        callee: &Callee,
        args: &[Operand],
        dest: &Place,
        terminator: &Terminator,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        for arg in args {
            if let Operand::Move(place) = arg {
                self.mark_moved(state, place);
            }
        }
        let span = terminator.span;
        match callee {
            Callee::Function { module, name, .. } => {
                // MIR lowers `extern "C"` declarations to module-less calls;
                // their summaries live in the extern table (§6.4).
                let (summary, extern_like) = match self.summaries.function(module, name) {
                    Some(summary) => (Some(summary), false),
                    None if module.is_empty() => (self.summaries.external(name), true),
                    None => (None, false),
                };
                if let Some(summary) = summary {
                    self.contract_call(state, summary, args, dest, span, diagnostics, extern_like);
                } else if let Some(kind) = known_function(name) {
                    self.known_function_call(state, kind, name, args, dest, span, diagnostics);
                } else {
                    self.fallback_call(state, args, dest, span, name);
                }
            }
            Callee::External(path) => {
                if let Some(summary) = self.summaries.external(path) {
                    self.contract_call(state, summary, args, dest, span, diagnostics, true);
                } else if let Some(kind) = known_function(path) {
                    self.known_function_call(state, kind, path, args, dest, span, diagnostics);
                } else {
                    self.fallback_call(state, args, dest, span, path);
                }
            }
            Callee::Method(name) => {
                if let Some(summary) = self.summaries.method(name) {
                    self.contract_call(state, summary, args, dest, span, diagnostics, false);
                } else if let Some(kind) = known_method(name) {
                    self.known_method_call(state, kind, args, dest, span);
                } else {
                    self.fallback_call(state, args, dest, span, name);
                }
            }
            Callee::Intrinsic(name) => {
                if name == "Clone::clone"
                    && let Some(source) =
                        args.first().and_then(|arg| self.operand_state(state, arg))
                {
                    let copied = source.deep_copy(self.index);
                    self.write_dest(state, dest, copied);
                    let cause = Cause::Invalidated { span };
                    let source_local = args
                        .first()
                        .and_then(|arg| self.operand_place(arg))
                        .and_then(|place| self.resolved_local(place));
                    self.record_unknown_causes(state, dest.local, cause, source_local);
                    return;
                }
                self.fallback_call(state, args, dest, span, name);
            }
        }
    }

    fn contract_call(
        &self,
        state: &mut StateMap,
        summary: &CallableSummary,
        args: &[Operand],
        dest: &Place,
        span: Span,
        diagnostics: &mut Vec<Diagnostic>,
        extern_like: bool,
    ) {
        for (position, param) in summary.params.iter().enumerate() {
            let Some(requirement) = &param.requirement else {
                continue;
            };
            let Some(operand) = args.get(position) else {
                continue;
            };
            let verdict = self
                .operand_state(state, operand)
                .map_or(Verdict::Unknown, |target| {
                    target.verdict(&requirement.formula, self.index)
                });
            let argument = self.argument_name(operand, position);
            match verdict {
                Verdict::True => {}
                Verdict::False => {
                    let mut diagnostic = Diagnostic::error(
                        messages::TAG_REQUIREMENT_FALSE_CODE,
                        messages::TAG_REQUIREMENT_FALSE,
                        span,
                    )
                    .with_arg("callable", summary.name.clone())
                    .with_arg("argument", argument)
                    .with_arg("tag", requirement.text.clone());
                    if let Some(place) = self.operand_place(operand) {
                        diagnostic.provenance =
                            Some(self.provenance(state, place, &requirement.formula));
                        diagnostic = self.explain(diagnostic, state, place, &requirement.formula);
                    } else {
                        diagnostic =
                            diagnostic.with_note(messages::TAG_HELP_REPAIR, BTreeMap::new());
                    }
                    diagnostics.push(diagnostic);
                }
                Verdict::Unknown => {
                    let mut diagnostic = Diagnostic::error(
                        messages::TAG_REQUIREMENT_UNKNOWN_CODE,
                        messages::TAG_REQUIREMENT_UNKNOWN,
                        span,
                    )
                    .with_arg("callable", summary.name.clone())
                    .with_arg("argument", argument)
                    .with_arg("tag", requirement.text.clone());
                    if let Some(place) = self.operand_place(operand) {
                        diagnostic.provenance =
                            Some(self.provenance(state, place, &requirement.formula));
                        diagnostic = self.explain(diagnostic, state, place, &requirement.formula);
                    } else {
                        diagnostic =
                            diagnostic.with_note(messages::TAG_HELP_REPAIR, BTreeMap::new());
                    }
                    diagnostics.push(diagnostic);
                }
            }
        }

        for (position, param) in summary.params.iter().enumerate() {
            if param.mode != ParamMode::RefMut {
                continue;
            }
            let Some(operand) = args.get(position) else {
                continue;
            };
            let Some(target) = self.effect_target(state, operand) else {
                continue;
            };
            if !target.projections.is_empty() {
                continue;
            }
            let Some(slot) = state.locals.get_mut(target.local) else {
                continue;
            };
            let before = slot.clone();
            let mut preserves_ok = Vec::new();
            for item in &summary.contract {
                if item.target == position && item.modifier == ClauseModifier::Preserves {
                    preserves_ok.push(slot.verdict(&item.tag.formula, self.index) == Verdict::True);
                }
            }
            slot.apply_mut_default(self.index);
            let mut preserves_cursor = 0;
            for item in &summary.contract {
                if item.target != position {
                    continue;
                }
                match item.modifier {
                    ClauseModifier::Ensures => {
                        slot.apply_ensures(&item.tag.formula, self.index);
                    }
                    ClauseModifier::Break => {
                        let negated = !item.tag.formula.clone();
                        if negated.literal_conjuncts().is_some() {
                            slot.apply_literals(&negated, self.index);
                        } else {
                            slot.add_fact(negated);
                        }
                    }
                    ClauseModifier::Preserves => {
                        let ok = preserves_ok.get(preserves_cursor).copied().unwrap_or(false);
                        preserves_cursor += 1;
                        if ok {
                            slot.add_fact(item.tag.formula.clone());
                            slot.apply_literals(&item.tag.formula, self.index);
                        }
                    }
                }
            }
            let target_local = target.local;
            self.note_invalidations(state, target_local, &before, Cause::Invalidated { span });
        }

        let mut dest_state = TagState::fresh(self.index);
        dest_state.join_taints(&self.join_operand_states(state, args), self.index);
        if extern_like && summary.ret.is_none() {
            // §6.4: an undeclared extern return is `α = ?, τ = +, H = ∅`.
            dest_state.set_all_taints(self.index, true);
        }
        if let Some(ret) = &summary.ret {
            dest_state.add_fact(ret.formula.clone());
            dest_state.apply_literals(&ret.formula, self.index);
            // Literals from the return guarantee override joined taints.
            dest_state.apply_literals(&ret.formula, self.index);
        }
        self.write_dest(state, dest, dest_state);
        if dest.projections.is_empty() {
            let cause = Cause::UnknownCall {
                span,
                callee: summary.name.clone(),
            };
            self.record_unknown_causes(state, dest.local, cause, None);
        }
    }

    fn known_method_call(
        &self,
        state: &mut StateMap,
        kind: KnownMethod,
        args: &[Operand],
        dest: &Place,
        span: Span,
    ) {
        match kind {
            KnownMethod::EnsuresAscending => {
                if let Some(receiver) = args.first()
                    && let Some(target) = self.effect_target(state, receiver)
                    && target.projections.is_empty()
                    && let Some(slot) = state.locals.get_mut(target.local)
                {
                    let before = slot.clone();
                    slot.apply_mut_default(self.index);
                    slot.apply_ensures(&Formula::atom("ascending"), self.index);
                    let target_local = target.local;
                    self.note_invalidations(
                        state,
                        target_local,
                        &before,
                        Cause::Invalidated { span },
                    );
                }
                let mut dest_state = TagState::fresh(self.index);
                dest_state.join_taints(&self.join_operand_states(state, args), self.index);
                self.write_dest(state, dest, dest_state);
            }
            KnownMethod::MutateJoinTaints => {
                let source = self.join_operand_states(state, args);
                if let Some(receiver) = args.first()
                    && let Some(target) = self.effect_target(state, receiver)
                    && target.projections.is_empty()
                    && let Some(slot) = state.locals.get_mut(target.local)
                {
                    let before = slot.clone();
                    slot.apply_write(&source, self.index);
                    let target_local = target.local;
                    self.note_invalidations(
                        state,
                        target_local,
                        &before,
                        Cause::Invalidated { span },
                    );
                }
                let mut dest_state = TagState::fresh(self.index);
                dest_state.join_taints(&source, self.index);
                self.write_dest(state, dest, dest_state);
            }
            KnownMethod::DerivedRead => {
                // §8: length-like queries return clean derived values.
                self.write_dest(state, dest, TagState::fresh(self.index));
            }
            KnownMethod::DeepCopy => {
                let copied = args
                    .first()
                    .and_then(|arg| self.operand_state(state, arg))
                    .map(|source| source.deep_copy(self.index))
                    .unwrap_or_else(|| TagState::fresh(self.index));
                self.write_dest(state, dest, copied);
                if dest.projections.is_empty() {
                    let source_local = args
                        .first()
                        .and_then(|arg| self.operand_place(arg))
                        .and_then(|place| self.resolved_local(place));
                    self.record_unknown_causes(
                        state,
                        dest.local,
                        Cause::Invalidated { span },
                        source_local,
                    );
                }
            }
        }
    }

    fn known_function_call(
        &self,
        state: &mut StateMap,
        kind: KnownFunction,
        path: &str,
        args: &[Operand],
        dest: &Place,
        span: Span,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        match kind {
            KnownFunction::EmptySequence => {
                let mut seed = TagState::fresh(self.index);
                seed.force_atom(self.index, "ascending", Truth::Yes);
                seed.force_atom(self.index, "descending", Truth::Yes);
                self.write_dest(state, dest, seed);
            }
            KnownFunction::CleanString => {
                self.write_dest(state, dest, TagState::fresh(self.index));
            }
            KnownFunction::StringFrom => {
                let copied = args
                    .first()
                    .and_then(|arg| self.operand_state(state, arg))
                    .map(|source| source.deep_copy(self.index))
                    .unwrap_or_else(|| TagState::fresh(self.index));
                self.write_dest(state, dest, copied);
                if dest.projections.is_empty() {
                    let source_local = args
                        .first()
                        .and_then(|arg| self.operand_place(arg))
                        .and_then(|place| self.resolved_local(place));
                    self.record_unknown_causes(
                        state,
                        dest.local,
                        Cause::Invalidated { span },
                        source_local,
                    );
                }
            }
            KnownFunction::EnumConstruct => {
                let mut dest_state = TagState::fresh(self.index);
                dest_state.join_taints(&self.join_operand_states(state, args), self.index);
                self.write_dest(state, dest, dest_state);
            }
            KnownFunction::UnitLike => {
                self.write_dest(state, dest, TagState::fresh(self.index));
            }
            KnownFunction::MemTake => {
                let moved = args
                    .first()
                    .and_then(|arg| self.operand_state(state, arg))
                    .map(|source| source.moved())
                    .unwrap_or_else(|| TagState::fresh(self.index));
                if let Some(arg) = args.first()
                    && let Some(target) = self.effect_target(state, arg)
                    && target.projections.is_empty()
                    && let Some(slot) = state.locals.get_mut(target.local)
                {
                    *slot = TagState::fresh(self.index);
                }
                self.write_dest(state, dest, moved);
                if dest.projections.is_empty() {
                    let cause = Cause::UnknownCall {
                        span,
                        callee: path.to_owned(),
                    };
                    self.record_unknown_causes(state, dest.local, cause, None);
                }
            }
            KnownFunction::MemReplace => {
                let moved = args
                    .first()
                    .and_then(|arg| self.operand_state(state, arg))
                    .map(|source| source.moved())
                    .unwrap_or_else(|| TagState::fresh(self.index));
                let replacement = args
                    .get(1)
                    .and_then(|arg| self.operand_state(state, arg))
                    .unwrap_or_else(|| TagState::fresh(self.index));
                if let Some(arg) = args.first()
                    && let Some(target) = self.effect_target(state, arg)
                    && target.projections.is_empty()
                    && let Some(slot) = state.locals.get_mut(target.local)
                {
                    *slot = replacement;
                }
                self.write_dest(state, dest, moved);
                if dest.projections.is_empty() {
                    let cause = Cause::UnknownCall {
                        span,
                        callee: path.to_owned(),
                    };
                    self.record_unknown_causes(state, dest.local, cause, None);
                }
            }
            KnownFunction::ImplicitSortedRequirement => {
                let sorted = Formula::atom("ascending").or(Formula::atom("descending"));
                if let Some(operand) = args.first() {
                    let verdict = self
                        .operand_state(state, operand)
                        .map_or(Verdict::Unknown, |target| {
                            target.verdict(&sorted, self.index)
                        });
                    let argument = self.argument_name(operand, 0);
                    if verdict != Verdict::True {
                        let (code, message) = if verdict == Verdict::False {
                            (
                                messages::TAG_REQUIREMENT_FALSE_CODE,
                                messages::TAG_REQUIREMENT_FALSE,
                            )
                        } else {
                            (
                                messages::TAG_REQUIREMENT_UNKNOWN_CODE,
                                messages::TAG_REQUIREMENT_UNKNOWN,
                            )
                        };
                        let mut diagnostic = Diagnostic::error(code, message, span)
                            .with_arg("callable", path.to_owned())
                            .with_arg("argument", argument)
                            .with_arg("tag", "sorted".to_owned());
                        if let Some(place) = self.operand_place(operand) {
                            diagnostic.provenance = Some(self.provenance(state, place, &sorted));
                            diagnostic = self.explain(diagnostic, state, place, &sorted);
                        } else {
                            diagnostic =
                                diagnostic.with_note(messages::TAG_HELP_REPAIR, BTreeMap::new());
                        }
                        diagnostics.push(diagnostic);
                    }
                }
                let mut dest_state = TagState::fresh(self.index);
                dest_state.join_taints(&self.join_operand_states(state, args), self.index);
                self.write_dest(state, dest, dest_state);
            }
        }
    }

    fn fallback_call(
        &self,
        state: &mut StateMap,
        args: &[Operand],
        dest: &Place,
        span: Span,
        callee: &str,
    ) {
        for arg in args {
            let operand = match arg {
                Operand::Copy(place) | Operand::Move(place) if place.projections.is_empty() => {
                    place
                }
                _ => continue,
            };
            if let Some((target, Mutability::Mutable)) = self.ref_targets.get(&operand.local)
                && target.projections.is_empty()
            {
                let before = state.locals.get(target.local).cloned();
                if let Some(slot) = state.locals.get_mut(target.local) {
                    slot.apply_mut_default(self.index);
                }
                if let Some(before) = before {
                    self.note_invalidations(
                        state,
                        target.local,
                        &before,
                        Cause::Invalidated { span },
                    );
                }
            }
        }
        let mut dest_state = TagState::fresh(self.index);
        dest_state.join_taints(&self.join_operand_states(state, args), self.index);
        self.write_dest(state, dest, dest_state);
        if dest.projections.is_empty() {
            let cause = Cause::UnknownCall {
                span,
                callee: callee.to_owned(),
            };
            self.record_unknown_causes(state, dest.local, cause, None);
        }
    }

    fn write_dest(&self, state: &mut StateMap, dest: &Place, value: TagState) {
        if dest.projections.is_empty() {
            if let Some(slot) = state.locals.get_mut(dest.local) {
                *slot = value;
            }
        } else if let Some(slot) = state.locals.get_mut(dest.local) {
            slot.apply_write(&value, self.index);
        }
    }

    /// Resolves the place a call may mutate through an argument.
    fn effect_target(&self, _state: &StateMap, operand: &Operand) -> Option<Place> {
        let (Operand::Copy(place) | Operand::Move(place)) = operand else {
            return None;
        };
        if place.projections.is_empty() {
            if let Some((target, _)) = self.ref_targets.get(&place.local) {
                return Some(target.clone());
            }
            return Some(place.clone());
        }
        if matches!(place.projections.as_slice(), [Projection::Deref]) {
            if let Some((target, _)) = self.ref_targets.get(&place.local) {
                return Some(target.clone());
            }
            return Some(place.clone());
        }
        None
    }

    // ----- return obligations ----------------------------------------------

    fn check_return_obligations(
        &self,
        state: &StateMap,
        span: Span,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let Some(summary) = self.summaries.get(self.body.hir) else {
            return;
        };
        if summary.trusted {
            return;
        }
        if let Some(ret) = &summary.ret {
            let return_state = &state.locals[self.body.return_local];
            if return_state.verdict(&ret.formula, self.index) != Verdict::True {
                let place = Place {
                    local: self.body.return_local,
                    projections: Vec::new(),
                };
                let mut diagnostic = Diagnostic::error(
                    messages::TAG_GUARANTEE_CODE,
                    messages::TAG_GUARANTEE_UNPROVEN,
                    span,
                )
                .with_arg("tag", ret.text.clone());
                diagnostic.provenance = Some(self.provenance(state, &place, &ret.formula));
                diagnostics.push(self.explain(diagnostic, state, &place, &ret.formula));
            }
        }
        for item in &summary.contract {
            let local = item.target + 1;
            if local >= state.locals.len() {
                continue;
            }
            let parameter = self.local_display(local);
            let target = &state.locals[local];
            let place = Place {
                local,
                projections: Vec::new(),
            };
            match item.modifier {
                ClauseModifier::Ensures => {
                    if target.verdict(&item.tag.formula, self.index) != Verdict::True {
                        let mut diagnostic = Diagnostic::error(
                            messages::TAG_CONTRACT_CODE,
                            messages::TAG_ENSURES_UNPROVEN,
                            span,
                        )
                        .with_arg("parameter", parameter)
                        .with_arg("tag", item.tag.text.clone());
                        diagnostic.provenance =
                            Some(self.provenance(state, &place, &item.tag.formula));
                        diagnostics.push(self.explain(
                            diagnostic,
                            state,
                            &place,
                            &item.tag.formula,
                        ));
                    }
                }
                ClauseModifier::Preserves => {
                    if target.verdict(&item.tag.formula, self.index) != Verdict::True {
                        let mut diagnostic = Diagnostic::error(
                            messages::TAG_CONTRACT_CODE,
                            messages::TAG_PRESERVES_UNPROVEN,
                            span,
                        )
                        .with_arg("parameter", parameter)
                        .with_arg("tag", item.tag.text.clone());
                        diagnostic.provenance =
                            Some(self.provenance(state, &place, &item.tag.formula));
                        diagnostics.push(self.explain(
                            diagnostic,
                            state,
                            &place,
                            &item.tag.formula,
                        ));
                    }
                }
                ClauseModifier::Break => {
                    let negated = !item.tag.formula.clone();
                    if target.verdict(&negated, self.index) != Verdict::True {
                        let mut diagnostic = Diagnostic::error(
                            messages::TAG_GUARANTEE_CODE,
                            messages::TAG_BREAK_UNPROVEN,
                            span,
                        )
                        .with_arg("parameter", parameter)
                        .with_arg("tag", item.tag.text.clone());
                        diagnostic.provenance = Some(self.provenance(state, &place, &negated));
                        diagnostics.push(self.explain(diagnostic, state, &place, &negated));
                    }
                }
            }
        }
    }

    // ----- naming -----------------------------------------------------------

    fn local_display(&self, local: Local) -> String {
        self.body
            .locals
            .get(local)
            .and_then(|decl| decl.name.clone())
            .unwrap_or_else(|| format!("_{local}"))
    }

    fn place_name(&self, place: &Place) -> String {
        let mut name = self.local_display(place.local);
        for projection in &place.projections {
            match projection {
                Projection::Field(field) => {
                    name.push('.');
                    name.push_str(field);
                }
                Projection::TupleField(index) => {
                    name.push('.');
                    name.push_str(&index.to_string());
                }
                Projection::Index(_) => name.push_str("[_]"),
                Projection::Deref => name = format!("(*{name})"),
                Projection::Downcast(_) => {}
            }
        }
        name
    }

    fn argument_name(&self, operand: &Operand, position: usize) -> String {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                if place.projections.is_empty()
                    && let Some((target, _)) = self.ref_targets.get(&place.local)
                {
                    return self.place_name(target);
                }
                self.place_name(place)
            }
            Operand::Constant(_) | Operand::FnRef(_) => format!("arg{position}"),
        }
    }
}

/// Known standard methods from the §8 whitelist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KnownMethod {
    /// `sort` and `sort_unstable` establish `ascending`.
    EnsuresAscending,
    /// Container and string mutators invalidate fragile atoms and join taints.
    MutateJoinTaints,
    /// Length-like queries return derived clean values.
    DerivedRead,
    /// Explicit `clone` deep-copies.
    DeepCopy,
}

fn known_method(name: &str) -> Option<KnownMethod> {
    match name {
        "sort" | "sort_unstable" => Some(KnownMethod::EnsuresAscending),
        "sort_by" | "sort_by_key" | "swap" | "reverse" | "push" | "pop" | "insert" | "remove"
        | "retain" | "truncate" | "clear" | "push_str" | "insert_str" => {
            Some(KnownMethod::MutateJoinTaints)
        }
        "len" | "is_empty" | "capacity" => Some(KnownMethod::DerivedRead),
        "clone" => Some(KnownMethod::DeepCopy),
        _ => None,
    }
}

/// Known standard functions from the §8 whitelist and the implicit test
/// harness contract of `binary_search`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KnownFunction {
    /// `Vec::new` and friends: an empty sequence.
    EmptySequence,
    /// `String::new` and friends: a clean string.
    CleanString,
    /// `String::from` copies the source state.
    StringFrom,
    /// `Some`, `Ok`, `Err`: taints join the payloads.
    EnumConstruct,
    /// `None`: a plain value.
    UnitLike,
    /// `std::mem::take`.
    MemTake,
    /// `std::mem::replace`.
    MemReplace,
    /// External `binary_search` requires a sorted argument.
    ImplicitSortedRequirement,
}

fn known_function(path: &str) -> Option<KnownFunction> {
    let last = path.rsplit("::").next().unwrap_or(path);
    match path {
        "Vec::new" | "Vec::with_capacity" => Some(KnownFunction::EmptySequence),
        "String::new" => Some(KnownFunction::CleanString),
        "String::from" => Some(KnownFunction::StringFrom),
        "Some" | "Ok" | "Err" => Some(KnownFunction::EnumConstruct),
        "None" => Some(KnownFunction::UnitLike),
        _ => match last {
            "take" if path.contains("mem::") || path == "take" => Some(KnownFunction::MemTake),
            "replace" if path.contains("mem::") || path == "replace" => {
                Some(KnownFunction::MemReplace)
            }
            "binary_search" => Some(KnownFunction::ImplicitSortedRequirement),
            "new" if path.starts_with("Vec::") => Some(KnownFunction::EmptySequence),
            _ => None,
        },
    }
}
