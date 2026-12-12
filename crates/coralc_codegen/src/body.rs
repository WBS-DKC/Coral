//! Body-level MIR queries shared by every backend lowering.

use coralc_mir::{Body, DropKind, Local, Operand};
use coralc_typeck::Ty;

use crate::abi::bitwise_copyable;

/// Body queries every backend lowering answers the same way.
///
/// Implementors provide the body; the remaining queries derive from it, so
/// the lowering crates cannot drift apart in how they read local types or
/// decide drop glue.
pub trait BodyLocals {
    /// The MIR body being lowered.
    fn body(&self) -> &Body;

    /// Type of `local`, when the body types it.
    fn local_type(&self, local: Local) -> Option<Ty> {
        self.body().locals.get(local).map(|local| local.ty.clone())
    }

    /// Whether any local of this body needs a destructor.
    ///
    /// Monomorphization copies drop kinds from the generic body, so the
    /// substituted type decides as well: a local whose type turned out to be
    /// bitwise-copyable needs no drop glue even when its kind still says so.
    fn needs_drop_glue(&self) -> bool {
        self.body()
            .locals
            .iter()
            .any(|local| local.drop_kind == DropKind::Drop && !bitwise_copyable(&local.ty))
    }

    /// Whether dropping `local` is a no-op.
    fn drop_is_noop(&self, local: Local) -> bool {
        self.body()
            .locals
            .get(local)
            .is_some_and(|local| local.drop_kind == DropKind::Copy || bitwise_copyable(&local.ty))
    }

    /// Type of `operand` when it is a direct local read.
    fn operand_type(&self, operand: &Operand) -> Option<Ty> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) if place.projections.is_empty() => {
                self.local_type(place.local)
            }
            _ => None,
        }
    }
}

/// Types of a body's parameters, indexed by argument position.
pub fn parameter_types(body: &Body) -> Vec<Option<Ty>> {
    body.locals
        .iter()
        .skip(1)
        .take(body.arg_count)
        .map(|local| Some(local.ty.clone()))
        .collect()
}
