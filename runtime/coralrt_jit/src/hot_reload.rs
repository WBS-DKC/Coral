//! Hot-reload controller (compiler design §12.6).
//!
//! A module instance is a [`ModuleVersion`]: a version number, layout and
//! dependency hashes, and the addresses of its exports. [`HotReloader::commit`]
//! validates the new instance against the committed one (stale versions,
//! incompatible layouts and narrowed export sets are rejected and the old
//! module keeps serving — the rollback requirement of §12.6), then swaps every
//! export through the registry at a safepoint.
//!
//! Safepoints are explicit: the runtime wraps calls into reloadable code in
//! [`HotReloader::enter`] guards. A commit requested while calls are active is
//! parked as pending and applied when the last guard exits, so executing code
//! is never released under a running frame. [`HotReloader::rollback`] restores
//! the previous version through the same path and refuses while guards are live.
//!
//! The exclusion is a lock, not a counter: each guard holds a read lock of the
//! safepoint [`RwLock`] for its whole call and every swap takes that lock
//! uniquely, so a swap can never publish between "no call is active" and the
//! first target write. Swaps use `try_write` only — never a blocking write — so
//! a guard can neither deadlock nor wait on a swap: a contention loser keeps
//! its version parked and the next guard exit (or the next commit) retries.

use std::collections::BTreeMap;
use std::sync::RwLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::registry::{Registry, RegistryError};

/// One committed or staged module instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleVersion {
    /// Monotonic version number of the module.
    pub version: u64,
    /// Hash of every type layout visible across the module boundary.
    pub layout_hash: u64,
    /// Digest of the inlined/generic dependencies of the module.
    pub dependency_hash: u64,
    /// Exported symbol to code address.
    pub exports: BTreeMap<String, usize>,
}

/// Result of a commit request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitOutcome {
    /// The new version is live.
    Committed {
        /// Version that became live.
        version: u64,
    },
    /// Active calls kept the swap back; it applies when the last safepoint
    /// guard exits.
    Deferred {
        /// Version waiting to become live.
        version: u64,
        /// Calls active at request time.
        active_calls: usize,
    },
}

/// Rejection of a commit or rollback.
#[derive(Debug, thiserror::Error)]
pub enum HotReloadError {
    /// The new version is not newer than the pending or committed one.
    #[error("module version {new} is not newer than {current}")]
    StaleVersion {
        /// Current (or pending) version.
        current: u64,
        /// Rejected version.
        new: u64,
    },
    /// Type layouts changed across the module boundary; a hot swap would
    /// misinterpret data, so a restart or full rebuild is required (§12.6).
    #[error("module layout changed (committed {expected:#x}, new {found:#x}); restart required")]
    LayoutIncompatible {
        /// Layout hash of the committed version.
        expected: u64,
        /// Layout hash of the rejected version.
        found: u64,
    },
    /// The new version stops exporting a symbol the old one exported.
    #[error("module no longer exports `{name}`; interface narrowing requires a restart")]
    MissingExport {
        /// Symbol that disappeared.
        name: String,
    },
    /// A registry bind failed while applying a version.
    #[error(transparent)]
    Registry(#[from] RegistryError),
    /// Rollback was requested without a previous version.
    #[error("no previous module version to roll back to")]
    NoPrevious,
    /// No safepoint: a call is inside reloadable code, or another swap is in
    /// progress, so publishing now would run under a live frame. Retry once the
    /// guards have exited (§12.6).
    #[error("no safepoint: {active_calls} call(s) are inside reloadable code")]
    NoSafepoint {
        /// Calls inside reloadable code at the attempt.
        active_calls: usize,
    },
    /// A holder of the controller lock panicked.
    #[error("the hot-reload controller is poisoned")]
    Poisoned,
}

#[derive(Debug, Default)]
struct ReloadState {
    committed: Option<ModuleVersion>,
    previous: Option<ModuleVersion>,
    pending: Option<ModuleVersion>,
    /// Why the last parked swap failed; parked versions are retried, so the
    /// first failure is the one worth reporting.
    failure: Option<String>,
}

/// Versioned module swapper with safepoint-aware commits.
#[derive(Debug)]
pub struct HotReloader {
    registry: Registry,
    state: Mutex<ReloadState>,
    /// Held uniquely by every swap and shared by every call into reloadable
    /// code, so a swap and an in-flight call cannot overlap (§12.6).
    safepoints: RwLock<()>,
    active_calls: AtomicUsize,
}

impl HotReloader {
    /// Creates a controller swapping exports through `registry`.
    #[must_use]
    pub fn new(registry: Registry) -> Self {
        Self {
            registry,
            state: Mutex::new(ReloadState::default()),
            safepoints: RwLock::new(()),
            active_calls: AtomicUsize::new(0),
        }
    }

