//! Demand-driven query engine skeleton (compiler design §4.2).
//!
//! Queries are keyed by their content: [`db::QueryKey`] joins the query kind
//! with a digest of the [`db::QueryContext`] (toolchain, target, configuration
//! tags, profile, dependency digests) and the input digests, so two queries
//! with equal keys must produce equal outputs (§4.4). The database memoizes
//! output hashes and diagnostics, tracks dependency edges, and supports
//! invalidation: changing an input removes exactly the entries that
//! (transitively) depend on it, and eviction keeps heavy results
//! (MIR, diagnostics) bounded while summary hashes stay resident (§4.3).
//!
//! The driver pipeline is still a single pass, so nothing consumes the
//! database yet; it is exercised by its tests and lands in the pipeline with
//! the incremental/LSP stage. [`hash`] is already shared by the JIT cache and
//! the `coral` build cache.

pub mod db;
pub mod hash;

pub use db::{OutputClass, QueryContext, QueryDb, QueryEntry, QueryKey, QueryKind};
pub use hash::{Hasher, fnv1a};
