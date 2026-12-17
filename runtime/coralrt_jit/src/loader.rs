//! Loading a JIT artifact into the registry and invoking its entry point.
//!
//! The code generator produces an [`Artifact`]: the addresses of every
//! compiled function plus the entry symbol. [`load`] binds them all through
//! trampolines so later module versions can swap them (§12.6), and
//! [`call_entry`] enters the program through the stable trampoline address.

use std::collections::BTreeMap;

use crate::registry::{Registry, RegistryError};

/// Name of the synthesized program entry, matching the AOT runtime.
pub const ENTRY_SYMBOL: &str = "coral_main";

/// Machine code produced by a JIT compilation session.
#[derive(Clone, Debug, Default)]
pub struct Artifact {
    /// Token of the code region these addresses belong to; see [`CodeKeeper`].
    pub token: u64,
    /// Function symbol to code address, in emission order.
    pub symbols: BTreeMap<String, usize>,
}

impl Artifact {
    /// Creates an artifact for the code region identified by `token`.
    #[must_use]
    pub fn new(token: u64) -> Self {
        Self {
            token,
            symbols: BTreeMap::new(),
        }
    }

    /// Records the address of `symbol`.
    pub fn insert(&mut self, symbol: impl Into<String>, address: usize) {
        self.symbols.insert(symbol.into(), address);
    }

    /// Address of `symbol`, if the artifact defines it.
    #[must_use]
    pub fn symbol(&self, symbol: &str) -> Option<usize> {
        self.symbols.get(symbol).copied()
    }
}

/// Owner of a JIT code region that outlives every call into it.
///
/// The token returned here is compared with [`Artifact::token`] before
/// execution ([`run`]); the concrete owner is the JIT session value whose
/// drop frees the executable memory. Tokens are the entry address of the
/// compiled program, unique per compilation in a process.
pub trait CodeKeeper {
    /// Token of the code region this keeper owns.
    fn code_token(&self) -> u64;
}

/// Failure to load or invoke a JIT artifact.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    /// Binding a symbol through the registry failed.
    #[error(transparent)]
    Registry(#[from] RegistryError),
    /// The program entry is missing from the artifact and the registry.
    #[error("the program entry `{0}` is not defined")]
    MissingEntry(String),
    /// The artifact describes code that `keeper` does not own.
    #[error(
        "artifact token {artifact:#x} does not match the code keeper {keeper:#x}; refusing to execute"
    )]
    TokenMismatch {
        /// Token recorded in the artifact.
        artifact: u64,
        /// Token of the supplied keeper.
        keeper: u64,
    },
}

/// Binds every artifact symbol through the registry.
///
/// # Errors
///
/// Returns [`LoadError::Registry`] when a trampoline cannot be created.
pub fn load(registry: &Registry, artifact: &Artifact) -> Result<(), LoadError> {
    for (symbol, address) in &artifact.symbols {
        registry.bind(symbol, *address)?;
    }
    Ok(())
}

/// Resolves the stable entry address of `artifact`.
///
/// # Errors
///
/// Returns [`LoadError::Registry`] when the entry must be bound but the
/// trampoline cannot be created, and [`LoadError::MissingEntry`] when neither
/// the artifact nor the registry knows the entry symbol.
pub fn resolve_entry(registry: &Registry, artifact: &Artifact) -> Result<usize, LoadError> {
    if let Some(address) = artifact.symbol(ENTRY_SYMBOL)
        && registry.entry(ENTRY_SYMBOL).is_none()
    {
        registry.bind(ENTRY_SYMBOL, address)?;
    }
    registry
        .entry(ENTRY_SYMBOL)
        .ok_or_else(|| LoadError::MissingEntry(ENTRY_SYMBOL.to_owned()))
}

/// Registry bindings that have to be cleared again if the call unwinds.
struct Cleanup<'a> {
    registry: &'a Registry,
    artifact: &'a Artifact,
    /// Set once the call returned, which disarms the unbinding.
    returned: bool,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if !self.returned {
            for symbol in self.artifact.symbols.keys() {
                self.registry.unbind(symbol);
            }
        }
    }
}

/// Runs `program` with every artifact binding removed again when it unwinds.
///
/// The owner of the code region is a value in the unwinding frame, so its
/// mapping is freed on the way out; a target left in the registry would then be
/// a dangling address the next reader jumps to (§12.5).
fn with_cleanup<T>(registry: &Registry, artifact: &Artifact, program: impl FnOnce() -> T) -> T {
    let mut cleanup = Cleanup {
        registry,
        artifact,
        returned: false,
    };
    let outcome = program();
    cleanup.returned = true;
    outcome
}

