//! Profiling counters and JIT tier-decision hooks (compiler design §12.8).
//!
//! The hub records per-symbol call counts and side-exit counts. Tier decisions
//! are pure functions of those counters and the configured hot threshold, so
//! the tiering policy is deterministic and testable; the runtime that owns the
//! JIT compilers polls [`ProfileHub::decision_for`] and promotes hot functions
//! to JIT-1.
//!
//! Counters are atomic and registration is serialized, so the hub is safe to
//! share between the executing program and the background compilation thread
//! (§12.8: JIT-1 compiles off the hot path, the program keeps running JIT-0).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Hot threshold used when a JIT session does not configure one.
pub const DEFAULT_HOT_THRESHOLD: u64 = 1000;

/// Compilation tier of one function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// Baseline tier: fast to compile, low optimization (JIT-0).
    Baseline,
    /// Optimized tier reached after promotion (JIT-1).
    Optimized,
}

/// What the tiering policy asks the JIT to do for one function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TierDecision {
    /// Keep executing the current tier.
    Stay,
    /// Compile an optimized instance and swap it in at the next safepoint.
    Promote,
}

/// Counters of one profiled function.
#[derive(Debug)]
pub struct FunctionStats {
    calls: AtomicU64,
    side_exits: AtomicU64,
    optimized: AtomicBool,
}

impl FunctionStats {
    fn new() -> Self {
        Self {
            calls: AtomicU64::new(0),
            side_exits: AtomicU64::new(0),
            optimized: AtomicBool::new(false),
        }
    }

    /// Number of recorded calls.
    #[must_use]
    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }

    /// Number of recorded side exits.
    #[must_use]
    pub fn side_exits(&self) -> u64 {
        self.side_exits.load(Ordering::Relaxed)
    }

    /// Whether an optimized instance has been installed.
    #[must_use]
    pub fn is_optimized(&self) -> bool {
        self.optimized.load(Ordering::Relaxed)
    }
}

/// Shared profiling state of one JIT session.
#[derive(Debug)]
pub struct ProfileHub {
    threshold: AtomicU64,
    functions: Mutex<BTreeMap<String, Arc<FunctionStats>>>,
}

impl ProfileHub {
    /// Creates a hub whose hot threshold is `threshold` calls.
    #[must_use]
    pub fn new(threshold: u64) -> Self {
        Self {
            threshold: AtomicU64::new(threshold.max(1)),
            functions: Mutex::new(BTreeMap::new()),
        }
    }

    /// Updates the hot threshold; already-promoted functions stay promoted.
    pub fn set_hot_threshold(&self, threshold: u64) {
        self.threshold.store(threshold.max(1), Ordering::Relaxed);
    }

    /// Current hot threshold in calls.
    #[must_use]
    pub fn hot_threshold(&self) -> u64 {
        self.threshold.load(Ordering::Relaxed)
    }

    /// Records one call of `symbol` and returns its counters.
    pub fn record_call(&self, symbol: &str) -> Arc<FunctionStats> {
        let stats = self.entry(symbol);
        stats.calls.fetch_add(1, Ordering::Relaxed);
        stats
    }

