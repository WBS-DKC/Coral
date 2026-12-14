//! Memoization table of one compilation session (compiler design §4.2).
//!
//! The database stores, per query key, the output hash, the cached
//! diagnostics, the dependency edges and an eviction class. It does not store
//! the typed artifacts themselves: callers keep those beside their own state
//! and use the key as the cache identity.

use std::collections::{BTreeMap, BTreeSet};

use coralc_diag::Diagnostic;

use crate::hash::Hasher;

/// One query of the design §4.2 query table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QueryKind {
    /// `parse_file`: AST and syntax diagnostics.
    ParseFile,
    /// `cfg_expand`: AST trimmed by the configuration tag set.
    CfgExpand,
    /// `expand_macros`: macro-expanded AST plus expansion trace.
    ExpandMacros,
    /// `lower_hir`: HIR lowering.
    LowerHir,
    /// `collect_items`: item tables and namespaces.
    CollectItems,
    /// `resolve`: resolved HIR.
    Resolve,
    /// `typeck_signature`: signatures, constraints and contracts.
    TypeckSignature,
    /// `typeck_body`: typed function bodies and diagnostics.
    TypeckBody,
    /// `build_mir`: generic MIR.
    BuildMir,
    /// `borrowck`: annotated MIR and diagnostics.
    Borrowck,
    /// `device_check`: device diagnostics.
    DeviceCheck,
    /// `tag_check`: tag diagnostics and summaries.
    TagCheck,
    /// `mono_instance`: monomorphized instances.
    MonoInstance,
    /// `mir_opt`: optimized MonoMIR plus the optimization report.
    MirOpt,
    /// `partition`: codegen units and backend assignments.
    Partition,
    /// `codegen_unit`: object files and cache entries.
    CodegenUnit,
}

impl QueryKind {
    /// Every query of the table, in specification order.
    pub const ALL: [Self; 16] = [
        Self::ParseFile,
        Self::CfgExpand,
        Self::ExpandMacros,
        Self::LowerHir,
        Self::CollectItems,
        Self::Resolve,
        Self::TypeckSignature,
        Self::TypeckBody,
        Self::BuildMir,
        Self::Borrowck,
        Self::DeviceCheck,
        Self::TagCheck,
        Self::MonoInstance,
        Self::MirOpt,
        Self::Partition,
        Self::CodegenUnit,
    ];

    /// The spelling used by the design query table (`parse_file`, …).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::ParseFile => "parse_file",
            Self::CfgExpand => "cfg_expand",
            Self::ExpandMacros => "expand_macros",
            Self::LowerHir => "lower_hir",
            Self::CollectItems => "collect_items",
            Self::Resolve => "resolve",
            Self::TypeckSignature => "typeck_signature",
            Self::TypeckBody => "typeck_body",
            Self::BuildMir => "build_mir",
            Self::Borrowck => "borrowck",
            Self::DeviceCheck => "device_check",
            Self::TagCheck => "tag_check",
            Self::MonoInstance => "mono_instance",
            Self::MirOpt => "mir_opt",
            Self::Partition => "partition",
            Self::CodegenUnit => "codegen_unit",
        }
    }
}

/// Cacheable dimensions of a query context (§4.2: toolchain version, target
/// triple, configuration tag set, profile and dependency digest).
#[derive(Clone, Debug, Default)]
pub struct QueryContext {
    /// Toolchain identity (compiler version and backend versions).
    pub toolchain: String,
    /// Target triple, or `host`.
    pub target: String,
    /// Active configuration tag set.
    pub config: String,
    /// Build profile (for example `dev` or `release`).
    pub profile: String,
    /// Digest of the dependency summaries.
    pub dependencies: u64,
}

impl QueryContext {
    /// Creates an empty context.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the toolchain identity.
    #[must_use]
    pub fn with_toolchain(mut self, toolchain: impl Into<String>) -> Self {
        self.toolchain = toolchain.into();
        self
    }