    /// The registry shared with the loader.
    #[must_use]
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// Registers a call into reloadable code; the swap is deferred until every
    /// guard has exited.
    ///
    /// A nested guard waits for a swap already in progress instead of running
    /// beside it, which is why holding one across a commit defers that commit.
    #[must_use]
    pub fn enter(&self) -> SafepointGuard<'_> {
        let reading = self
            .safepoints
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.active_calls.fetch_add(1, Ordering::AcqRel);
        SafepointGuard {
            reloader: self,
            reading: Some(reading),
        }
    }

    /// Calls currently inside reloadable code.
    #[must_use]
    pub fn active_calls(&self) -> usize {
        self.active_calls.load(Ordering::Acquire)
    }

    /// Why the last parked swap failed, if it has not succeeded since.
    ///
    /// # Errors
    ///
    /// Returns [`HotReloadError::Poisoned`] after an earlier panic.
    pub fn apply_failure(&self) -> Result<Option<String>, HotReloadError> {
        Ok(self.lock()?.failure.clone())
    }

    /// Version currently serving calls.
    ///
    /// # Errors
    ///
    /// Returns [`HotReloadError::Poisoned`] after an earlier panic.
    pub fn committed_version(&self) -> Result<Option<u64>, HotReloadError> {
        Ok(self
            .lock()?
            .committed
            .as_ref()
            .map(|version| version.version))
    }

    /// Version waiting for a safepoint, if any.
    ///
    /// # Errors
    ///
    /// Returns [`HotReloadError::Poisoned`] after an earlier panic.
    pub fn pending_version(&self) -> Result<Option<u64>, HotReloadError> {
        Ok(self.lock()?.pending.as_ref().map(|version| version.version))
    }

    /// Version kept for rollback, if any.
    ///
    /// # Errors
    ///
    /// Returns [`HotReloadError::Poisoned`] after an earlier panic.
    pub fn previous_version(&self) -> Result<Option<u64>, HotReloadError> {
        Ok(self
            .lock()?
            .previous
            .as_ref()
            .map(|version| version.version))
    }

    /// Validates and applies `new` at an implicit safepoint.
    ///
    /// A failing validation leaves the committed version untouched — the
    /// compiler that produced `new` already kept the diagnostic and old module
    /// alive; this call only performs the runtime half of that contract. A swap
    /// that cannot take the safepoint is parked as pending instead and applied
    /// by the last guard to exit; a parked version replaced by a newer commit
    /// never applies.
    ///
    /// # Errors
    ///
    /// Returns [`HotReloadError::StaleVersion`],
    /// [`HotReloadError::LayoutIncompatible`], [`HotReloadError::MissingExport`]
    /// or [`HotReloadError::Registry`] for a rejected version.
    pub fn commit(&self, new: ModuleVersion) -> Result<CommitOutcome, HotReloadError> {
        let mut state = self.lock()?;
        validate(&state, &new)?;
        let Some(_safepoint) = self.take_safepoint() else {
            let version = new.version;
            let active_calls = self.active_calls();
            state.pending = Some(new);
            return Ok(CommitOutcome::Deferred {
                version,
                active_calls,
            });
        };
        let version = new.version;
        self.swap(&mut state, new)?;
        Ok(CommitOutcome::Committed { version })
    }

    /// Restores the previous version through the registry.
    ///
    /// A parked newer version is dropped: keeping it would undo the rollback at
    /// the next safepoint.
    ///
    /// # Errors
    ///
    /// Returns [`HotReloadError::NoPrevious`] when nothing was superseded,
    /// [`HotReloadError::NoSafepoint`] while calls are inside reloadable code,
    /// [`HotReloadError::Poisoned`] after a panic, and
    /// [`HotReloadError::Registry`] when a bind fails; in the failing-bind case
    /// the state is unchanged.
    pub fn rollback(&self) -> Result<u64, HotReloadError> {
        let mut state = self.lock()?;
        let Some(previous) = state.previous.clone() else {
            return Err(HotReloadError::NoPrevious);
        };
        let Some(_safepoint) = self.take_safepoint() else {
            return Err(HotReloadError::NoSafepoint {
                active_calls: self.active_calls(),
            });
        };
        let rolled_back_to = previous.version;
        self.swap(&mut state, previous)?;
        state.pending = None;
        Ok(rolled_back_to)
    }

