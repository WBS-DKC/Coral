//! Structural and semantic verification of lowered MIR.
//!
//! This is the compiler's self-check: a freshly built body must pass before it
//! is dumped or handed to later stages. Every failure is an internal compiler
//! error, never a user-facing diagnostic.
//!
//! Besides index and shape checks, the verifier runs a CFG analysis over
//! reachable blocks: `StorageLive` must dominate every mention of a named
//! local, and named locals must be definitely initialized before every read.
//! Temporaries and the return slot are exempt because they hold compiler
//! values guarded by construction. Drops only ever target whole locals; drop
//! flags, not the verifier, make moved-out locals safe to skip.

use std::collections::BTreeSet;
use std::fmt;

use coralc_typeck::{ConstArgTy, Ty};

use crate::model::{
    AggregateKind, BasicBlock, BlockId, Body, Local, Operand, Place, Projection, Rvalue, Statement,
    StatementKind, Storage, Terminator, TerminatorKind,
};

/// One structural problem in a body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyError {
    /// Block the problem was found in; `None` for whole-body invariants.
    pub block: Option<BlockId>,
    /// Human-readable description for compiler developers.
    pub message: String,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.block {
            Some(block) => write!(formatter, "bb{block}: {}", self.message),
            None => formatter.write_str(&self.message),
        }
    }
}

/// Verifies one body and returns all problems found, in block order.
#[must_use]
pub fn verify(body: &Body) -> Vec<VerifyError> {
    let mut errors = Vec::new();
    if body.locals.is_empty() {
        errors.push(VerifyError {
            block: None,
            message: "body declares no locals".to_owned(),
        });
    }
    if body.blocks.is_empty() {
        errors.push(VerifyError {
            block: None,
            message: "body declares no basic blocks".to_owned(),
        });
    }
    if body.return_local >= body.locals.len() {
        errors.push(VerifyError {
            block: None,
            message: format!(
                "return local _{} is out of range ({} locals)",
                body.return_local,
                body.locals.len()
            ),
        });
    }
    if body.arg_count > body.locals.len() {
        errors.push(VerifyError {
            block: None,
            message: format!(
                "argument count {} exceeds local count {}",
                body.arg_count,
                body.locals.len()
            ),
        });
    }
    for (index, local) in body.locals.iter().enumerate() {
        if let Ty::Error = local.ty {
            errors.push(VerifyError {
                block: None,
                message: format!("local _{index} has the error type"),
            });
        }
    }
    for (index, block) in body.blocks.iter().enumerate() {
        verify_block(body, index, block, &mut errors);
    }
    if errors.is_empty() {
        let cfg = analyze_cfg(body);
        check_storage_dominance(body, &cfg, &mut errors);
        check_initialization(body, &cfg, &mut errors);
    }
    errors
}

fn verify_block(body: &Body, index: BlockId, block: &BasicBlock, errors: &mut Vec<VerifyError>) {
    for statement in &block.statements {
        verify_statement(body, index, statement, errors);
    }
    match &block.terminator {
        None => errors.push(VerifyError {
            block: Some(index),
            message: "block has no terminator".to_owned(),
        }),
        Some(terminator) => verify_terminator(body, index, terminator, errors),
    }
}

/// Compares a whole-local array construction with the constant length the
/// destination declares; a disagreement is a lowering defect, never a user type
/// error, because the type checker rejects mismatched arrays first.
fn check_array_length(
    body: &Body,
    index: BlockId,
    place: &Place,
    rvalue: &Rvalue,
    errors: &mut Vec<VerifyError>,
) {
    if !place.projections.is_empty() {
        return;
    }
    let Some(declared) = body
        .locals
        .get(place.local)
        .and_then(|local| match &local.ty {
            Ty::Array(_, ConstArgTy::Literal(text)) => text.parse::<u64>().ok(),
            _ => None,
        })
    else {
        return;
    };
    let actual = match rvalue {
        Rvalue::Repeat(_, count) => count.parse::<u64>().ok(),
        Rvalue::Aggregate(AggregateKind::Array, operands) => u64::try_from(operands.len()).ok(),
        _ => None,
    };
    if let Some(actual) = actual
        && actual != declared
    {
        errors.push(VerifyError {
            block: Some(index),
            message: format!(
                "local _{local} declares an array of {declared} elements but is assigned {actual}",
                local = place.local
            ),
        });
    }
}

