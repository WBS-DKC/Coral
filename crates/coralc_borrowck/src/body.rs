//! Per-body ownership and borrow analysis over lowered MIR.
//!
//! Three flow-sensitive analyses run on each body: backward local liveness
//! (needed to decide when a loan is still live), a forward maybe-moved map over
//! place paths (use-after-move), and a forward origin map that tracks which
//! body locals a returned reference may point into. A loan stays live at a
//! program point while the local carrying the reference is live there, which
//! gives non-lexical behavior without a full region solver.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use coralc_diag::diagnostic::DiagnosticArg;
use coralc_diag::{Diagnostic, messages};
use coralc_mir::{
    BlockId, Body, Callee, Local, Operand, Place, Projection, Rvalue, StatementKind, Storage,
    TerminatorKind,
};
use coralc_span::Span;
use coralc_typeck::{CallableKind, CheckOutput, GenericArgTy, ParamSig, Ty};

/// Standard-library method names with an exclusive receiver. The type checker
/// leaves built-in method signatures unresolved, so this table supplies the
/// receiver borrow kind until trait-based resolution lands.
const MUTABLE_METHODS: &[&str] = &[
    "append",
    "as_mut",
    "clear",
    "copy_from_slice",
    "copy_within",
    "drain",
    "extend",
    "fill",
    "first_mut",
    "get_mut",
    "insert",
    "iter_mut",
    "last_mut",
    "pop",
    "push",
    "push_str",
    "remove",
    "reserve",
    "resize",
    "retain",
    "reverse",
    "rotate_left",
    "rotate_right",
    "sort",
    "sort_by",
    "sort_by_key",
    "swap",
    "truncate",
];

/// Checks one lowered body.
#[must_use]
pub fn check_body(body: &Body, checked: &CheckOutput) -> Vec<Diagnostic> {
    let mut checker = Checker {
        body,
        checked,
        successors: successors(body),
        live_before: Vec::new(),
        reach: Vec::new(),
        body_locals: body
            .locals
            .iter()
            .enumerate()
            .filter(|(_, local)| local.storage == Storage::Local)
            .map(|(index, _)| index)
            .collect(),
        loans: Vec::new(),
        accesses: Vec::new(),
        ref_targets: BTreeMap::new(),
        diagnostics: Vec::new(),
    };
    checker.compute_liveness();
    checker.compute_reachability();
    checker.collect_ref_targets();
    checker.collect_loans();
    checker.propagate_carriers();
    checker.analyze_moves();
    checker.analyze_taint();
    checker.check_conflicts();
    checker.diagnostics
}

/// One projection step that survives path addressing.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum PathKey {
    Field(String),
    TupleField(u32),
    Index,
    Downcast(u32),
}

/// How a place is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccessKind {
    Read,
    Write,
    SharedBorrow,
    MutableBorrow,
    Move,
}

impl AccessKind {
    fn label(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::SharedBorrow => "shared borrow",
            Self::MutableBorrow => "mutable borrow",
            Self::Move => "move",
        }
    }

    /// Returns whether this access conflicts with a loan of the given kind.
    fn conflicts_with(self, loan_mutable: bool) -> bool {
        match self {
            Self::Read | Self::SharedBorrow => loan_mutable,
            Self::Write | Self::MutableBorrow | Self::Move => true,
        }
    }
}

/// One active borrow: the borrowed path, where it was created, and the locals
/// that may still carry the reference.
struct Loan {
    owner: Local,
    path: Vec<PathKey>,
    mutable: bool,
    block: BlockId,
    statement: usize,
    span: Span,
    carriers: BTreeSet<Local>,
}

/// One recorded access used for conflict checking.
struct Access {
    owner: Local,
    path: Vec<PathKey>,
    kind: AccessKind,
    block: BlockId,
    statement: usize,
    span: Span,
    /// Reference local the access travelled through, if it went through a
    /// `Deref` projection. Accesses flowing through a loan's own carrier never
    /// conflict with that loan.
    via: Option<Local>,
}

/// Maybe-moved places; each moved path remembers where the move happened.
type MovedState = BTreeMap<Local, BTreeMap<Vec<PathKey>, Span>>;

/// Which body locals a reference-carrying local may point into.
type TaintState = BTreeMap<Local, BTreeSet<Local>>;

