//! Coral HIR: conditional compilation, macro expansion and HIR lowering.
//!
//! The front-end pipeline is `parse → cfg → macro expand → cfg → HIR lower`.
//! Conditional compilation is exposed as predicates over AST items and
//! attributes; excluded nodes are never copied into the HIR.

pub mod cfg;
pub mod expand;
pub mod hir;

/// Renders a deterministic debug dump of a lowered crate.
///
/// The dump is used by `coralc --emit=hir` and by snapshot tests; it is a
/// debug format and not a stable interchange format.
#[must_use]
pub fn dump(krate: &hir::HirCrate) -> String {
    format!("{krate:#?}")
}
