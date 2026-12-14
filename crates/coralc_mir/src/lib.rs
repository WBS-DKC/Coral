//! Mid-level intermediate representation for the Coral compiler.
//!
//! The first slice lowers checked HIR bodies into a control-flow graph with
//! explicit places, storage markers and typed operands, then verifies the
//! result and renders a deterministic dump for tests and `--emit=mir`.
//! Borrow checking, monomorphization and optimization build on this model in
//! later slices.

mod build;
mod dump;
mod inline;
pub mod model;
pub mod opt;
mod verify;

pub use build::build;
pub use dump::{dump, dump_body, render_tag_expr};
pub use inline::inline_call;
pub use model::*;
pub use verify::{VerifyError, verify};
