//! MIR-walk scaffold shared by every backend lowering.
//!
//! Backends lower MonoMIR independently and never read each other's machine
//! code (design §11.1), so this module shares only target-neutral reads of
//! MIR — statement classification, instance resolution, the block walk and
//! error construction. Nothing here names a backend IR type; per-backend
//! values stay abstract behind generics and [`BlockSink::BlockRef`].

use std::borrow::Borrow;
use std::fmt::Debug;

use coralc_mir::{
    BlockId, Body, Callee, Local, Operand, Place, Rvalue, Statement, StatementKind, Terminator,
};
use coralc_typeck::Ty;

use crate::literals::constant_text;
use crate::{CodegenError, Instance, unsupported_mir};

/// What a backend must do for one MIR statement.
#[derive(Clone, Copy, Debug)]
pub enum StatementAction<'a> {
    /// Compile-time information with no machine meaning; emit nothing.
    Inert,
    /// Drop-flag update; inert unless the body needs drop glue.
    DropFlag {
        /// Flag slot being written.
        flag: u32,
    },
    /// Suspension point of an `async` body.
    Suspension {
        /// State id of the suspension point.
        state: u32,
    },
    /// Assignment the backend lowers into its own IR.
    Assign {
        /// Destination place.
        place: &'a Place,
        /// Value to store.
        rvalue: &'a Rvalue,
    },
}

/// Splits the MIR statement kinds into the actions a backend takes.
pub fn classify_statement(statement: &Statement) -> StatementAction<'_> {
    match &statement.kind {
        StatementKind::StorageLive(_)
        | StatementKind::StorageDead(_)
        | StatementKind::Nop
        | StatementKind::TagCheck { .. }
        | StatementKind::Trust { .. } => StatementAction::Inert,
        StatementKind::SetDropFlag(flag, _) => StatementAction::DropFlag { flag: *flag },
        StatementKind::Await(state) => StatementAction::Suspension { state: *state },
        StatementKind::Assign(place, rvalue) => StatementAction::Assign { place, rvalue },
    }
}

/// Finds the monomorphized instance a [`Callee::Function`] refers to.
///
/// Bodyless declarations such as `extern "C"` functions have no instance, and
/// neither do non-function callees; both yield `None`. Generic over the slice
/// element so `&[Instance]` and `&[&Instance]` both resolve with the element
/// lifetime the caller needs.
pub fn resolve_instance<'a, I>(instances: &'a [I], callee: &Callee) -> Option<&'a I>
where
    I: Borrow<Instance>,
{
    let Callee::Function {
        module,
        name,
        type_args,
        ..
    } = callee
    else {
        return None;
    };
    instances.iter().find(|instance| {
        let instance: &Instance = Borrow::borrow(*instance);
        &instance.body.module == module
            && &instance.body.name == name
            && (type_args.is_empty() || instance.key.types == *type_args)
    })
}

/// Builds the invalid-constant error for an opaque callee argument that
/// carries no type at the call site.
pub fn opaque_argument_constant(
    instance: &str,
    position: usize,
    operand: &Operand,
) -> CodegenError {
    CodegenError::InvalidConstant {
        instance: instance.to_owned(),
        text: constant_text(operand),
        ty: format!("argument {position} of an opaque callee"),
    }
}

/// Builds the invalid-constant error for a constant lowered without a type
/// hint.
pub fn untyped_constant(instance: &str, text: &str) -> CodegenError {
    CodegenError::InvalidConstant {
        instance: instance.to_owned(),
        text: text.to_owned(),
        ty: "unknown".to_owned(),
    }
}

/// Resolves the operand type of a binary operation from the types of its two
/// inputs, falling back to the destination hint.
///
/// # Errors
///
/// Returns [`CodegenError::UnsupportedMir`] when neither input nor hint
/// carries a type.
pub fn binary_operand_ty(
    lhs: Option<Ty>,
    rhs: Option<Ty>,
    hint: Option<&Ty>,
    name: &str,
    op: impl Debug,
) -> Result<Ty, CodegenError> {
    lhs.or(rhs)
        .or_else(|| hint.cloned())
        .ok_or_else(|| unsupported_mir(name, format!("untyped binary {op:?}")))
}

/// Rejects a place that carries projections.
///
/// # Errors
///
/// Returns [`CodegenError::UnsupportedMir`] naming `what` when
/// `place.projections` is not empty.
pub fn reject_projections(name: &str, place: &Place, what: &str) -> Result<(), CodegenError> {
    if place.projections.is_empty() {
        return Ok(());
    }
    Err(unsupported_mir(
        name,
        format!("{what} through {} projection(s)", place.projections.len()),
    ))
}

/// Looks up one pre-created block reference by index.
///
/// # Errors
///
/// Returns [`CodegenError::UnsupportedMir`] when `index` is out of range.
pub fn block_ref<T: Copy>(blocks: &[T], index: BlockId, name: &str) -> Result<T, CodegenError> {
    blocks
        .get(index)
        .copied()
        .ok_or_else(|| unsupported_mir(name, format!("missing block {index}")))
}

/// Builds the error for a local whose slot is missing in `place()`.
pub fn no_register_storage(name: &str, local: Local) -> CodegenError {
    unsupported_mir(name, format!("local {local} has no register storage"))
}

/// The per-block steps of one backend's MIR walk.
///
/// [`lower_body_blocks`] owns the walk order — position, statements,
/// terminator — while each backend implements its own emission.
pub trait BlockSink {
    /// Backend reference to one pre-created block.
    type BlockRef: Copy;

    /// Positions the emitter at `block`, the `index`th block of the body.
    ///
    /// # Errors
    ///
    /// Backend-specific emission failures.
    fn position(&mut self, index: usize, block: Self::BlockRef) -> Result<(), CodegenError>;

    /// Lowers one statement.
    ///
    /// # Errors
    ///
    /// Backend-specific emission failures.
    fn statement(&mut self, statement: &Statement) -> Result<(), CodegenError>;

    /// Lowers one terminator.
    ///
    /// # Errors
    ///
    /// Backend-specific emission failures.
    fn terminator(&mut self, terminator: &Terminator) -> Result<(), CodegenError>;
}

/// Walks the blocks of `body` in index order: position the sink at the
/// matching entry of `blocks`, lower every statement, then the terminator.
///
/// # Errors
///
/// Returns [`CodegenError::UnsupportedMir`] when a block has no terminator, or
/// the first error reported by the sink.
pub fn lower_body_blocks<S: BlockSink>(
    sink: &mut S,
    body: &Body,
    blocks: &[S::BlockRef],
    name: &str,
) -> Result<(), CodegenError> {
    for (index, block) in body.blocks.iter().enumerate() {
        let block_ref = block_ref(blocks, index, name)?;
        sink.position(index, block_ref)?;
        for statement in &block.statements {
            sink.statement(statement)?;
        }
        let Some(terminator) = &block.terminator else {
            return Err(unsupported_mir(
                name,
                format!("block {index} has no terminator"),
            ));
        };
        sink.terminator(terminator)?;
    }
    Ok(())
}
