//! Borrow checking for the Coral compiler.
//!
//! This stage runs after type checking on the lowered MIR and implements the
//! ownership rules the specification assigns to AOT code: moves invalidate the
//! moved place, user code may not access a place covered by a live loan, and
//! references to body locals may not escape through the return value. The
//! analysis is a deliberately conservative NLL-style approximation over whole
//! `local` paths; `proc` code follows the same rules until the JIT memory
//! model is fixed.

mod body;
mod signature;

use coralc_diag::Diagnostic;
use coralc_mir::Body;
use coralc_typeck::CheckOutput;

pub use body::check_body;

/// Runs the borrow checker over the declared signatures and every body.
#[must_use]
pub fn check(bodies: &[Body], checked: &CheckOutput) -> Vec<Diagnostic> {
    let mut diagnostics = signature::check(checked);
    for body in bodies {
        diagnostics.extend(check_body(body, checked));
    }
    diagnostics
}
