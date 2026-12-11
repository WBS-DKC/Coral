//! MIR optimization skeleton.
//!
//! The first optimization slice provides conservative normalization and the
//! placeholder effect summary that later cross-procedure optimization (D10)
//! will refine. None of these passes may change borrow-checking or tag
//! conclusions; they run on MonoMIR after both analyses.

use std::collections::BTreeSet;

use crate::model::{Body, Operand, Rvalue, StatementKind, Terminator, TerminatorKind};

/// Placeholder per-body effect summary.
///
/// The summary is conservative: a field is `true` whenever the body may
/// perform the effect. Cross-procedure propagation and precise may-panic
/// analysis arrive with the D10 optimizer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EffectSummary {
    /// Reads a place, operand or borrow.
    pub reads: bool,
    /// Writes a place or calls a callee that may write memory.
    pub writes: bool,
    /// Contains an operation that may panic or trap.
    pub may_panic: bool,
    /// Calls a function, method or intrinsic.
    pub calls: bool,
}

/// Summarizes the effects of one body conservatively.
#[must_use]
pub fn summarize(body: &Body) -> EffectSummary {
    let mut summary = EffectSummary::default();
    for block in &body.blocks {
        for statement in &block.statements {
            match &statement.kind {
                StatementKind::Assign(place, rvalue) => {
                    if !place.projections.is_empty() {
                        summary.writes = true;
                    }
                    match rvalue {
                        Rvalue::Use(operand) => note_operand(&mut summary, operand),
                        Rvalue::Ref(..) => summary.reads = true,
                        Rvalue::Copy(place)
                        | Rvalue::Move(place)
                        | Rvalue::Len(place)
                        | Rvalue::Discriminant(place) => {
                            if !place.projections.is_empty() {
                                summary.reads = true;
                            }
                        }
                        Rvalue::DropFlag(_) => {}
                        Rvalue::BinaryOp(..) | Rvalue::UnaryOp(..) | Rvalue::Cast(..) => {
                            summary.reads = true;
                            summary.may_panic = true;
                        }
                        Rvalue::Aggregate(_, operands) => {
                            for operand in operands {
                                note_operand(&mut summary, operand);
                            }
                        }
                        Rvalue::Repeat(operand, _) => note_operand(&mut summary, operand),
                        Rvalue::TensorOp(..) => {
                            summary.reads = true;
                            summary.writes = true;
                            summary.may_panic = true;
                        }
                    }
                }
                StatementKind::StorageLive(_)
                | StatementKind::StorageDead(_)
                | StatementKind::SetDropFlag(..)
                | StatementKind::Await(_)
                | StatementKind::TagCheck { .. }
                | StatementKind::Trust { .. }
                | StatementKind::Nop => {}
            }
        }
        match block.terminator.as_ref().map(|terminator| &terminator.kind) {
            Some(TerminatorKind::SwitchInt { operand, .. }) => {
                note_operand(&mut summary, operand);
            }
            Some(TerminatorKind::Call { args, .. }) => {
                summary.calls = true;
                summary.writes = true;
                summary.may_panic = true;
                summary.reads = true;
                for arg in args {
                    note_operand(&mut summary, arg);
                }
            }
            Some(TerminatorKind::Drop { .. }) => {
                summary.writes = true;
                summary.may_panic = true;
            }
            Some(
                TerminatorKind::Goto(_) | TerminatorKind::Return | TerminatorKind::Unreachable,
            )
            | None => {}
        }
    }
    summary
}

fn note_operand(summary: &mut EffectSummary, operand: &Operand) {
    if let Operand::Copy(_) | Operand::Move(_) = operand {
        summary.reads = true;
    }
}

/// Conservative normalization: removes typed `Nop` placeholders and threads
/// jump chains through empty trampoline blocks.
pub fn normalize(body: &mut Body) {
    for block in &mut body.blocks {
        block
            .statements
            .retain(|statement| !matches!(statement.kind, StatementKind::Nop));
    }
    let targets: Vec<usize> = (0..body.blocks.len())
        .map(|index| thread(body, index))
        .collect();
    for block in &mut body.blocks {
        let Some(terminator) = &mut block.terminator else {
            continue;
        };
        match &mut terminator.kind {
            TerminatorKind::Goto(target) => *target = targets[*target],
            TerminatorKind::SwitchInt {
                targets: cases,
                otherwise,
                ..
            } => {
                for (_, target) in cases.iter_mut() {
                    *target = targets[*target];
                }
                *otherwise = targets[*otherwise];
            }
            TerminatorKind::Call { target, unwind, .. } => {
                *target = targets[*target];
                if let Some(unwind) = unwind {
                    *unwind = targets[*unwind];
                }
            }
            TerminatorKind::Drop { target, .. } => *target = targets[*target],
            TerminatorKind::Return | TerminatorKind::Unreachable => {}
        }
    }
}

fn thread(body: &Body, mut block: usize) -> usize {
    let mut seen = BTreeSet::new();
    while seen.insert(block) {
        let candidate = &body.blocks[block];
        if !candidate.statements.is_empty() {
            return block;
        }
        match &candidate.terminator {
            Some(Terminator {
                kind: TerminatorKind::Goto(next),
                ..
            }) => block = *next,
            _ => return block,
        }
    }
    block
}
