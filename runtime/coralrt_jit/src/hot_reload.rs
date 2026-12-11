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
//! the previous version through the same path.

use std::collections::BTreeMap;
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
    /// A holder of the controller lock panicked.
    #[error("the hot-reload controller is poisoned")]
    Poisoned,
}

#[derive(Debug, Default)]
struct ReloadState {
    committed: Option<ModuleVersion>,
    previous: Option<ModuleVersion>,
    pending: Option<ModuleVersion>,
}

/// Versioned module swapper with safepoint-aware commits.
#[derive(Debug)]
pub struct HotReloader {
    registry: Registry,
    state: Mutex<ReloadState>,
    active_calls: AtomicUsize,
}

impl HotReloader {
    /// Creates a controller swapping exports through `registry`.
    #[must_use]
    pub fn new(registry: Registry) -> Self {
        Self {
            registry,
            state: Mutex::new(ReloadState::default()),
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
    #[must_use]
    pub fn enter(&self) -> SafepointGuard<'_> {
        self.active_calls.fetch_add(1, Ordering::AcqRel);
        SafepointGuard { reloader: self }
    }

    /// Calls currently inside reloadable code.
    #[must_use]
    pub fn active_calls(&self) -> usize {
        self.active_calls.load(Ordering::Acquire)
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
    /// alive; this call only performs the runtime half of that contract.
    ///
    /// # Errors
    ///
    /// Returns [`HotReloadError::StaleVersion`],
    /// [`HotReloadError::LayoutIncompatible`], [`HotReloadError::MissingExport`]
    /// or [`HotReloadError::Registry`] for a rejected version.
    pub fn commit(&self, new: ModuleVersion) -> Result<CommitOutcome, HotReloadError> {
        let mut state = self.lock()?;
        validate(&state, &new)?;
        if self.active_calls() == 0 {
            apply(&self.registry, &mut state, new.clone())?;
            return Ok(CommitOutcome::Committed {
                version: new.version,
            });
        }
        let version = new.version;
        state.pending = Some(new);
        Ok(CommitOutcome::Deferred {
            version,
            active_calls: self.active_calls(),
        })
    }

    /// Restores the previous version through the registry.
    ///
    /// # Errors
    ///
    /// Returns [`HotReloadError::NoPrevious`] when nothing was superseded,
    /// [`HotReloadError::Poisoned`] after a panic, and
    /// [`HotReloadError::Registry`] when a bind fails; in the failing-bind case
    /// the state is unchanged.
    pub fn rollback(&self) -> Result<u64, HotReloadError> {
        let mut state = self.lock()?;
        let Some(previous) = state.previous.clone() else {
            return Err(HotReloadError::NoPrevious);
        };
        for (symbol, address) in &previous.exports {
            self.registry.bind(symbol, *address)?;
        }
        let rolled_back_to = previous.version;
        let current = state.committed.take();
        state.committed = Some(previous);
        state.previous = current;
        Ok(rolled_back_to)
    }

    /// Applies a parked commit once no calls are active.
    fn leave(&self) {
        let last = self.active_calls.fetch_sub(1, Ordering::AcqRel) == 1;
        if !last {
            return;
        }
        let Ok(mut state) = self.lock() else {
            return;
        };
        if state.pending.is_none() || self.active_calls() != 0 {
            return;
        }
        if let Some(pending) = state.pending.take() {
            let _ = apply(&self.registry, &mut state, pending);
        }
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
}

impl Drop for SafepointGuard<'_> {
    fn drop(&mut self) {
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

fn apply(
    registry: &Registry,
    state: &mut ReloadState,
    new: ModuleVersion,
) -> Result<(), HotReloadError> {
    for (symbol, address) in &new.exports {
        registry.bind(symbol, *address)?;
    }
    let superseded = state.committed.replace(new);
    if let Some(superseded) = superseded {
        state.previous = Some(superseded);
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
}