struct Checker<'a> {
    body: &'a Body,
    checked: &'a CheckOutput,
    successors: Vec<Vec<BlockId>>,
    live_before: Vec<Vec<BTreeSet<Local>>>,
    reach: Vec<BTreeSet<BlockId>>,
    body_locals: BTreeSet<Local>,
    loans: Vec<Loan>,
    accesses: Vec<Access>,
    ref_targets: BTreeMap<Local, (Local, Vec<PathKey>)>,
    diagnostics: Vec<Diagnostic>,
}

fn successors(body: &Body) -> Vec<Vec<BlockId>> {
    body.blocks
        .iter()
        .map(|block| match &block.terminator {
            Some(terminator) => match &terminator.kind {
                TerminatorKind::Goto(target) => vec![*target],
                TerminatorKind::SwitchInt {
                    targets, otherwise, ..
                } => {
                    let mut out: Vec<BlockId> = targets.iter().map(|(_, target)| *target).collect();
                    out.push(*otherwise);
                    out
                }
                TerminatorKind::Call { target, unwind, .. } => {
                    let mut out = vec![*target];
                    out.extend(unwind);
                    out
                }
                TerminatorKind::Drop { target, .. } => vec![*target],
                TerminatorKind::Return | TerminatorKind::Unreachable => Vec::new(),
            },
            None => Vec::new(),
        })
        .collect()
}

fn path_keys(place: &Place) -> Option<Vec<PathKey>> {
    let mut keys = Vec::new();
    for projection in &place.projections {
        match projection {
            Projection::Field(name) => keys.push(PathKey::Field(name.clone())),
            Projection::TupleField(index) => keys.push(PathKey::TupleField(*index)),
            Projection::Index(_) => keys.push(PathKey::Index),
            Projection::Downcast(variant) => keys.push(PathKey::Downcast(*variant)),
            Projection::Deref => return None,
        }
    }
    Some(keys)
}

fn operand_uses(operand: &Operand, out: &mut BTreeSet<Local>) {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => {
            out.insert(place.local);
            place_uses(place, out);
        }
        Operand::Constant(_) | Operand::FnRef(_) => {}
    }
}

fn place_uses(place: &Place, out: &mut BTreeSet<Local>) {
    for projection in &place.projections {
        if let Projection::Index(operand) = projection {
            operand_uses(operand, out);
        }
    }
}

fn rvalue_uses(rvalue: &Rvalue, out: &mut BTreeSet<Local>) {
    match rvalue {
        Rvalue::Use(operand)
        | Rvalue::Cast(operand, _)
        | Rvalue::Repeat(operand, _)
        | Rvalue::UnaryOp(_, operand) => operand_uses(operand, out),
        Rvalue::BinaryOp(_, left, right) => {
            operand_uses(left, out);
            operand_uses(right, out);
        }
        Rvalue::Ref(place, _)
        | Rvalue::Copy(place)
        | Rvalue::Move(place)
        | Rvalue::Len(place)
        | Rvalue::Discriminant(place) => {
            out.insert(place.local);
            place_uses(place, out);
        }
        Rvalue::Aggregate(_, operands) | Rvalue::TensorOp(_, operands) => {
            for operand in operands {
                operand_uses(operand, out);
            }
        }
        Rvalue::DropFlag(_) => {}
    }
}