    /// Takes the swap side of the safepoint, or `None` when a call is inside
    /// reloadable code. Never blocks, so it cannot deadlock against a guard held
    /// by the same thread.
    fn take_safepoint(&self) -> Option<std::sync::RwLockWriteGuard<'_, ()>> {
        match self.safepoints.try_write() {
            Ok(guard) => Some(guard),
            // A panic while the lock was held cannot corrupt the unit payload.
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    /// Applies a parked commit once no calls are active.
    fn leave(&self) {
        self.active_calls.fetch_sub(1, Ordering::AcqRel);
        let Ok(mut state) = self.lock() else {
            return;
        };
        let Some(pending) = state.pending.clone() else {
            return;
        };
        if self.active_calls() != 0 {
            return;
        }
        let Some(_safepoint) = self.take_safepoint() else {
            return;
        };
        if let Err(error) = self.swap(&mut state, pending)
            && state.failure.is_none()
        {
            state.failure = Some(error.to_string());
        }
    }

    /// Publishes `new` as the committed version at a held safepoint.
    fn swap(&self, state: &mut ReloadState, new: ModuleVersion) -> Result<(), HotReloadError> {
        let registry = &self.registry;
        self.publish(state, new, &|symbol, address| {
            registry.bind(symbol, address).map(|_| ())
        })
    }

    /// Writes every export target of `new` through `bind`, undoing them all if
    /// one fails.
    ///
    /// The swap is all-or-nothing: each trampoline the new interface needs is
    /// created beforehand, so no allocation can fail between two target writes,
    /// and a failure restores the targets recorded up front. `pending` is
    /// cleared because the version it held is superseded by `new`.
    fn publish(
        &self,
        state: &mut ReloadState,
        new: ModuleVersion,
        bind: &dyn Fn(&str, usize) -> Result<(), RegistryError>,
    ) -> Result<(), HotReloadError> {
        for symbol in new.exports.keys() {
            self.registry.reserve(symbol)?;
        }
        let recorded: Vec<(String, usize)> = new
            .exports
            .keys()
            .filter_map(|symbol| {
                self.registry
                    .target(symbol)
                    .map(|target| (symbol.clone(), target))
            })
            .collect();
        for (symbol, address) in &new.exports {
            if let Err(error) = bind(symbol, *address) {
                for (symbol, target) in &recorded {
                    let _ = bind(symbol, *target);
                }
                return Err(error.into());
            }
        }
        let superseded = state.committed.replace(new);
        if let Some(superseded) = superseded {
            state.previous = Some(superseded);
        }
        state.pending = None;
        state.failure = None;
        Ok(())
    }

    fn lock(&self) -> Result<MutexGuard<'_, ReloadState>, HotReloadError> {
        self.state.lock().map_err(|_| HotReloadError::Poisoned)
    }
}

/// Guard of one call into reloadable code; dropping it re-checks for a parked
/// commit.
#[derive(Debug)]
pub struct SafepointGuard<'a> {
    reloader: &'a HotReloader,
    /// `None` once the safepoint has been handed back, which is what lets the
    /// last exiting guard retry a parked swap without holding the lock twice.
    reading: Option<std::sync::RwLockReadGuard<'a, ()>>,
}

impl Drop for SafepointGuard<'_> {
    fn drop(&mut self) {
        self.reading = None;
        self.reloader.leave();
    }
}