    /// Records one side exit of `symbol` (§12.4: side exits feed back into the
    /// specialization policy so a failing guard is not retried blindly).
    pub fn record_side_exit(&self, symbol: &str) {
        self.entry(symbol)
            .side_exits
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Marks `symbol` as optimized; returns `true` when this call performed
    /// the transition, so only one compile job is scheduled per function.
    pub fn mark_optimized(&self, symbol: &str) -> bool {
        !self.entry(symbol).optimized.swap(true, Ordering::AcqRel)
    }

    /// Clears every counter and promotion mark.
    ///
    /// A fresh JIT session starts from an empty table; in-flight hits of a
    /// previous session are counted against the new table, so sessions
    /// register their symbols before the program starts.
    pub fn reset(&self) {
        self.functions
            .lock()
            .expect("profile registry poisoned")
            .clear();
    }

    /// Counters of `symbol`, if it has been recorded at least once.
    #[must_use]
    pub fn stats(&self, symbol: &str) -> Option<Arc<FunctionStats>> {
        self.functions
            .lock()
            .expect("profile registry poisoned")
            .get(symbol)
            .cloned()
    }

    /// Tier decision for `symbol` under the current threshold.
    ///
    /// A function is promoted once its call count reaches the threshold and no
    /// optimized instance exists yet. Side exits do not lower the call count;
    /// they are recorded for the specialization report (§12.8).
    #[must_use]
    pub fn decision_for(&self, symbol: &str) -> TierDecision {
        let threshold = self.hot_threshold();
        match self.stats(symbol) {
            Some(stats) if !stats.is_optimized() && stats.calls() >= threshold => {
                TierDecision::Promote
            }
            _ => TierDecision::Stay,
        }
    }

    /// Symbols that reached the hot threshold, sorted by name.
    #[must_use]
    pub fn hot_candidates(&self) -> Vec<String> {
        let threshold = self.hot_threshold();
        let functions = self.functions.lock().expect("profile registry poisoned");
        functions
            .iter()
            .filter(|(_, stats)| !stats.is_optimized() && stats.calls() >= threshold)
            .map(|(name, _)| name.clone())
            .collect()
    }

    fn entry(&self, symbol: &str) -> Arc<FunctionStats> {
        let mut functions = self.functions.lock().expect("profile registry poisoned");
        Arc::clone(
            functions
                .entry(symbol.to_owned())
                .or_insert_with(|| Arc::new(FunctionStats::new())),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_accumulate_per_symbol() {
        let hub = ProfileHub::new(10);
        hub.record_call("main");
        hub.record_call("main");
        hub.record_call("helper");
        assert_eq!(hub.stats("main").expect("recorded").calls(), 2);
        assert_eq!(hub.stats("helper").expect("recorded").calls(), 1);
        assert!(hub.stats("missing").is_none());
    }

    #[test]
    fn threshold_promotes_once() {
        let hub = ProfileHub::new(3);
        assert_eq!(hub.decision_for("f"), TierDecision::Stay);
        for _ in 0..3 {
            hub.record_call("f");
        }
        assert_eq!(hub.decision_for("f"), TierDecision::Promote);
        assert!(hub.mark_optimized("f"), "first transition wins");
        assert!(!hub.mark_optimized("f"), "second transition is a no-op");
        assert_eq!(hub.decision_for("f"), TierDecision::Stay);
        assert!(hub.hot_candidates().is_empty());
    }

    #[test]
    fn hot_candidates_are_sorted_and_exclude_optimized() {
        let hub = ProfileHub::new(2);
        for name in ["zeta", "alpha", "beta"] {
            hub.record_call(name);
            hub.record_call(name);
        }
        hub.mark_optimized("beta");
        assert_eq!(hub.hot_candidates(), vec!["alpha", "zeta"]);
    }

    #[test]
    fn side_exits_are_counted_without_promoting() {
        let hub = ProfileHub::new(1);
        hub.record_side_exit("g");
        let stats = hub.stats("g").expect("recorded");
        assert_eq!(stats.side_exits(), 1);
        assert_eq!(stats.calls(), 0);
        assert_eq!(hub.decision_for("g"), TierDecision::Stay);
    }

    #[test]
    fn reset_clears_counters_and_promotions() {
        let hub = ProfileHub::new(2);
        hub.record_call("f");
        hub.record_call("f");
        hub.mark_optimized("f");
        hub.reset();
        assert!(hub.stats("f").is_none());
        assert!(hub.hot_candidates().is_empty());
        hub.record_call("f");
        assert_eq!(hub.decision_for("f"), TierDecision::Stay);
    }

    #[test]
    fn threshold_never_collapses_to_zero() {
        let hub = ProfileHub::new(0);
        assert_eq!(hub.hot_threshold(), 1);
        hub.set_hot_threshold(0);
        assert_eq!(hub.hot_threshold(), 1);
    }
}