impl Checker<'_> {
    fn local_name(&self, local: Local) -> String {
        self.body.locals[local]
            .name
            .clone()
            .unwrap_or_else(|| format!("_{local}"))
    }

    fn compute_liveness(&mut self) {
        self.live_before = self
            .body
            .blocks
            .iter()
            .map(|block| vec![BTreeSet::new(); block.statements.len() + 1])
            .collect();
        loop {
            let mut changed = false;
            for index in (0..self.body.blocks.len()).rev() {
                let block = &self.body.blocks[index];
                let mut live: BTreeSet<Local> = BTreeSet::new();
                for successor in &self.successors[index] {
                    live.extend(self.live_before[*successor][0].iter().copied());
                }
                if let Some(terminator) = &block.terminator {
                    match &terminator.kind {
                        TerminatorKind::SwitchInt { operand, .. } => {
                            operand_uses(operand, &mut live)
                        }
                        TerminatorKind::Call { args, dest, .. } => {
                            for arg in args {
                                operand_uses(arg, &mut live);
                            }
                            place_uses(dest, &mut live);
                        }
                        TerminatorKind::Drop { place, .. } => {
                            live.insert(place.local);
                            place_uses(place, &mut live);
                        }
                        TerminatorKind::Goto(_)
                        | TerminatorKind::Return
                        | TerminatorKind::Unreachable => {}
                    }
                }
                let end = block.statements.len();
                if self.live_before[index][end] != live {
                    self.live_before[index][end] = live.clone();
                    changed = true;
                }
                for statement_index in (0..block.statements.len()).rev() {
                    let statement = &block.statements[statement_index];
                    let mut next = live.clone();
                    if let StatementKind::Assign(place, _) = &statement.kind {
                        if place
                            .projections
                            .iter()
                            .any(|projection| matches!(projection, Projection::Deref))
                        {
                            // A write through `*p` reads the pointer local.
                            next.insert(place.local);
                        } else {
                            next.remove(&place.local);
                        }
                    }
                    match &statement.kind {
                        StatementKind::Assign(place, rvalue) => {
                            rvalue_uses(rvalue, &mut next);
                            place_uses(place, &mut next);
                        }
                        StatementKind::StorageLive(_)
                        | StatementKind::StorageDead(_)
                        | StatementKind::SetDropFlag(_, _)
                        | StatementKind::Await(_)
                        | StatementKind::TagCheck { .. }
                        | StatementKind::Trust { .. }
                        | StatementKind::Nop => {}
                    }
                    if self.live_before[index][statement_index] != next {
                        self.live_before[index][statement_index] = next.clone();
                        changed = true;
                    }
                    live = next;
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn compute_reachability(&mut self) {
        let count = self.body.blocks.len();
        self.reach = (0..count)
            .map(|start| {
                let mut seen = BTreeSet::new();
                let mut stack = vec![start];
                while let Some(block) = stack.pop() {
                    if !seen.insert(block) {
                        continue;
                    }
                    stack.extend(self.successors[block].iter().copied());
                }
                seen
            })
            .collect();
    }

    /// Maps each local that carries a reference to the resolution of the place
    /// it was created from. Entries are resolved to a fixed point so chains
    /// such as `let q = &mut *p;` resolve through to the original owner.
    fn collect_ref_targets(&mut self) {
        let body = self.body;
        loop {
            let mut changed = false;
            for block in &body.blocks {
                for statement in &block.statements {
                    let StatementKind::Assign(dest, Rvalue::Ref(place, _)) = &statement.kind else {
                        continue;
                    };
                    if !dest.projections.is_empty() || self.ref_targets.contains_key(&dest.local) {
                        continue;
                    }
                    if let Some(resolved) = self.resolve_place(place) {
                        self.ref_targets.insert(dest.local, resolved);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// Resolves a place through reference-carrying locals, returning the
    /// backing local and path. Returns `None` when the place passes through a
    /// reference whose target is unknown (e.g. a function parameter).
    fn resolve_place(&self, place: &Place) -> Option<(Local, Vec<PathKey>)> {
        let mut local = place.local;
        let mut keys = Vec::new();
        for projection in &place.projections {
            match projection {
                Projection::Field(name) => keys.push(PathKey::Field(name.clone())),
                Projection::TupleField(index) => keys.push(PathKey::TupleField(*index)),
                Projection::Index(_) => keys.push(PathKey::Index),
                Projection::Downcast(variant) => keys.push(PathKey::Downcast(*variant)),
                Projection::Deref => {
                    let (target, target_keys) = self.ref_targets.get(&local)?;
                    local = *target;
                    keys = target_keys.clone();
                }
            }
        }
        Some((local, keys))
    }

    fn collect_loans(&mut self) {
        for (block_index, block) in self.body.blocks.iter().enumerate() {
            for (statement_index, statement) in block.statements.iter().enumerate() {
                let StatementKind::Assign(dest, Rvalue::Ref(place, mutability)) = &statement.kind
                else {
                    continue;
                };
                if !dest.projections.is_empty() {
                    continue;
                }
                let Some((owner, path)) = self.resolve_place(place) else {
                    continue;
                };
                let mut carriers = BTreeSet::new();
                carriers.insert(dest.local);
                self.loans.push(Loan {
                    owner,
                    path,
                    mutable: matches!(mutability, coralc_mir::Mutability::Mutable),
                    block: block_index,
                    statement: statement_index,
                    span: statement.span,
                    carriers,
                });
            }
        }
    }

    fn propagate_carriers(&mut self) {
        loop {
            let mut changed = false;
            for (block_index, block) in self.body.blocks.iter().enumerate() {
                for (statement_index, statement) in block.statements.iter().enumerate() {
                    let StatementKind::Assign(dest, rvalue) = &statement.kind else {
                        continue;
                    };
                    if !dest.projections.is_empty() {
                        continue;
                    }
                    let mut reads = BTreeSet::new();
                    rvalue_carried_locals(rvalue, &mut reads);
                    changed |= self.spread_carriers(
                        dest.local,
                        &reads,
                        Some((block_index, statement_index)),
                    );
                }
                if let Some(terminator) = &block.terminator
                    && let TerminatorKind::Call { args, dest, .. } = &terminator.kind
                    && dest.projections.is_empty()
                {
                    let mut reads = BTreeSet::new();
                    for arg in args {
                        if let Operand::Copy(place) | Operand::Move(place) = arg {
                            reads.insert(place.local);
                        }
                    }
                    changed |= self.spread_carriers(dest.local, &reads, None);
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// Adds `dest` to the carriers of every loan that may alias a read local,
    /// skipping the loan introduced at `skip`. Returns whether anything grew.
    fn spread_carriers(
        &mut self,
        dest: Local,
        reads: &BTreeSet<Local>,
        skip: Option<(usize, usize)>,
    ) -> bool {
        let mut changed = false;
        for loan in &mut self.loans {
            if Some((loan.block, loan.statement)) == skip {
                continue;
            }
            if reads.iter().any(|local| loan.carriers.contains(local))
                && !loan.carriers.contains(&dest)
            {
                loan.carriers.insert(dest);
                changed = true;
            }
        }
        changed
    }

    fn analyze_moves(&mut self) {
        let count = self.body.blocks.len();
        let mut state_in: Vec<Option<MovedState>> = vec![None; count];
        state_in[0] = Some(MovedState::new());
        let mut queue = VecDeque::from([0]);
        while let Some(block_index) = queue.pop_front() {
            let Some(entry) = state_in[block_index].clone() else {
                continue;
            };
            let mut state = entry;
            self.walk_moves(block_index, &mut state, false);
            for successor in self.successors[block_index].clone() {
                let merged = match &state_in[successor] {
                    None => Some(state.clone()),
                    Some(existing) => {
                        let mut merged = existing.clone();
                        if merge_moved(&mut merged, &state) {
                            Some(merged)
                        } else {
                            None
                        }
                    }
                };
                if let Some(merged) = merged {
                    state_in[successor] = Some(merged);
                    queue.push_back(successor);
                }
            }
        }
        for (block_index, entry) in state_in.iter().enumerate() {
            let Some(entry) = entry else {
                continue;
            };
            let mut state = entry.clone();
            self.walk_moves(block_index, &mut state, true);
        }
    }

    fn walk_moves(&mut self, block_index: BlockId, state: &mut MovedState, emit: bool) {
        let body = self.body;
        let block = &body.blocks[block_index];
        for (statement_index, statement) in block.statements.iter().enumerate() {
            let StatementKind::Assign(place, rvalue) = &statement.kind else {
                continue;
            };
            let span = statement.span;
            match rvalue {
                Rvalue::Use(operand)
                | Rvalue::Cast(operand, _)
                | Rvalue::Repeat(operand, _)
                | Rvalue::UnaryOp(_, operand) => {
                    self.use_operand(state, operand, span, block_index, statement_index, emit);
                }
                Rvalue::BinaryOp(_, left, right) => {
                    self.use_operand(state, left, span, block_index, statement_index, emit);
                    self.use_operand(state, right, span, block_index, statement_index, emit);
                }
                Rvalue::Ref(target, mutability) => {
                    let kind = match mutability {
                        coralc_mir::Mutability::Shared => AccessKind::SharedBorrow,
                        coralc_mir::Mutability::Mutable => AccessKind::MutableBorrow,
                    };
                    self.touch(
                        state,
                        target,
                        kind,
                        span,
                        block_index,
                        statement_index,
                        emit,
                    );
                }
                Rvalue::Copy(target) => {
                    self.touch(
                        state,
                        target,
                        AccessKind::Read,
                        span,
                        block_index,
                        statement_index,
                        emit,
                    );
                }
                Rvalue::Move(target) => {
                    self.touch(
                        state,
                        target,
                        AccessKind::Move,
                        span,
                        block_index,
                        statement_index,
                        emit,
                    );
                }
                Rvalue::Len(target) | Rvalue::Discriminant(target) => {
                    self.touch(
                        state,
                        target,
                        AccessKind::Read,
                        span,
                        block_index,
                        statement_index,
                        emit,
                    );
                }
                Rvalue::Aggregate(_, operands) | Rvalue::TensorOp(_, operands) => {
                    for operand in operands {
                        self.use_operand(state, operand, span, block_index, statement_index, emit);
                    }
                }
                Rvalue::DropFlag(_) => {}
            }
            self.touch(
                state,
                place,
                AccessKind::Write,
                span,
                block_index,
                statement_index,
                emit,
            );
        }
        let statement_index = block.statements.len();
        let Some(terminator) = &block.terminator else {
            return;
        };
        let span = terminator.span;
        match &terminator.kind {
            TerminatorKind::SwitchInt { operand, .. } => {
                self.use_operand(state, operand, span, block_index, statement_index, emit);
            }
            TerminatorKind::Call {
                callee, args, dest, ..
            } => {
                for (argument, operand) in args.iter().enumerate() {
                    let kind = if argument == 0 {
                        match callee {
                            Callee::Method(name) => self.receiver_kind(name),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    match (kind, operand) {
                        (Some(kind), Operand::Copy(place) | Operand::Move(place)) => {
                            self.touch(state, place, kind, span, block_index, statement_index, emit)
                        }
                        _ => {
                            self.use_operand(
                                state,
                                operand,
                                span,
                                block_index,
                                statement_index,
                                emit,
                            );
                        }
                    }
                }
                self.touch(
                    state,
                    dest,
                    AccessKind::Write,
                    span,
                    block_index,
                    statement_index,
                    emit,
                );
            }
            TerminatorKind::Drop { place, .. } => {
                self.touch_drop(state, place, span, block_index, statement_index, emit);
            }
            TerminatorKind::Goto(_) | TerminatorKind::Return | TerminatorKind::Unreachable => {}
        }
    }

    /// A drop never conflicts with a prior move: dropping is flag-guarded, and
    /// a moved-out local has its flag cleared, so the drop is skipped. An
    /// already-moved place therefore stays untouched; an unmoved place is
    /// recorded as dead after the drop.
    fn touch_drop(
        &mut self,
        state: &mut MovedState,
        place: &Place,
        span: Span,
        block: BlockId,
        statement: usize,
        emit: bool,
    ) {
        let Some(path) = path_keys(place) else {
            return;
        };
        let local = place.local;
        let already_moved = state.get(&local).is_some_and(|entries| {
            entries
                .keys()
                .any(|moved| path.starts_with(moved) || moved.starts_with(&path))
        });
        if !already_moved {
            state.entry(local).or_default().insert(path.clone(), span);
        }
        if emit {
            self.accesses.push(Access {
                owner: local,
                path,
                kind: AccessKind::Move,
                block,
                statement,
                span,
                via: None,
            });
        }
    }

    fn use_operand(
        &mut self,
        state: &mut MovedState,
        operand: &Operand,
        span: Span,
        block: BlockId,
        statement: usize,
        emit: bool,
    ) {
        match operand {
            Operand::Copy(place) => {
                self.touch(state, place, AccessKind::Read, span, block, statement, emit);
            }
            Operand::Move(place) => {
                self.touch(state, place, AccessKind::Move, span, block, statement, emit);
            }
            Operand::Constant(_) | Operand::FnRef(_) => {}
        }
    }

    fn touch(
        &mut self,
        state: &mut MovedState,
        place: &Place,
        kind: AccessKind,
        span: Span,
        block: BlockId,
        statement: usize,
        emit: bool,
    ) {
        let Some((local, path)) = self.resolve_place(place) else {
            return;
        };
        let via = (local != place.local).then_some(place.local);
        let mut violation: Option<(Vec<PathKey>, Span)> = None;
        if let Some(entries) = state.get_mut(&local) {
            let mut to_remove = Vec::new();
            for (moved_path, origin) in entries.iter() {
                let moved_covers = path.starts_with(moved_path);
                let place_covers = moved_path.starts_with(&path);
                match kind {
                    AccessKind::Write => {
                        if moved_covers && moved_path.len() < path.len() {
                            violation = Some((moved_path.clone(), *origin));
                            break;
                        }
                        if moved_covers || place_covers {
                            to_remove.push(moved_path.clone());
                        }
                    }
                    AccessKind::Read
                    | AccessKind::SharedBorrow
                    | AccessKind::MutableBorrow
                    | AccessKind::Move => {
                        if moved_covers || place_covers {
                            violation = Some((moved_path.clone(), *origin));
                            break;
                        }
                    }
                }
            }
            for moved_path in to_remove {
                entries.remove(&moved_path);
            }
            if entries.is_empty() {
                state.remove(&local);
            }
        }
        if let Some((_, origin)) = &violation
            && emit
        {
            let name = self.local_name(local);
            let mut label_args = BTreeMap::new();
            label_args.insert("name".to_owned(), DiagnosticArg::from(name.clone()));
            self.diagnostics.push(
                Diagnostic::error(messages::TY_BORROW_CODE, messages::TY_USE_AFTER_MOVE, span)
                    .with_arg("name", name)
                    .with_label(*origin, messages::TY_USE_AFTER_MOVE_ORIGIN, label_args),
            );
        }
        if kind == AccessKind::Move && violation.is_none() {
            let entries = state.entry(local).or_default();
            entries.insert(path.clone(), span);
        }
        if emit {
            self.accesses.push(Access {
                owner: local,
                path,
                kind,
                block,
                statement,
                span,
                via,
            });
        }
    }

    fn receiver_kind(&self, method: &str) -> Option<AccessKind> {
        let mut fallback = None;
        for signature in &self.checked.signatures {
            if signature.kind != CallableKind::Method || signature.name != method {
                continue;
            }
            let Some(param) = signature.params.first() else {
                continue;
            };
            let ParamSig::Receiver {
                by_ref, mutable, ..
            } = &param.kind
            else {
                continue;
            };
            match (*by_ref, *mutable) {
                (true, true) => return Some(AccessKind::MutableBorrow),
                (true, false) if fallback.is_none() => {
                    fallback = Some(AccessKind::SharedBorrow);
                }
                (false, _) if fallback.is_none() => fallback = Some(AccessKind::Read),
                _ => {}
            }
        }
        if fallback.is_some() {
            return fallback;
        }
        if MUTABLE_METHODS.contains(&method) {
            Some(AccessKind::MutableBorrow)
        } else {
            Some(AccessKind::SharedBorrow)
        }
    }

    fn analyze_taint(&mut self) {
        let count = self.body.blocks.len();
        let mut state_in: Vec<Option<TaintState>> = vec![None; count];
        state_in[0] = Some(TaintState::new());
        let mut queue = VecDeque::from([0]);
        while let Some(block_index) = queue.pop_front() {
            let Some(entry) = state_in[block_index].clone() else {
                continue;
            };
            let mut state = entry;
            self.transfer_taint(block_index, &mut state);
            for successor in self.successors[block_index].clone() {
                let merged = match &state_in[successor] {
                    None => Some(state.clone()),
                    Some(existing) => {
                        let mut merged = existing.clone();
                        if merge_taint(&mut merged, &state) {
                            Some(merged)
                        } else {
                            None
                        }
                    }
                };
                if let Some(merged) = merged {
                    state_in[successor] = Some(merged);
                    queue.push_back(successor);
                }
            }
        }
        for (block_index, entry) in state_in.iter().enumerate() {
            let Some(entry) = entry else {
                continue;
            };
            let mut state = entry.clone();
            self.transfer_taint(block_index, &mut state);
            let Some(terminator) = &self.body.blocks[block_index].terminator else {
                continue;
            };
            if !matches!(terminator.kind, TerminatorKind::Return) {
                continue;
            }
            if !ty_contains_reference(&self.body.locals[self.body.return_local].ty) {
                continue;
            }
            let Some(origins) = state.get(&self.body.return_local) else {
                continue;
            };
            let escape = origins
                .iter()
                .find(|origin| self.body_locals.contains(origin));
            if let Some(origin) = escape {
                let name = self.local_name(*origin);
                let span = self.body.blocks[block_index]
                    .statements
                    .iter()
                    .rev()
                    .find_map(|statement| match &statement.kind {
                        StatementKind::Assign(place, _)
                            if place.local == self.body.return_local
                                && place.projections.is_empty() =>
                        {
                            Some(statement.span)
                        }
                        _ => None,
                    })
                    .unwrap_or(terminator.span);
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::TY_RETURN_REGION_CODE,
                        messages::TY_RETURN_LOCAL_REF,
                        span,
                    )
                    .with_arg("name", name),
                );
            }
        }
    }

    fn transfer_taint(&self, block_index: BlockId, state: &mut TaintState) {
        let block = &self.body.blocks[block_index];
        for statement in &block.statements {
            let StatementKind::Assign(place, rvalue) = &statement.kind else {
                continue;
            };
            if !place.projections.is_empty() {
                continue;
            }
            let origins = self.rvalue_origins(state, rvalue);
            if origins.is_empty() {
                state.remove(&place.local);
            } else {
                state.insert(place.local, origins);
            }
        }
        if let Some(terminator) = &block.terminator
            && let TerminatorKind::Call { args, dest, .. } = &terminator.kind
            && dest.projections.is_empty()
        {
            let mut origins = BTreeSet::new();
            for arg in args {
                if let Operand::Copy(place) | Operand::Move(place) = arg {
                    origins.extend(
                        state
                            .get(&place.local)
                            .map(|origins| origins.iter().copied())
                            .into_iter()
                            .flatten(),
                    );
                }
            }
            if origins.is_empty() {
                state.remove(&dest.local);
            } else {
                state.insert(dest.local, origins);
            }
        }
    }

    fn rvalue_origins(&self, state: &TaintState, rvalue: &Rvalue) -> BTreeSet<Local> {
        match rvalue {
            Rvalue::Use(operand)
            | Rvalue::Cast(operand, _)
            | Rvalue::Repeat(operand, _)
            | Rvalue::UnaryOp(_, operand) => operand_origins(state, operand),
            Rvalue::Ref(place, _) => {
                let dereferences = place
                    .projections
                    .iter()
                    .any(|projection| matches!(projection, Projection::Deref));
                if dereferences {
                    state.get(&place.local).cloned().unwrap_or_default()
                } else if self.body.locals[place.local].storage == Storage::Local {
                    BTreeSet::from([place.local])
                } else {
                    BTreeSet::new()
                }
            }
            Rvalue::Copy(place) | Rvalue::Move(place) => {
                if place
                    .projections
                    .iter()
                    .any(|projection| matches!(projection, Projection::Deref))
                {
                    BTreeSet::new()
                } else {
                    state.get(&place.local).cloned().unwrap_or_default()
                }
            }
            Rvalue::Aggregate(_, operands) => {
                let mut origins = BTreeSet::new();
                for operand in operands {
                    origins.extend(operand_origins(state, operand));
                }
                origins
            }
            Rvalue::BinaryOp(_, _, _)
            | Rvalue::Len(_)
            | Rvalue::Discriminant(_)
            | Rvalue::DropFlag(_)
            | Rvalue::TensorOp(_, _) => BTreeSet::new(),
        }
    }

    fn check_conflicts(&mut self) {
        let mut diagnostics = Vec::new();
        for access in &self.accesses {
            let mut chosen = None;
            for loan in &self.loans {
                if loan.owner != access.owner {
                    continue;
                }
                if !overlaps(&loan.path, &access.path) {
                    continue;
                }
                if access.via.is_some_and(|via| loan.carriers.contains(&via)) {
                    // Access through the loan's own carrier is the loan at work.
                    continue;
                }
                if loan.block == access.block && loan.statement >= access.statement {
                    continue;
                }
                if !access.kind.conflicts_with(loan.mutable) {
                    continue;
                }
                if !self.loan_live(loan, access.block, access.statement) {
                    continue;
                }
                chosen = Some(loan);
                break;
            }
            let Some(loan) = chosen else {
                continue;
            };
            let loan_label = if loan.mutable { "mutable" } else { "shared" };
            let name = self.local_name(access.owner);
            let mut label_args = BTreeMap::new();
            label_args.insert(
                "loan".to_owned(),
                DiagnosticArg::from(loan_label.to_owned()),
            );
            diagnostics.push(
                Diagnostic::error(
                    messages::TY_BORROW_CODE,
                    messages::TY_BORROW_CONFLICT,
                    access.span,
                )
                .with_arg("name", name)
                .with_arg("access", access.kind.label())
                .with_arg("loan", loan_label)
                .with_label(
                    loan.span,
                    messages::TY_BORROW_CONFLICT_LOAN,
                    label_args,
                ),
            );
        }
        self.diagnostics.extend(diagnostics);
    }

    fn loan_live(&self, loan: &Loan, block: BlockId, statement: usize) -> bool {
        if loan.block == block {
            if loan.statement >= statement {
                return false;
            }
        } else if !self.reach[loan.block].contains(&block) {
            return false;
        }
        loan.carriers
            .iter()
            .any(|carrier| self.live_before[block][statement].contains(carrier))
    }
}

fn overlaps(left: &[PathKey], right: &[PathKey]) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

fn merge_moved(target: &mut MovedState, source: &MovedState) -> bool {
    let mut changed = false;
    for (local, paths) in source {
        let entries = target.entry(*local).or_default();
        for (path, span) in paths {
            if let std::collections::btree_map::Entry::Vacant(entry) = entries.entry(path.clone()) {
                entry.insert(*span);
                changed = true;
            }
        }
    }
    changed
}

fn merge_taint(target: &mut TaintState, source: &TaintState) -> bool {
    let mut changed = false;
    for (local, origins) in source {
        let entry = target.entry(*local).or_default();
        for origin in origins {
            if entry.insert(*origin) {
                changed = true;
            }
        }
    }
    changed
}

fn rvalue_carried_locals(rvalue: &Rvalue, out: &mut BTreeSet<Local>) {
    match rvalue {
        Rvalue::Use(operand)
        | Rvalue::Cast(operand, _)
        | Rvalue::Repeat(operand, _)
        | Rvalue::UnaryOp(_, operand) => operand_reads(operand, out),
        Rvalue::BinaryOp(_, left, right) => {
            operand_reads(left, out);
            operand_reads(right, out);
        }
        Rvalue::Ref(place, _) | Rvalue::Copy(place) | Rvalue::Move(place) => {
            out.insert(place.local);
        }
        Rvalue::Aggregate(_, operands) | Rvalue::TensorOp(_, operands) => {
            for operand in operands {
                operand_reads(operand, out);
            }
        }
        Rvalue::Len(_) | Rvalue::Discriminant(_) | Rvalue::DropFlag(_) => {}
    }
}

fn operand_reads(operand: &Operand, out: &mut BTreeSet<Local>) {
    if let Operand::Copy(place) | Operand::Move(place) = operand {
        out.insert(place.local);
    }
}

fn operand_origins(state: &TaintState, operand: &Operand) -> BTreeSet<Local> {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => {
            if place
                .projections
                .iter()
                .any(|projection| matches!(projection, Projection::Deref))
            {
                BTreeSet::new()
            } else {
                state.get(&place.local).cloned().unwrap_or_default()
            }
        }
        Operand::Constant(_) | Operand::FnRef(_) => BTreeSet::new(),
    }
}

/// Returns whether values of `ty` may carry a reference into local storage, so
/// that returning one could dangle.
fn ty_contains_reference(ty: &Ty) -> bool {
    // Iterative descent: nested-tuple drop scaffolding must not turn the
    // type's depth into stack depth.
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        match ty {
            Ty::Ref { .. } | Ty::Ptr { .. } => return true,
            Ty::Vec(inner) | Ty::Slice(inner) | Ty::Array(inner, _) => pending.push(inner),
            Ty::Tuple(items) => pending.extend(items.iter()),
            // Function pointers are plain addresses; taint tracking does not apply.
            Ty::Fn { .. } => {}
            // Trait objects, projections, and unresolved types are treated
            // conservatively so the escape check never silently disappears.
            Ty::Dyn(_) | Ty::ImplTrait(_) | Ty::Projection { .. } => return true,
            Ty::Param { .. } | Ty::SelfType | Ty::Infer(_) | Ty::Error => return true,
            Ty::Adt { args, .. } | Ty::External { args, .. } => {
                for arg in args {
                    match arg {
                        GenericArgTy::Type(ty) => pending.push(ty),
                        GenericArgTy::Assoc { ty, .. } => pending.push(ty),
                        GenericArgTy::Region(_) | GenericArgTy::Const(_) => {}
                    }
                }
            }
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use coralc_typeck::UintTy;

    fn tuple_nest(depth: usize, leaf: Ty) -> Ty {
        let mut ty = leaf;
        for _ in 0..depth {
            ty = Ty::Tuple(vec![ty]);
        }
        ty
    }

    #[test]
    fn nested_tuple_scan_accepts_depth_64_and_512() {
        assert!(!ty_contains_reference(&tuple_nest(64, Ty::Unit)));
        assert!(!ty_contains_reference(&tuple_nest(
            512,
            Ty::Uint(UintTy::U8)
        )));
    }

    #[test]
    fn nested_tuple_scan_finds_marker_far_below_without_overflowing() {
        // 2k nesting is far past any pipeline-capped type; recursive Ty
        // drop bounds how deep a unit test can build, not the scan.
        assert!(ty_contains_reference(&tuple_nest(2_048, Ty::Error)));
        assert!(!ty_contains_reference(&tuple_nest(2_048, Ty::Unit)));
    }
}
