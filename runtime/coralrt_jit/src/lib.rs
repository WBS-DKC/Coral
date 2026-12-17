//! Coral JIT runtime: symbol registry, loader, trampolines, hot reload and
//! JIT cache keys (compiler design §12; engineering standard §5.2 — this is
//! the registered unsafe exception for executable memory and JIT loading).
//!
//! The compiler's Cranelift JIT path produces plain addresses; this crate
//! turns them into a runnable session:
//!
//! 1. [`loader::load`] binds every artifact symbol through a stable-entry
//!    [`trampoline::Trampoline`] in the [`registry::Registry`];
//! 2. [`loader::call_entry`] enters the program through the trampoline, so
//!    hot-reloading a module ([`hot_reload::HotReloader`]) never invalidates
//!    an address already handed out;
//! 3. [`host::host_symbols`] supplies the `coral_*` runtime symbols the JIT
//!    links against, mirroring `coralrt_core` exactly;
//! 4. [`cache::CacheKeyBuilder`] computes the JIT cache identity of §12.7.
//!
//! W^X: executable pages are written once and then re-protected read-only;
//! trampoline targets live in ordinary heap memory, so no code page is ever
//! patched after publication. Each writable-to-executable transition closes
//! with an instruction-cache barrier (`FlushInstructionCache` on Windows,
//! `sys_icache_invalidate`/`__clear_cache` on Unix aarch64), so freshly emitted
//! code is fetchable the first time it is entered.

// Registered unsafe exception (engineering standard §5.2): executable memory,
// trampolines and JIT loading. Every unsafe block carries a SAFETY note; the
// crate is audited in the D8 stage report.
#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

pub mod boot;
pub mod cache;
pub mod host;
pub mod hot_reload;
pub mod image;
pub mod loader;
pub mod mem;
pub mod registry;
pub mod trampoline;

pub use boot::{BootEntry, coral_jit_boot, coral_jit_unbound};
pub use cache::{CacheKey, CacheKeyBuilder};
pub use host::{
    PROFILE_HOOK, coral_profile_hit, host_symbols, profile_hub, register_profile_symbols,
};
pub use hot_reload::{CommitOutcome, HotReloadError, HotReloader, ModuleVersion, SafepointGuard};
pub use image::{CachedImage, ImageError, load_object};
pub use loader::{
    Artifact, CodeKeeper, ENTRY_SYMBOL, LoadError, call_entry, load, resolve_entry, run,
};
pub use mem::{ExeMapping, ExePage, MemoryError};
pub use registry::{Registry, RegistryError};
pub use trampoline::{Trampoline, TrampolineError};