    /// Sets the target triple.
    #[must_use]
    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        self.target = target.into();
        self
    }

    /// Sets the configuration tag set.
    #[must_use]
    pub fn with_config(mut self, config: impl Into<String>) -> Self {
        self.config = config.into();
        self
    }

    /// Sets the build profile.
    #[must_use]
    pub fn with_profile(mut self, profile: impl Into<String>) -> Self {
        self.profile = profile.into();
        self
    }

    /// Sets the dependency digest.
    #[must_use]
    pub fn with_dependencies(mut self, dependencies: u64) -> Self {
        self.dependencies = dependencies;
        self
    }

    /// Digest of every context component (length-prefixed, so components
    /// cannot run into each other).
    #[must_use]
    pub fn digest(&self) -> u64 {
        let mut hasher = Hasher::new();
        hasher.write_framed(self.toolchain.as_bytes());
        hasher.write_framed(self.target.as_bytes());
        hasher.write_framed(self.config.as_bytes());
        hasher.write_framed(self.profile.as_bytes());
        hasher.write_framed(&self.dependencies.to_le_bytes());
        hasher.finish()
    }
}

/// Identity of one query: the kind joined with the context and input digests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct QueryKey {
    kind: QueryKind,
    hash: u64,
}

impl QueryKey {
    /// Joins the kind with the context digest and the input digests.
    ///
    /// The inputs are fixed-width `u64` digests, so their concatenation is
    /// unambiguous and input order is significant.
    #[must_use]
    pub fn new(kind: QueryKind, context: u64, inputs: &[u64]) -> Self {
        let mut hasher = Hasher::new();
        hasher.write_framed(kind.name().as_bytes());
        hasher.write(&context.to_le_bytes());
        for input in inputs {
            hasher.write(&input.to_le_bytes());
        }
        Self {
            kind,
            hash: hasher.finish(),
        }
    }

    /// Returns the query kind.
    #[must_use]
    pub fn kind(self) -> QueryKind {
        self.kind
    }

    /// Returns the content digest.
    #[must_use]
    pub fn hash(self) -> u64 {
        self.hash
    }
}

/// Eviction class of a cached result.
///
/// Summaries and hashes stay resident for the session; MIR and diagnostics
/// are heavy and may be evicted under memory pressure (§4.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputClass {
    /// Never evicted.
    Pinned,
    /// Eligible for oldest-first eviction.
    Heavy,
}

/// One memoized query result.
#[derive(Debug)]
pub struct QueryEntry {
    output_hash: u64,
    diagnostics: Vec<Diagnostic>,
    deps: Vec<QueryKey>,
    class: OutputClass,
    inserted: u64,
}

impl QueryEntry {
    /// Returns the content hash of the query output.
    #[must_use]
    pub fn output_hash(&self) -> u64 {
        self.output_hash
    }

    /// Returns the cached diagnostics, in their stored (stable) order.
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Returns the dependency edges.
    #[must_use]
    pub fn deps(&self) -> &[QueryKey] {
        &self.deps
    }

    /// Returns the eviction class.
    #[must_use]
    pub fn class(&self) -> OutputClass {
        self.class
    }
}

/// Memoization table of one compilation session.
#[derive(Debug, Default)]
pub struct QueryDb {
    entries: BTreeMap<QueryKey, QueryEntry>,
    sequence: u64,
}

impl QueryDb {
    /// Creates an empty database.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of cached entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns whether no entry is cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns whether `key` is cached.
    #[must_use]
    pub fn contains(&self, key: &QueryKey) -> bool {
        self.entries.contains_key(key)
    }

    /// Returns the entry of `key`.
    #[must_use]
    pub fn get(&self, key: &QueryKey) -> Option<&QueryEntry> {
        self.entries.get(key)
    }