fn verify_statement(
    body: &Body,
    index: BlockId,
    statement: &Statement,
    errors: &mut Vec<VerifyError>,
) {
    match &statement.kind {
        StatementKind::StorageLive(local) | StatementKind::StorageDead(local) => {
            check_local(*local, body, index, "storage statement", errors);
        }
        StatementKind::Assign(place, rvalue) => {
            check_place(place, body, index, "assignment target", errors);
            check_array_length(body, index, place, rvalue, errors);
            match rvalue {
                Rvalue::Use(operand) | Rvalue::Cast(operand, _) | Rvalue::Repeat(operand, _) => {
                    check_operand(operand, body, index, "rvalue", errors);
                }
                Rvalue::Ref(place, _) | Rvalue::Copy(place) | Rvalue::Move(place) => {
                    check_place(place, body, index, "rvalue", errors);
                }
                Rvalue::BinaryOp(_, left, right) => {
                    check_operand(left, body, index, "binary operand", errors);
                    check_operand(right, body, index, "binary operand", errors);
                }
                Rvalue::UnaryOp(_, operand) => {
                    check_operand(operand, body, index, "unary operand", errors);
                }
                Rvalue::Aggregate(_, operands) | Rvalue::TensorOp(_, operands) => {
                    for operand in operands {
                        check_operand(operand, body, index, "aggregate operand", errors);
                    }
                }
                Rvalue::Len(place) | Rvalue::Discriminant(place) => {
                    check_place(place, body, index, "rvalue", errors);
                }
                Rvalue::DropFlag(_) => {}
            }
        }
        StatementKind::SetDropFlag(_, _)
        | StatementKind::Await(_)
        | StatementKind::TagCheck { .. }
        | StatementKind::Trust { .. }
        | StatementKind::Nop => {}
    }
}

fn verify_terminator(
    body: &Body,
    index: BlockId,
    terminator: &Terminator,
    errors: &mut Vec<VerifyError>,
) {
    match &terminator.kind {
        TerminatorKind::Goto(target) => check_target(*target, body, index, errors),
        TerminatorKind::SwitchInt {
            operand,
            targets,
            otherwise,
        } => {
            check_operand(operand, body, index, "switchInt operand", errors);
            for (_, target) in targets {
                check_target(*target, body, index, errors);
            }
            check_target(*otherwise, body, index, errors);
        }
        TerminatorKind::Call {
            callee,
            args,
            dest,
            target,
            unwind,
        } => {
            if let Some(name) = callee.as_indirect() {
                errors.push(VerifyError {
                    block: Some(index),
                    message: format!(
                        "indirect call of `{name}` is unsupported: a call through a function \
                         value drops the captured environment of its closure"
                    ),
                });
            }
            for arg in args {
                check_operand(arg, body, index, "call argument", errors);
            }
            check_place(dest, body, index, "call destination", errors);
            check_target(*target, body, index, errors);
            if let Some(unwind) = unwind {
                check_target(*unwind, body, index, errors);
            }
        }
        TerminatorKind::Drop { place, target } => {
            check_place(place, body, index, "drop place", errors);
            if !place.projections.is_empty() {
                errors.push(VerifyError {
                    block: Some(index),
                    message: "drop must target a whole local, not a projection".to_owned(),
                });
            }
            check_target(*target, body, index, errors);
        }
        TerminatorKind::Return | TerminatorKind::Unreachable => {}
    }
}

fn check_local(
    local: Local,
    body: &Body,
    index: BlockId,
    context: &str,
    errors: &mut Vec<VerifyError>,
) {
    if local >= body.locals.len() {
        errors.push(VerifyError {
            block: Some(index),
            message: format!(
                "{context} references local _{local} but only {} locals exist",
                body.locals.len()
            ),
        });
    }
}

fn check_target(target: BlockId, body: &Body, index: BlockId, errors: &mut Vec<VerifyError>) {
    if target >= body.blocks.len() {
        errors.push(VerifyError {
            block: Some(index),
            message: format!(
                "branch target bb{target} is out of range ({} blocks)",
                body.blocks.len()
            ),
        });
    }
}

fn check_operand(
    operand: &Operand,
    body: &Body,
    index: BlockId,
    context: &str,
    errors: &mut Vec<VerifyError>,
) {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => {
            check_place(place, body, index, context, errors);
        }
        Operand::Constant(_) | Operand::FnRef(_) => {}
    }
}

