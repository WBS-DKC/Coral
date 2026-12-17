//! Function-signal registry shared by AOT and JIT code (compiler design §12.5).
//!
//! The registry maps a symbol name to its [`Trampoline`]. Binding a name the
//! first time creates the trampoline; binding it again swaps the target
//! atomically, which is how hot reload replaces a module instance without
//! invalidating pointers already handed out (§12.6).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::trampoline::{Trampoline, TrampolineError};

/// Failure to bind a symbol.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    /// The trampoline for this symbol could not be built.
    #[error("binding `{symbol}`: {source}")]
    Trampoline {
        /// Symbol being bound.
        symbol: String,
        /// Underlying trampoline failure.
        #[source]
        source: TrampolineError,
    },
    /// A previous holder of the registry lock panicked.
    #[error("the JIT symbol registry is poisoned")]
    Poisoned,
}

/// Symbol-to-trampoline table.
#[derive(Debug, Default)]
pub struct Registry {
    entries: Mutex<BTreeMap<String, Arc<Trampoline>>>,
}

impl Registry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Points `symbol` at `address`, creating its trampoline on first bind.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::Trampoline`] when a new trampoline cannot be
    /// allocated and [`RegistryError::Poisoned`] after an earlier panic.
    pub fn bind(&self, symbol: &str, address: usize) -> Result<Arc<Trampoline>, RegistryError> {
        let mut entries = self.lock()?;
        if let Some(trampoline) = entries.get(symbol) {
            trampoline.swap(address);
            return Ok(Arc::clone(trampoline));
        }
        let trampoline = Trampoline::new(address).map_err(|source| RegistryError::Trampoline {
            symbol: symbol.to_owned(),
            source,
        })?;
        let trampoline = Arc::new(trampoline);
        entries.insert(symbol.to_owned(), Arc::clone(&trampoline));
        Ok(trampoline)
    }

    /// Creates the trampoline of `symbol` without touching its target and
    /// returns the stable entry.
    ///
    /// Instrumented tier-0 code links its calls against these entries before
    /// the definitions exist; the later [`Registry::bind`] sets the target
    /// (compiler design §12.5). Reserving an existing symbol keeps its
    /// current target.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::Trampoline`] when a new trampoline cannot be
    /// allocated and [`RegistryError::Poisoned`] after an earlier panic.
    pub fn reserve(&self, symbol: &str) -> Result<usize, RegistryError> {
        let mut entries = self.lock()?;
        if let Some(trampoline) = entries.get(symbol) {
            return Ok(trampoline.entry());
        }
        let trampoline = Trampoline::new(0).map_err(|source| RegistryError::Trampoline {
            symbol: symbol.to_owned(),
            source,
        })?;
        let entry = trampoline.entry();
        entries.insert(symbol.to_owned(), Arc::new(trampoline));
        Ok(entry)
    }

    /// Stable entry address of `symbol`, if bound.
    #[must_use]
    pub fn entry(&self, symbol: &str) -> Option<usize> {
        self.lock()
            .ok()?
            .get(symbol)
            .map(|trampoline| trampoline.entry())
    }

    /// Current jump target of `symbol`, if bound.
    #[must_use]
    pub fn target(&self, symbol: &str) -> Option<usize> {
        self.lock()
            .ok()?
            .get(symbol)
            .map(|trampoline| trampoline.target())
    }

    /// Removes the binding of `symbol` so no later lookup can report its
    /// address, and returns whether an entry was there.
    ///
    /// Used when the code behind a target dies before the registry does (an
    /// unwound call into a freed module version, §12.6): leaving the address in
    /// the entry would make the next reader jump into freed memory. A poisoned
    /// lock reports `false` and keeps the table as it is.
    pub fn unbind(&self, symbol: &str) -> bool {
        self.lock()
            .map(|mut entries| entries.remove(symbol).is_some())
            .unwrap_or(false)
    }

    /// Bound symbol names in order.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.lock()
            .map(|entries| entries.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Current targets of every bound symbol, in name order.
    #[must_use]
    pub fn snapshot(&self) -> BTreeMap<String, usize> {
        self.lock()
            .map(|entries| {
                entries
                    .iter()
                    .map(|(name, trampoline)| (name.clone(), trampoline.target()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn lock(&self) -> Result<MutexGuard<'_, BTreeMap<String, Arc<Trampoline>>>, RegistryError> {
        self.entries.lock().map_err(|_| RegistryError::Poisoned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn one() -> i32 {
        1
    }

    extern "C" fn two() -> i32 {
        2
    }

    fn call(entry: usize) -> i32 {
        // SAFETY: the registry stores trampolines to `extern "C" fn() -> i32`
        // bodies in this test module.
        let function: extern "C" fn() -> i32 = unsafe { std::mem::transmute(entry) };
        function()
    }

    #[test]
    fn bind_is_idempotent_and_swaps() {
        let registry = Registry::new();
        registry.bind("f", one as *const () as usize).expect("bind");
        let entry = registry.entry("f").expect("bound");
        assert_eq!(call(entry), 1);
        registry
            .bind("f", two as *const () as usize)
            .expect("rebind");
        assert_eq!(registry.entry("f"), Some(entry), "entry stays stable");
        assert_eq!(call(entry), 2);
    }

    #[test]
    fn reserve_keeps_the_entry_and_the_bind_sets_the_target() {
        let registry = Registry::new();
        let entry = registry.reserve("f").expect("reserve");
        assert_eq!(registry.entry("f"), Some(entry));
        assert_eq!(registry.target("f"), Some(0), "reserved without a target");
        assert_eq!(registry.reserve("f").expect("re-reserve"), entry);
        registry.bind("f", one as *const () as usize).expect("bind");
        assert_eq!(registry.entry("f"), Some(entry), "entry stays stable");
        assert_eq!(call(entry), 1);
    }

    #[test]
    fn snapshot_reports_current_targets() {
        let registry = Registry::new();
        registry.bind("a", one as *const () as usize).expect("bind");
        registry.bind("b", two as *const () as usize).expect("bind");
        let snapshot = registry.snapshot();
        assert_eq!(snapshot.get("a"), Some(&(one as *const () as usize)));
        assert_eq!(snapshot.get("b"), Some(&(two as *const () as usize)));
        assert_eq!(registry.names(), vec!["a", "b"]);
        assert!(registry.entry("missing").is_none());
    }

    #[test]
    fn unbind_clears_the_address_for_later_readers() {
        let registry = Registry::new();
        registry.bind("f", one as *const () as usize).expect("bind");
        assert!(registry.unbind("f"), "the entry was there");
        assert_eq!(registry.target("f"), None, "no address survives");
        assert_eq!(registry.entry("f"), None, "no stable entry either");
        assert!(!registry.unbind("f"), "unbinding an absent symbol is quiet");
        registry
            .bind("f", two as *const () as usize)
            .expect("rebind");
        assert_eq!(call(registry.entry("f").expect("rebound")), 2);
    }
}