/// Loads `artifact`, resolves the entry and runs it, returning the exit code.
///
/// Executing JIT code is unsafe in general; this function keeps the unsafe
/// step inside the registered runtime by requiring the owner of the code
/// region: `keeper` must be the session whose memory the artifact's addresses
/// point into, which the token check enforces.
///
/// A panic inside the program unwinds through [`Registry`] and out of here; the
/// artifact's bindings are dropped on that path, so no entry survives with the
/// address of the freed session.
///
/// # Errors
///
/// Returns [`LoadError::TokenMismatch`] when `keeper` does not own the artifact
/// code, and the [`resolve_entry`] errors otherwise.
pub fn run(
    registry: &Registry,
    artifact: &Artifact,
    keeper: &dyn CodeKeeper,
) -> Result<i32, LoadError> {
    if artifact.token != keeper.code_token() {
        return Err(LoadError::TokenMismatch {
            artifact: artifact.token,
            keeper: keeper.code_token(),
        });
    }
    let entry = resolve_entry(registry, artifact)?;
    Ok(with_cleanup(registry, artifact, move || {
        // SAFETY: the token check ties the artifact addresses to the keeper, whose
        // contract requires it to keep the code region alive until drop; `entry`
        // therefore addresses a live `coral_main` ABI function for this call.
        unsafe { call_entry(entry) }
    }))
}

/// Calls the program entry and returns its exit code.
///
/// # Safety
///
/// `entry` must address a function with the `coral_main` ABI — no arguments
/// and an `i32` return — whose code (and everything it transitively calls)
/// stays loaded for the duration of the call. Executing JIT code is
/// inherently unsafe; prefer [`run`], which enforces the keeper contract.
pub unsafe fn call_entry(entry: usize) -> i32 {
    // SAFETY: the caller guarantees the `coral_main` ABI and code lifetime;
    // the trampoline stub forwards all registers to the current target.
    let entry: extern "C" fn() -> i32 = unsafe { std::mem::transmute(entry) };
    entry()
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn program() -> i32 {
        7
    }

    struct Keeper(u64);

    impl CodeKeeper for Keeper {
        fn code_token(&self) -> u64 {
            self.0
        }
    }

    #[test]
    fn load_binds_every_symbol_and_runs_the_entry() {
        let registry = Registry::new();
        let mut artifact = Artifact::new(1);
        artifact.insert("helper", program as *const () as usize);
        artifact.insert(ENTRY_SYMBOL, program as *const () as usize);
        load(&registry, &artifact).expect("load");
        let entry = resolve_entry(&registry, &artifact).expect("entry");
        assert_eq!(
            registry.target(ENTRY_SYMBOL),
            Some(program as *const () as usize)
        );
        assert_eq!(run(&registry, &artifact, &Keeper(1)).expect("run"), 7);
        assert_ne!(entry, 0);
    }

    #[test]
    fn missing_entry_is_reported() {
        let registry = Registry::new();
        let artifact = Artifact::new(1);
        let error = resolve_entry(&registry, &artifact).expect_err("no entry");
        assert!(matches!(error, LoadError::MissingEntry(name) if name == ENTRY_SYMBOL));
    }

    #[test]
    fn token_mismatch_refuses_to_execute() {
        let registry = Registry::new();
        let mut artifact = Artifact::new(1);
        artifact.insert(ENTRY_SYMBOL, program as *const () as usize);
        load(&registry, &artifact).expect("load");
        let error = run(&registry, &artifact, &Keeper(2)).expect_err("mismatch");
        assert!(matches!(error, LoadError::TokenMismatch { .. }));
    }

    #[test]
    fn an_unwound_call_leaves_no_target_behind() {
        let registry = Registry::new();
        let mut artifact = Artifact::new(1);
        artifact.insert(ENTRY_SYMBOL, program as *const () as usize);
        artifact.insert("helper", program as *const () as usize);
        load(&registry, &artifact).expect("load");
        assert_eq!(
            registry.target("helper"),
            Some(program as *const () as usize)
        );

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            with_cleanup(&registry, &artifact, || panic!("the program panics"));
        }));
        assert!(outcome.is_err(), "the panic continues unwinding");
        assert_eq!(registry.target(ENTRY_SYMBOL), None, "no stale address");
        assert_eq!(registry.target("helper"), None, "no stale address");
        assert!(registry.names().is_empty(), "the entries are gone");
    }

    #[test]
    fn a_returning_call_keeps_its_bindings() {
        let registry = Registry::new();
        let mut artifact = Artifact::new(1);
        artifact.insert(ENTRY_SYMBOL, program as *const () as usize);
        assert_eq!(run(&registry, &artifact, &Keeper(1)).expect("run"), 7);
        assert_eq!(
            registry.target(ENTRY_SYMBOL),
            Some(program as *const () as usize),
            "a normal return keeps the session usable"
        );
    }
}