fn check_place(
    place: &Place,
    body: &Body,
    index: BlockId,
    context: &str,
    errors: &mut Vec<VerifyError>,
) {
    check_local(place.local, body, index, context, errors);
    for projection in &place.projections {
        if let Projection::Index(operand) = projection {
            check_operand(operand, body, index, context, errors);
        }
    }
}

/// Reachability plus the dominator tree over reachable blocks.
struct Cfg {
    preds: Vec<Vec<BlockId>>,
    reachable: Vec<bool>,
    dominators: Vec<Option<BTreeSet<BlockId>>>,
}

fn successors(body: &Body, index: BlockId) -> Vec<BlockId> {
    let mut out = Vec::new();
    let Some(terminator) = body
        .blocks
        .get(index)
        .and_then(|block| block.terminator.as_ref())
    else {
        return out;
    };
    match &terminator.kind {
        TerminatorKind::Goto(target) => out.push(*target),
        TerminatorKind::SwitchInt {
            targets, otherwise, ..
        } => {
            out.extend(targets.iter().map(|(_, target)| *target));
            out.push(*otherwise);
        }
        TerminatorKind::Call { target, unwind, .. } => {
            out.push(*target);
            if let Some(unwind) = unwind {
                out.push(*unwind);
            }
        }
        TerminatorKind::Drop { target, .. } => out.push(*target),
        TerminatorKind::Return | TerminatorKind::Unreachable => {}
    }
    out.retain(|target| *target < body.blocks.len());
    out
}

