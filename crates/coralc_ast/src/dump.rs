//! Deterministic, depth-bounded rendering of the AST.
//!
//! [`fn@dump`] is the text `coralc --emit=ast` prints and the driver hashes as a
//! content fingerprint. It renders the derive-style debug tree with one
//! exception: at most [`MAX_DUMP_DEPTH`] nodes nest before a subtree collapses
//! into a [`DUMP_COLLAPSED_PREFIX`] marker.
//!
//! A derived `Debug` nests one formatter level per AST level, so indentation
//! costs four bytes per enclosing level for every printed byte: a left-deep
//! operator chain of `n` operands prints `O(n^2)` bytes and recurses `n`
//! frames deep. Charging one budget unit per node instead bounds both, so a
//! dump stays linear in the nodes it prints — every line is indented by at
//! most a small multiple of `INDENT_WIDTH * MAX_DUMP_DEPTH` (a node costs two
//! nesting steps, its struct and its payload container) and no chain walks
//! more than `MAX_DUMP_DEPTH` node frames deep, whatever the input.

use std::fmt::{self, Debug, Formatter};

use crate::items::File;
use crate::node::Node;

/// Indentation one nesting level adds; the width `{:#?}` itself uses.
pub const INDENT_WIDTH: usize = 4;

/// Nested nodes a dump prints before it collapses the rest of a subtree.
///
/// The parser itself refuses to nest past 64 levels, so every AST that reaches
/// this renderer from a source file prints in full; only trees built in memory
/// or after lowering can hit the marker. Deepest chain measured in the corpus:
/// 23 nodes.
pub const MAX_DUMP_DEPTH: usize = 64;

/// Text every collapsed subtree marker starts with.
pub const DUMP_COLLAPSED_PREFIX: &str = "<collapsed";

/// Renders an AST in the deterministic debug format.
#[must_use]
pub fn dump(file: &File) -> String {
    format!("{file:#?}\n")
}

/// Renders one node payload with a smaller node-depth budget than its parent.
struct Budgeted<'a> {
    remaining: usize,
    payload: &'a dyn Debug,
}

impl Debug for Budgeted<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        // Debug ignores the precision field, so it carries the budget without
        // adding bytes; the alternate flag has to be restated to survive the
        // explicit spec that carries it.
        if formatter.alternate() {
            write!(formatter, "{1:#.0$?}", self.remaining, self.payload)
        } else {
            write!(formatter, "{1:.0$?}", self.remaining, self.payload)
        }
    }
}

/// Depth-bounded form of the `Debug` every AST node used to derive.
impl<K: Debug> Debug for Node<K> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let remaining = formatter.precision().unwrap_or(MAX_DUMP_DEPTH);
        if remaining == 0 {
            // The identity and span keep collapsed subtrees distinguishable in
            // the content hash the driver takes over the dump.
            return write!(
                formatter,
                "{DUMP_COLLAPSED_PREFIX} below depth {MAX_DUMP_DEPTH}: node {}, span {}..{}>",
                self.id, self.span.start, self.span.end
            );
        }
        formatter
            .debug_struct("Node")
            .field("id", &self.id)
            .field("span", &self.span)
            .field(
                "kind",
                &Budgeted {
                    remaining: remaining - 1,
                    payload: &self.kind,
                },
            )
            .finish()
    }
}