    /// Records the result of `key`, replacing any stale entry with an equal
    /// key. The dependency edges are deduplicated but keep their order.
    pub fn insert(
        &mut self,
        key: QueryKey,
        output_hash: u64,
        diagnostics: Vec<Diagnostic>,
        deps: impl IntoIterator<Item = QueryKey>,
        class: OutputClass,
    ) {
        let mut seen = BTreeSet::new();
        let deps = deps
            .into_iter()
            .filter(|dep| seen.insert(*dep))
            .collect::<Vec<_>>();
        self.sequence += 1;
        self.entries.insert(
            key,
            QueryEntry {
                output_hash,
                diagnostics,
                deps,
                class,
                inserted: self.sequence,
            },
        );
    }

    /// Removes `changed` keys and every entry that transitively depends on
    /// them; returns the number of removed entries.
    ///
    /// Propagation iterates to a fixpoint, so dependency order does not
    /// matter, and every step walks the `BTreeMap` deterministically.
    pub fn invalidate(&mut self, changed: &[QueryKey]) -> usize {
        let changed: BTreeSet<QueryKey> = changed.iter().copied().collect();
        let mut removed: BTreeSet<QueryKey> = self
            .entries
            .keys()
            .filter(|key| changed.contains(key))
            .copied()
            .collect();
        loop {
            let mut grew = false;
            for (key, entry) in &self.entries {
                if removed.contains(key) {
                    continue;
                }
                if entry
                    .deps
                    .iter()
                    .any(|dep| changed.contains(dep) || removed.contains(dep))
                {
                    removed.insert(*key);
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        removed
            .iter()
            .filter(|key| self.entries.remove(key).is_some())
            .count()
    }

    /// Evicts the oldest `Heavy` entries until at most `max_heavy` remain.
    ///
    /// `Pinned` entries are never evicted. Returns the number of removed
    /// entries.
    pub fn evict_heavy(&mut self, max_heavy: usize) -> usize {
        let mut heavy = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.class == OutputClass::Heavy)
            .map(|(key, entry)| (entry.inserted, *key))
            .collect::<Vec<_>>();
        if heavy.len() <= max_heavy {
            return 0;
        }
        heavy.sort_by_key(|&(inserted, key)| (inserted, key));
        let remove_count = heavy.len() - max_heavy;
        for (_, key) in heavy.into_iter().take(remove_count) {
            self.entries.remove(&key);
        }
        remove_count
    }

    /// Iterates over every cached diagnostic in deterministic key order.
    ///
    /// Diagnostics are cached as query outputs so an incremental session can
    /// re-report errors in a stable order (§4.2).
    pub fn diagnostics(&self) -> impl Iterator<Item = &Diagnostic> {
        self.entries
            .values()
            .flat_map(|entry| entry.diagnostics.iter())
    }
}

#[cfg(test)]
mod tests {
    use coralc_diag::Diagnostic;
    use coralc_span::{FileId, Span};

    use super::*;

    fn context() -> u64 {
        QueryContext::new()
            .with_toolchain("coralc 0.1.0")
            .with_target("host")
            .digest()
    }

    fn key(kind: QueryKind, input: u64) -> QueryKey {
        QueryKey::new(kind, context(), &[input])
    }

    fn diagnostic(code: &str, message_id: &str, offset: u32) -> Diagnostic {
        Diagnostic::error(code, message_id, Span::empty(FileId::new(0), offset))
    }

    #[test]
    fn kind_names_match_the_design_table() {
        let names = QueryKind::ALL.map(QueryKind::name);
        assert_eq!(
            names,
            [
                "parse_file",
                "cfg_expand",
                "expand_macros",
                "lower_hir",
                "collect_items",
                "resolve",
                "typeck_signature",
                "typeck_body",
                "build_mir",
                "borrowck",
                "device_check",
                "tag_check",
                "mono_instance",
                "mir_opt",
                "partition",
                "codegen_unit",
            ]
        );
    }

    #[test]
    fn keys_join_kind_context_and_inputs() {
        let inputs = [7u64, 9];
        let base = QueryKey::new(QueryKind::TypeckBody, context(), &inputs);
        assert_eq!(
            base,
            QueryKey::new(QueryKind::TypeckBody, context(), &inputs)
        );
        assert_ne!(base, QueryKey::new(QueryKind::BuildMir, context(), &inputs));
        assert_ne!(
            base,
            QueryKey::new(QueryKind::TypeckBody, context() + 1, &inputs)
        );
        assert_ne!(
            base,
            QueryKey::new(QueryKind::TypeckBody, context(), &[9, 7]),
            "input order is significant"
        );
        assert_ne!(
            base,
            QueryKey::new(QueryKind::TypeckBody, context(), &[7]),
            "truncating an input changes the key"
        );
    }

    #[test]
    fn equal_keys_return_the_memoized_entry() {
        let mut db = QueryDb::new();
        assert!(db.get(&key(QueryKind::ParseFile, 1)).is_none());
        db.insert(
            key(QueryKind::ParseFile, 1),
            0xabc,
            Vec::new(),
            [],
            OutputClass::Pinned,
        );
        let entry = db.get(&key(QueryKind::ParseFile, 1)).expect("cached");
        assert_eq!(entry.output_hash(), 0xabc);
        assert_eq!(db.len(), 1);
        db.insert(
            key(QueryKind::ParseFile, 1),
            0xdef,
            Vec::new(),
            [],
            OutputClass::Pinned,
        );
        assert_eq!(
            db.get(&key(QueryKind::ParseFile, 1))
                .expect("replaced")
                .output_hash(),
            0xdef
        );
        assert_eq!(db.len(), 1, "an equal key replaces the stale entry");
    }

    #[test]
    fn invalidation_removes_transitive_dependents() {
        let mut db = QueryDb::new();
        let parse = key(QueryKind::ParseFile, 1);
        let signature = key(QueryKind::TypeckSignature, 2);
        let body = key(QueryKind::TypeckBody, 3);
        let mir = key(QueryKind::BuildMir, 4);
        let side = key(QueryKind::TagCheck, 5);
        db.insert(parse, 1, Vec::new(), [], OutputClass::Pinned);
        db.insert(signature, 2, Vec::new(), [parse], OutputClass::Pinned);
        db.insert(body, 3, Vec::new(), [signature], OutputClass::Heavy);
        db.insert(mir, 4, Vec::new(), [body], OutputClass::Heavy);
        db.insert(side, 5, Vec::new(), [], OutputClass::Pinned);
        assert_eq!(db.invalidate(&[parse]), 4);
        assert!(db.contains(&side), "an unrelated branch survives");
        assert_eq!(db.len(), 1);
    }

    #[test]
    fn invalidation_covers_dependencies_on_never_stored_keys() {
        let mut db = QueryDb::new();
        let missing = key(QueryKind::CollectItems, 6);
        let body = key(QueryKind::TypeckBody, 7);
        db.insert(body, 8, Vec::new(), [missing], OutputClass::Heavy);
        assert_eq!(db.invalidate(&[missing]), 1);
        assert!(db.is_empty());
    }

    #[test]
    fn eviction_removes_the_oldest_heavy_entries_first() {
        let mut db = QueryDb::new();
        let pinned = key(QueryKind::ParseFile, 1);
        let first = key(QueryKind::BuildMir, 2);
        let second = key(QueryKind::BuildMir, 3);
        db.insert(pinned, 1, Vec::new(), [], OutputClass::Pinned);
        db.insert(first, 2, Vec::new(), [], OutputClass::Heavy);
        db.insert(second, 3, Vec::new(), [], OutputClass::Heavy);
        assert_eq!(db.evict_heavy(2), 0, "within the limit nothing is evicted");
        db.insert(
            key(QueryKind::BuildMir, 4),
            4,
            Vec::new(),
            [],
            OutputClass::Heavy,
        );
        assert_eq!(db.evict_heavy(1), 2, "oldest heavy entries go first");
        assert!(db.contains(&pinned), "pinned entries stay resident");
        assert!(db.contains(&key(QueryKind::BuildMir, 4)));
    }

    #[test]
    fn diagnostics_keep_a_deterministic_order() {
        let mut db = QueryDb::new();
        let early = key(QueryKind::TypeckBody, 1);
        let late = key(QueryKind::Borrowck, 2);
        db.insert(
            early,
            1,
            vec![
                diagnostic("E-TY-002", "ty.type_mismatch", 4),
                diagnostic("E-TY-003", "ty.unknown_name", 8),
            ],
            [],
            OutputClass::Heavy,
        );
        db.insert(
            late,
            2,
            vec![diagnostic("E-BORROW-001", "borrow.conflict", 2)],
            [],
            OutputClass::Heavy,
        );
        let first = db
            .diagnostics()
            .map(|d| d.code.as_str().to_owned())
            .collect::<Vec<_>>();
        let second = db
            .diagnostics()
            .map(|d| d.code.as_str().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(first, second, "re-reporting from the cache is stable");
        assert_eq!(first.len(), 3);
        assert_eq!(first[0], "E-TY-002", "each entry keeps its stored order");
        assert_eq!(first[1], "E-TY-003");
        assert_eq!(
            first[2], "E-BORROW-001",
            "entry order follows the key order"
        );
    }

    #[test]
    fn a_body_edit_only_invalidates_the_affected_function() {
        // Two functions share a context; editing `f`'s body only re-keys the
        // queries rooted at the file text and at `f`'s body, while the
        // header-derived queries (and `g`'s whole chain) stay cached (§18.1
        // M7: 单函数修改只重查受影响函数).
        let mut db = QueryDb::new();
        let parse_before = key(QueryKind::ParseFile, 0x10);
        let header_f = QueryKey::new(QueryKind::CollectItems, context(), &[0x21]);
        let header_g = QueryKey::new(QueryKind::CollectItems, context(), &[0x22]);
        let signature_f = QueryKey::new(QueryKind::TypeckSignature, context(), &[0x21]);
        let signature_g = QueryKey::new(QueryKind::TypeckSignature, context(), &[0x22]);
        let body_f_before = QueryKey::new(QueryKind::TypeckBody, context(), &[0x31, 0x21]);
        let body_g = QueryKey::new(QueryKind::TypeckBody, context(), &[0x32, 0x22]);
        let mir_f_before = QueryKey::new(QueryKind::BuildMir, context(), &[0x41]);
        db.insert(parse_before, 1, Vec::new(), [], OutputClass::Pinned);
        db.insert(header_f, 2, Vec::new(), [], OutputClass::Pinned);
        db.insert(header_g, 3, Vec::new(), [], OutputClass::Pinned);
        db.insert(signature_f, 4, Vec::new(), [header_f], OutputClass::Pinned);
        db.insert(signature_g, 5, Vec::new(), [header_g], OutputClass::Pinned);
        db.insert(
            body_f_before,
            6,
            Vec::new(),
            [signature_f],
            OutputClass::Heavy,
        );
        db.insert(body_g, 7, Vec::new(), [signature_g], OutputClass::Heavy);
        db.insert(
            mir_f_before,
            8,
            Vec::new(),
            [body_f_before],
            OutputClass::Heavy,
        );
        // The edit re-keys the parse output and `f`s body; the headers (and
        // therefore the signatures) are unchanged.
        let removed = db.invalidate(&[parse_before, body_f_before]);
        assert_eq!(removed, 3, "only the file text and f's body/MIR chain go");
        assert!(
            db.contains(&signature_f),
            "headers are unaffected by body edits"
        );
        assert!(db.contains(&signature_g));
        assert!(db.contains(&body_g), "g's body is not re-queried");
    }
}