fn validate(state: &ReloadState, new: &ModuleVersion) -> Result<(), HotReloadError> {
    let baseline = state.pending.as_ref().or(state.committed.as_ref());
    let Some(current) = baseline else {
        return Ok(());
    };
    if new.version <= current.version {
        return Err(HotReloadError::StaleVersion {
            current: current.version,
            new: new.version,
        });
    }
    if new.layout_hash != current.layout_hash {
        return Err(HotReloadError::LayoutIncompatible {
            expected: current.layout_hash,
            found: new.layout_hash,
        });
    }
    for name in current.exports.keys() {
        if !new.exports.contains_key(name) {
            return Err(HotReloadError::MissingExport { name: name.clone() });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn v1() -> i32 {
        1
    }

    extern "C" fn v2() -> i32 {
        2
    }

    extern "C" fn v3() -> i32 {
        3
    }

    fn module(version: u64, layout: u64, address: usize) -> ModuleVersion {
        let mut exports = BTreeMap::new();
        exports.insert("tick".to_owned(), address);
        ModuleVersion {
            version,
            layout_hash: layout,
            dependency_hash: 0,
            exports,
        }
    }

    fn call(entry: usize) -> i32 {
        // SAFETY: every module in these tests exports an `extern "C" fn() ->
        // i32` body.
        let function: extern "C" fn() -> i32 = unsafe { std::mem::transmute(entry) };
        function()
    }

    fn entry(reloader: &HotReloader) -> usize {
        reloader.registry().entry("tick").expect("bound")
    }

    #[test]
    fn commit_replaces_exports_and_keeps_history() {
        let reloader = HotReloader::new(Registry::new());
        let outcome = reloader
            .commit(module(1, 0xAA, v1 as *const () as usize))
            .expect("first commit");
        assert_eq!(outcome, CommitOutcome::Committed { version: 1 });
        assert_eq!(call(entry(&reloader)), 1);
        reloader
            .commit(module(2, 0xAA, v2 as *const () as usize))
            .expect("second commit");
        assert_eq!(call(entry(&reloader)), 2);
        assert_eq!(reloader.previous_version().expect("state"), Some(1));
        assert_eq!(reloader.rollback().expect("rollback"), 1);
        assert_eq!(call(entry(&reloader)), 1);
        assert_eq!(reloader.previous_version().expect("state"), Some(2));
    }

    #[test]
    fn layout_change_is_rejected_and_old_module_serves() {
        let reloader = HotReloader::new(Registry::new());
        reloader
            .commit(module(1, 0xAA, v1 as *const () as usize))
            .expect("first commit");
        let error = reloader
            .commit(module(2, 0xBB, v2 as *const () as usize))
            .expect_err("layout mismatch");
        assert!(matches!(error, HotReloadError::LayoutIncompatible { .. }));
        assert_eq!(call(entry(&reloader)), 1, "old module keeps serving");
        assert_eq!(reloader.committed_version().expect("state"), Some(1));
    }

    #[test]
    fn stale_version_is_rejected() {
        let reloader = HotReloader::new(Registry::new());
        reloader
            .commit(module(2, 0xAA, v2 as *const () as usize))
            .expect("commit");
        let error = reloader
            .commit(module(2, 0xAA, v3 as *const () as usize))
            .expect_err("stale");
        assert!(matches!(
            error,
            HotReloadError::StaleVersion { current: 2, new: 2 }
        ));
    }

    #[test]
    fn export_narrowing_is_rejected() {
        let reloader = HotReloader::new(Registry::new());
        let mut first = module(1, 0xAA, v1 as *const () as usize);
        first
            .exports
            .insert("draw".to_owned(), v2 as *const () as usize);
        reloader.commit(first).expect("commit");
        let error = reloader
            .commit(module(2, 0xAA, v3 as *const () as usize))
            .expect_err("narrowing");
        assert!(matches!(error, HotReloadError::MissingExport { name } if name == "draw"));
    }

    #[test]
    fn commit_defers_until_the_last_safepoint() {
        let reloader = HotReloader::new(Registry::new());
        reloader
            .commit(module(1, 0xAA, v1 as *const () as usize))
            .expect("first commit");
        {
            let _guard = reloader.enter();
            let outcome = reloader
                .commit(module(2, 0xAA, v2 as *const () as usize))
                .expect("deferred");
            assert_eq!(
                outcome,
                CommitOutcome::Deferred {
                    version: 2,
                    active_calls: 1
                }
            );
            assert_eq!(call(entry(&reloader)), 1, "old code still live");
            assert_eq!(reloader.pending_version().expect("state"), Some(2));
        }
        assert_eq!(call(entry(&reloader)), 2, "swap applied at safepoint");
        assert_eq!(reloader.pending_version().expect("state"), None);
        assert_eq!(reloader.committed_version().expect("state"), Some(2));
    }

    #[test]
    fn rollback_without_history_is_an_error() {
        let reloader = HotReloader::new(Registry::new());
        reloader
            .commit(module(1, 0xAA, v1 as *const () as usize))
            .expect("first commit");
        let error = reloader.rollback().expect_err("no previous");
        assert!(matches!(error, HotReloadError::NoPrevious));
        assert_eq!(call(entry(&reloader)), 1);
    }

    #[test]
    fn rollback_refuses_a_live_guard_and_keeps_the_committed_module() {
        let reloader = HotReloader::new(Registry::new());
        reloader
            .commit(module(1, 0xAA, v1 as *const () as usize))
            .expect("first commit");
        reloader
            .commit(module(2, 0xAA, v2 as *const () as usize))
            .expect("second commit");
        {
            let _guard = reloader.enter();
            reloader
                .commit(module(3, 0xAA, v3 as *const () as usize))
                .expect("parked");
            assert_eq!(reloader.pending_version().expect("state"), Some(3));
            let error = reloader.rollback().expect_err("no safepoint");
            assert!(
                matches!(error, HotReloadError::NoSafepoint { active_calls: 1 }),
                "got {error:?}"
            );
            assert_eq!(call(entry(&reloader)), 2, "committed module keeps serving");
            assert_eq!(reloader.committed_version().expect("state"), Some(2));
        }
        // The parked version applied at the safepoint, so history moved on.
        assert_eq!(reloader.committed_version().expect("state"), Some(3));
        assert_eq!(reloader.pending_version().expect("state"), None);
        assert_eq!(reloader.rollback().expect("rollback"), 2);
        assert_eq!(call(entry(&reloader)), 2);
        assert_eq!(reloader.previous_version().expect("state"), Some(3));
        assert_eq!(
            reloader.pending_version().expect("state"),
            None,
            "a rollback must not leave a newer version parked"
        );
    }

    #[test]
    fn a_partial_bind_restores_the_published_targets() {
        let reloader = HotReloader::new(Registry::new());
        let mut first = module(1, 0xAA, v1 as *const () as usize);
        first
            .exports
            .insert("draw".to_owned(), v2 as *const () as usize);
        reloader.commit(first.clone()).expect("first commit");
        let mut second = module(2, 0xAA, v3 as *const () as usize);
        second
            .exports
            .insert("draw".to_owned(), v3 as *const () as usize);
        let mut state = ReloadState {
            committed: Some(first.clone()),
            ..ReloadState::default()
        };
        // `draw` publishes, `tick` fails: the whole swap has to be undone.
        let binder = |symbol: &str, address: usize| -> Result<(), RegistryError> {
            if symbol == "tick" {
                return Err(RegistryError::Poisoned);
            }
            reloader.registry().bind(symbol, address).map(|_| ())
        };
        let error = reloader
            .publish(&mut state, second, &binder)
            .expect_err("partial bind");
        assert!(matches!(error, HotReloadError::Registry(_)));
        assert_eq!(
            reloader.registry().target("draw"),
            Some(v2 as *const () as usize),
            "the published export is restored"
        );
        assert_eq!(
            reloader.registry().target("tick"),
            Some(v1 as *const () as usize)
        );
        assert_eq!(
            state.committed.as_ref().map(|version| version.version),
            Some(1),
            "a failed swap leaves the committed version alone"
        );
    }

    #[test]
    fn a_swap_never_publishes_under_a_live_guard() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;

        // The version number doubles as the exported address, so a resolved
        // target identifies exactly which module a frame is executing.
        let hot = |version: u64| ModuleVersion {
            version,
            layout_hash: 0xAA,
            dependency_hash: 0,
            exports: BTreeMap::from([("tick".to_owned(), version as usize)]),
        };
        let reloader = Arc::new(HotReloader::new(Registry::new()));
        reloader.commit(hot(1)).expect("first commit");
        let stop = Arc::new(AtomicBool::new(false));
        let violations = Arc::new(AtomicUsize::new(0));
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let reloader = Arc::clone(&reloader);
                let stop = Arc::clone(&stop);
                let violations = Arc::clone(&violations);
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Acquire) {
                        // A frame resolves its target, then runs it; both reads
                        // sit inside the guard, as the caller's code does.
                        let _guard = reloader.enter();
                        let resolved = reloader.registry().target("tick").expect("bound");
                        let committed = reloader
                            .committed_version()
                            .expect("state")
                            .expect("committed");
                        if resolved != usize::try_from(committed).expect("version fits") {
                            violations.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                })
            })
            .collect();
        for version in 2..=400 {
            let _ = reloader.commit(hot(version));
        }
        stop.store(true, Ordering::Release);
        for worker in workers {
            worker.join().expect("worker joins");
        }
        assert_eq!(
            violations.load(Ordering::Acquire),
            0,
            "a swap published while a call was in flight"
        );
        assert_eq!(reloader.active_calls(), 0);
        assert_eq!(reloader.committed_version().expect("state"), Some(400));
        assert_eq!(reloader.pending_version().expect("state"), None);
    }
}
