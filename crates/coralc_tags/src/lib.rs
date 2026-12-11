//! Compile-time tag analysis for the Coral compiler.
//!
//! Implements the tag system specified in `Coral_标签系统规格.md`: tag
//! declarations and expansion ([`index`]), the propositional core with a
//! bounded decision procedure ([`formula`]), constructor/state inference,
//! summary extraction for cross-procedure obligations ([`summary`]), compile
//! time `assert` checks ([`mod@assert`]), and the MIR dataflow with contracts,
//! whitelisted library effects, `fragile`/`infectious` handling and origin
//! tracking for diagnostics ([`analysis`]).

pub mod analysis;
pub mod assert;
pub mod construct;
pub mod formula;
pub mod index;
pub mod state;
pub mod summary;

pub use analysis::{BodyReport, TagOutput, check};

#[cfg(test)]
mod test_support;