fn analyze_cfg(body: &Body) -> Cfg {
    let count = body.blocks.len();
    let mut preds = vec![Vec::new(); count];
    let mut edges = vec![Vec::new(); count];
    for (index, outgoing) in edges.iter_mut().enumerate() {
        for target in successors(body, index) {
            outgoing.push(target);
            preds[target].push(index);
        }
    }
    let mut reachable = vec![false; count];
    if count > 0 {
        let mut stack = vec![0_usize];
        while let Some(block) = stack.pop() {
            if std::mem::replace(&mut reachable[block], true) {
                continue;
            }
            stack.extend(edges[block].iter().copied());
        }
    }
    let all: BTreeSet<BlockId> = (0..count).filter(|block| reachable[*block]).collect();
    let mut dominators: Vec<Option<BTreeSet<BlockId>>> = vec![None; count];
    if count > 0 && reachable[0] {
        dominators[0] = Some(BTreeSet::from([0]));
        for block in 1..count {
            if reachable[block] {
                dominators[block] = Some(all.clone());
            }
        }
        loop {
            let mut changed = false;
            for block in 1..count {
                if !reachable[block] {
                    continue;
                }
                let mut predicted = preds[block]
                    .iter()
                    .filter(|pred| reachable[**pred])
                    .filter_map(|pred| dominators[*pred].clone());
                let mut merged = predicted.next().unwrap_or_default();
                for other in predicted {
                    merged = merged.intersection(&other).copied().collect();
                }
                merged.insert(block);
                if dominators[block].as_ref() != Some(&merged) {
                    dominators[block] = Some(merged);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }
    Cfg {
        preds,
        reachable,
        dominators,
    }
}

fn is_named(storage: Storage) -> bool {
    matches!(storage, Storage::Local | Storage::Param)
}

/// `(block, position)` pairs; the terminator's position is its statement count.
type Mention = (BlockId, usize);

fn collect_mentions(body: &Body) -> Vec<BTreeSet<Mention>> {
    let mut mentions = vec![BTreeSet::new(); body.locals.len()];
    for (index, block) in body.blocks.iter().enumerate() {
        for (position, statement) in block.statements.iter().enumerate() {
            match &statement.kind {
                StatementKind::StorageLive(local) | StatementKind::StorageDead(local) => {
                    note_local_mention(&mut mentions, *local, index, position);
                }
                StatementKind::Assign(place, rvalue) => {
                    note_place_mentions(&mut mentions, place, index, position);
                    note_rvalue_mentions(&mut mentions, rvalue, index, position);
                }
                StatementKind::SetDropFlag(_, _)
                | StatementKind::Await(_)
                | StatementKind::TagCheck { .. }
                | StatementKind::Trust { .. }
                | StatementKind::Nop => {}
            }
        }
        let position = block.statements.len();
        match block.terminator.as_ref().map(|terminator| &terminator.kind) {
            Some(TerminatorKind::SwitchInt { operand, .. }) => {
                note_operand_mentions(&mut mentions, operand, index, position);
            }
            Some(TerminatorKind::Call { args, dest, .. }) => {
                for arg in args {
                    note_operand_mentions(&mut mentions, arg, index, position);
                }
                note_place_mentions(&mut mentions, dest, index, position);
            }
            Some(TerminatorKind::Drop { place, .. }) => {
                note_place_mentions(&mut mentions, place, index, position);
            }
            Some(
                TerminatorKind::Goto(_) | TerminatorKind::Return | TerminatorKind::Unreachable,
            )
            | None => {}
        }
    }
    mentions
}

fn note_local_mention(
    mentions: &mut [BTreeSet<Mention>],
    local: Local,
    block: BlockId,
    position: usize,
) {
    if let Some(entry) = mentions.get_mut(local) {
        entry.insert((block, position));
    }
}

fn note_place_mentions(
    mentions: &mut [BTreeSet<Mention>],
    place: &Place,
    block: BlockId,
    position: usize,
) {
    note_local_mention(mentions, place.local, block, position);
    for projection in &place.projections {
        if let Projection::Index(operand) = projection {
            note_operand_mentions(mentions, operand, block, position);
        }
    }
}

fn note_operand_mentions(
    mentions: &mut [BTreeSet<Mention>],
    operand: &Operand,
    block: BlockId,
    position: usize,
) {
    if let Operand::Copy(place) | Operand::Move(place) = operand {
        note_place_mentions(mentions, place, block, position);
    }
}

fn note_rvalue_mentions(
    mentions: &mut [BTreeSet<Mention>],
    rvalue: &Rvalue,
    block: BlockId,
    position: usize,
) {
    match rvalue {
        Rvalue::Use(operand)
        | Rvalue::Cast(operand, _)
        | Rvalue::Repeat(operand, _)
        | Rvalue::UnaryOp(_, operand) => note_operand_mentions(mentions, operand, block, position),
        Rvalue::BinaryOp(_, left, right) => {
            note_operand_mentions(mentions, left, block, position);
            note_operand_mentions(mentions, right, block, position);
        }
        Rvalue::Ref(place, _)
        | Rvalue::Copy(place)
        | Rvalue::Move(place)
        | Rvalue::Len(place)
        | Rvalue::Discriminant(place) => note_place_mentions(mentions, place, block, position),
        Rvalue::Aggregate(_, operands) | Rvalue::TensorOp(_, operands) => {
            for operand in operands {
                note_operand_mentions(mentions, operand, block, position);
            }
        }
        Rvalue::DropFlag(_) => {}
    }
}

fn check_storage_dominance(body: &Body, cfg: &Cfg, errors: &mut Vec<VerifyError>) {
    let mentions = collect_mentions(body);
    let mut live = vec![Vec::new(); body.locals.len()];
    for (index, block) in body.blocks.iter().enumerate() {
        for (position, statement) in block.statements.iter().enumerate() {
            if let StatementKind::StorageLive(local) = statement.kind
                && let Some(entry) = live.get_mut(local)
            {
                entry.push((index, position));
            }
        }
    }
    for (local, decl) in body.locals.iter().enumerate() {
        // Parameters are live at entry; only `let`/pattern locals need a
        // dominating `StorageLive`.
        if decl.storage != Storage::Local {
            continue;
        }
        let live_blocks = &live[local];
        for &(block, position) in &mentions[local] {
            if !cfg.reachable[block] {
                continue;
            }
            let dominated = live_blocks.iter().any(|&(live_block, live_position)| {
                cfg.dominators[block]
                    .as_ref()
                    .is_some_and(|set| set.contains(&live_block))
                    && (live_block != block || live_position <= position)
            });
            if !dominated {
                errors.push(VerifyError {
                    block: Some(block),
                    message: format!("local _{local} is mentioned before a dominating StorageLive"),
                });
                break;
            }
        }
    }
}

fn check_initialization(body: &Body, cfg: &Cfg, errors: &mut Vec<VerifyError>) {
    let count = body.blocks.len();
    let top = vec![true; body.locals.len()];
    let entry_state: Vec<bool> = body
        .locals
        .iter()
        .map(|decl| decl.storage == Storage::Param)
        .collect();
    let mut states: Vec<Option<Vec<bool>>> = vec![None; count];
    let mut outs: Vec<Option<Vec<bool>>> = vec![None; count];
    for block in 0..count {
        if cfg.reachable[block] {
            states[block] = Some(if block == 0 {
                entry_state.clone()
            } else {
                top.clone()
            });
            outs[block] = Some(top.clone());
        }
    }
    loop {
        let mut changed = false;
        for block in 0..count {
            if !cfg.reachable[block] {
                continue;
            }
            let in_state = if block == 0 {
                entry_state.clone()
            } else {
                let mut merged = top.clone();
                let mut any = false;
                for pred in &cfg.preds[block] {
                    if !cfg.reachable[*pred] {
                        continue;
                    }
                    let Some(out) = &outs[*pred] else {
                        continue;
                    };
                    for (slot, value) in merged.iter_mut().zip(out.iter()) {
                        if any {
                            *slot &= *value;
                        } else {
                            *slot = *value;
                        }
                    }
                    any = true;
                }
                merged
            };
            let mut out_state = in_state.clone();
            transfer_block(body, block, &mut out_state);
            if states[block].as_ref() != Some(&in_state) || outs[block].as_ref() != Some(&out_state)
            {
                changed = true;
            }
            states[block] = Some(in_state);
            outs[block] = Some(out_state);
        }
        if !changed {
            break;
        }
    }
    let mut reported = BTreeSet::new();
    for (block, state) in states.iter().enumerate() {
        if !cfg.reachable[block] {
            continue;
        }
        let Some(state) = state.as_ref() else {
            continue;
        };
        let mut state = state.clone();
        check_block_initialization(body, block, &mut state, &mut reported, errors);
    }
}

fn transfer_block(body: &Body, block: BlockId, state: &mut [bool]) {
    for statement in &body.blocks[block].statements {
        match &statement.kind {
            StatementKind::StorageDead(local) => kill(body, *local, state),
            StatementKind::Assign(place, rvalue) => {
                kill_moves(body, rvalue, state);
                if place.projections.is_empty() && is_named(body.locals[place.local].storage) {
                    state[place.local] = true;
                }
            }
            StatementKind::StorageLive(_)
            | StatementKind::SetDropFlag(_, _)
            | StatementKind::Await(_)
            | StatementKind::TagCheck { .. }
            | StatementKind::Trust { .. }
            | StatementKind::Nop => {}
        }
    }
    match body.blocks[block]
        .terminator
        .as_ref()
        .map(|terminator| &terminator.kind)
    {
        Some(TerminatorKind::Call { args, dest, .. }) => {
            for arg in args {
                kill_operand_move(body, arg, state);
            }
            if dest.projections.is_empty() && is_named(body.locals[dest.local].storage) {
                state[dest.local] = true;
            }
        }
        Some(TerminatorKind::Drop { place, .. }) => kill(body, place.local, state),
        _ => {}
    }
}

fn check_block_initialization(
    body: &Body,
    block: BlockId,
    state: &mut [bool],
    reported: &mut BTreeSet<Local>,
    errors: &mut Vec<VerifyError>,
) {
    for statement in &body.blocks[block].statements {
        match &statement.kind {
            StatementKind::StorageDead(local) => kill(body, *local, state),
            StatementKind::Assign(place, rvalue) => {
                check_rvalue_reads(body, rvalue, block, state, reported, errors);
                if !place.projections.is_empty() {
                    // A partial write reads the container it projects into.
                    check_place_reads(body, place, block, state, reported, errors);
                }
                kill_moves(body, rvalue, state);
                if place.projections.is_empty() && is_named(body.locals[place.local].storage) {
                    state[place.local] = true;
                }
            }
            StatementKind::StorageLive(_)
            | StatementKind::SetDropFlag(_, _)
            | StatementKind::Await(_)
            | StatementKind::TagCheck { .. }
            | StatementKind::Trust { .. }
            | StatementKind::Nop => {}
        }
    }
    match body.blocks[block]
        .terminator
        .as_ref()
        .map(|terminator| &terminator.kind)
    {
        Some(TerminatorKind::SwitchInt { operand, .. }) => {
            check_operand_reads(body, operand, block, state, reported, errors);
        }
        Some(TerminatorKind::Call { args, dest, .. }) => {
            for arg in args {
                check_operand_reads(body, arg, block, state, reported, errors);
            }
            for arg in args {
                kill_operand_move(body, arg, state);
            }
            if dest.projections.is_empty() && is_named(body.locals[dest.local].storage) {
                state[dest.local] = true;
            }
        }
        Some(TerminatorKind::Drop { place, .. }) => kill(body, place.local, state),
        _ => {}
    }
}

fn check_rvalue_reads(
    body: &Body,
    rvalue: &Rvalue,
    block: BlockId,
    state: &[bool],
    reported: &mut BTreeSet<Local>,
    errors: &mut Vec<VerifyError>,
) {
    match rvalue {
        Rvalue::Use(operand)
        | Rvalue::Cast(operand, _)
        | Rvalue::Repeat(operand, _)
        | Rvalue::UnaryOp(_, operand) => {
            check_operand_reads(body, operand, block, state, reported, errors);
        }
        Rvalue::BinaryOp(_, left, right) => {
            check_operand_reads(body, left, block, state, reported, errors);
            check_operand_reads(body, right, block, state, reported, errors);
        }
        Rvalue::Ref(place, _)
        | Rvalue::Copy(place)
        | Rvalue::Move(place)
        | Rvalue::Len(place)
        | Rvalue::Discriminant(place) => {
            check_place_reads(body, place, block, state, reported, errors);
        }
        Rvalue::Aggregate(_, operands) | Rvalue::TensorOp(_, operands) => {
            for operand in operands {
                check_operand_reads(body, operand, block, state, reported, errors);
            }
        }
        Rvalue::DropFlag(_) => {}
    }
}

fn check_operand_reads(
    body: &Body,
    operand: &Operand,
    block: BlockId,
    state: &[bool],
    reported: &mut BTreeSet<Local>,
    errors: &mut Vec<VerifyError>,
) {
    if let Operand::Copy(place) | Operand::Move(place) = operand {
        check_place_reads(body, place, block, state, reported, errors);
    }
}

fn check_place_reads(
    body: &Body,
    place: &Place,
    block: BlockId,
    state: &[bool],
    reported: &mut BTreeSet<Local>,
    errors: &mut Vec<VerifyError>,
) {
    for projection in &place.projections {
        if let Projection::Index(operand) = projection {
            check_operand_reads(body, operand, block, state, reported, errors);
        }
    }
    require_initialized(body, place.local, block, state, reported, errors);
}

fn require_initialized(
    body: &Body,
    local: Local,
    block: BlockId,
    state: &[bool],
    reported: &mut BTreeSet<Local>,
    errors: &mut Vec<VerifyError>,
) {
    if !is_named(body.locals[local].storage) {
        return;
    }
    if state.get(local).copied().unwrap_or(true) {
        return;
    }
    if reported.insert(local) {
        errors.push(VerifyError {
            block: Some(block),
            message: format!("local _{local} may be used uninitialized"),
        });
    }
}

fn kill(body: &Body, local: Local, state: &mut [bool]) {
    if is_named(body.locals[local].storage)
        && let Some(slot) = state.get_mut(local)
    {
        *slot = false;
    }
}

/// Moves kill whole-local initialization only. A projected move leaves the
/// container initialized for other fields; borrowck refines move paths.
fn kill_moves(body: &Body, rvalue: &Rvalue, state: &mut [bool]) {
    match rvalue {
        Rvalue::Move(place) => {
            if place.projections.is_empty() {
                kill(body, place.local, state);
            }
        }
        Rvalue::Use(operand)
        | Rvalue::Cast(operand, _)
        | Rvalue::Repeat(operand, _)
        | Rvalue::UnaryOp(_, operand) => kill_operand_move(body, operand, state),
        Rvalue::BinaryOp(_, left, right) => {
            kill_operand_move(body, left, state);
            kill_operand_move(body, right, state);
        }
        Rvalue::Aggregate(_, operands) | Rvalue::TensorOp(_, operands) => {
            for operand in operands {
                kill_operand_move(body, operand, state);
            }
        }
        Rvalue::Ref(..)
        | Rvalue::Copy(_)
        | Rvalue::Len(_)
        | Rvalue::Discriminant(_)
        | Rvalue::DropFlag(_) => {}
    }
}

fn kill_operand_move(body: &Body, operand: &Operand, state: &mut [bool]) {
    if let Operand::Move(place) = operand
        && place.projections.is_empty()
    {
        kill(body, place.local, state);
    }
}
