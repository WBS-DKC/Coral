//! Host-side implementations of the runtime symbols JIT code calls.
//!
//! AOT executables link `coralrt_core`; in-process JIT sessions register the
//! same `coral_*` symbols from this module instead (compiler design §12.5:
//! one ABI, no serialization). The signatures mirror `runtime/coralrt_core`
//! exactly, so the same object code runs under both runtimes.

use std::io::{self, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{OnceLock, RwLock};

use coralrt_profile::{DEFAULT_HOT_THRESHOLD, ProfileHub};

/// Exit code used when the program panics, matching `coralrt_core`.
pub const PANIC_EXIT_CODE: i32 = 101;

/// Name of the profile hook symbol, mirroring
/// `coralc_codegen::symbols::PROFILE_HOOK`.
pub const PROFILE_HOOK: &str = "coral_profile_hit";

struct ProfileSession {
    hub: ProfileHub,
    names: RwLock<Vec<String>>,
}

static PROFILE: OnceLock<ProfileSession> = OnceLock::new();

fn profile_session() -> &'static ProfileSession {
    PROFILE.get_or_init(|| ProfileSession {
        hub: ProfileHub::new(DEFAULT_HOT_THRESHOLD),
        names: RwLock::new(Vec::new()),
    })
}

/// Shared profile hub of the current JIT session.
#[must_use]
pub fn profile_hub() -> &'static ProfileHub {
    &profile_session().hub
}

/// Registers the profile symbol table of an instrumented tier-0 program.
///
/// Replaces the table of any previous session and resets every counter, so
/// the next program starts from a clean profile (compiler design §12.8).
pub fn register_profile_symbols(names: &[String]) {
    let session = profile_session();
    session.hub.reset();
    let mut table = session.names.write().expect("profile names poisoned");
    *table = names.to_vec();
}

/// Records one entry hit of the function registered under profile id `id`.
///
/// This is the `coral_profile_hit` host symbol the instrumented tier-0 code
/// calls. Unknown ids and poisoned locks are ignored: profiling must never
/// abort the program it observes.
pub extern "C" fn coral_profile_hit(id: u64) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let session = profile_session();
        let Ok(table) = session.names.read() else {
            return;
        };
        let Some(name) = usize::try_from(id).ok().and_then(|id| table.get(id)) else {
            return;
        };
        session.hub.record_call(name);
    }));
}

/// Writes bytes to a standard stream, mirroring `coralrt_core::coral_write`.
///
/// Stream `1` is stdout and stream `2` is stderr; any other stream or an
/// invalid buffer returns `-1`.
///
/// # Safety
///
/// `buffer` must be valid for reads of `length` bytes for the duration of the
/// call, or null with `length == 0`.
pub unsafe extern "C" fn coral_write(stream: i32, buffer: *const u8, length: usize) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the `unsafe extern` contract makes `buffer` readable for
        // `length` bytes, or null with `length == 0`.
        let Some(bytes) = (unsafe { slice(buffer, length) }) else {
            return -1;
        };
        let mut output: Box<dyn Write> = match stream {
            1 => Box::new(io::stdout()),
            2 => Box::new(io::stderr()),
            _ => return -1,
        };
        match output.write_all(bytes).and_then(|()| output.flush()) {
            Ok(()) => i32::try_from(bytes.len()).unwrap_or(i32::MAX),
            Err(_) => -1,
        }
    }));
    result.unwrap_or(-1)
}

/// Reports a panic message and terminates the process, mirroring
/// `coralrt_core::coral_panic`.
///
/// # Safety
///
/// `buffer` must be valid for reads of `length` bytes for the duration of the
/// call, or null with `length == 0`.
pub unsafe extern "C" fn coral_panic(buffer: *const u8, length: usize) -> ! {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the `unsafe extern` contract makes `buffer` readable for
        // `length` bytes, or null with `length == 0`.
        if let Some(bytes) = unsafe { slice(buffer, length) } {
            let mut stderr = io::stderr();
            let _ = stderr.write_all(bytes).and_then(|()| stderr.flush());
        }
    }));
    std::process::exit(PANIC_EXIT_CODE)
}

/// Runtime symbols a JIT session registers with the code generator.
///
/// Addresses are valid for the lifetime of the process.
#[must_use]
pub fn host_symbols() -> Vec<(&'static str, usize)> {
    vec![
        ("coral_write", coral_write as *const () as usize),
        ("coral_panic", coral_panic as *const () as usize),
        (PROFILE_HOOK, coral_profile_hit as *const () as usize),
    ]
}

unsafe fn slice<'a>(buffer: *const u8, length: usize) -> Option<&'a [u8]> {
    if buffer.is_null() {
        return if length == 0 { Some(&[]) } else { None };
    }
    // SAFETY: the caller guarantees `buffer` is valid for `length` bytes for
    // the duration of the call; a null pointer was rejected above.
    Some(unsafe { std::slice::from_raw_parts(buffer, length) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_symbols_names_are_stable() {
        let symbols = host_symbols();
        assert_eq!(symbols.len(), 3);
        assert_eq!(symbols[0].0, "coral_write");
        assert_eq!(symbols[1].0, "coral_panic");
        assert_eq!(symbols[2].0, PROFILE_HOOK);
        assert!(symbols.iter().all(|(_, address)| *address != 0));
    }

    #[test]
    fn profile_hook_counts_hits_by_registered_id() {
        register_profile_symbols(&["alpha".to_owned(), "beta".to_owned()]);
        coral_profile_hit(0);
        coral_profile_hit(0);
        coral_profile_hit(1);
        coral_profile_hit(99);
        let hub = profile_hub();
        assert_eq!(hub.stats("alpha").expect("recorded").calls(), 2);
        assert_eq!(hub.stats("beta").expect("recorded").calls(), 1);
        register_profile_symbols(&[]);
        assert!(hub.stats("alpha").is_none(), "registration resets counters");
        coral_profile_hit(0);
        assert!(hub.stats("alpha").is_none(), "unregistered ids are ignored");
    }

    #[test]
    fn null_buffer_with_zero_length_writes_nothing() {
        // SAFETY: null with length 0 satisfies the contract.
        let written = unsafe { coral_write(1, std::ptr::null(), 0) };
        assert_eq!(written, 0);
    }

    #[test]
    fn null_buffer_with_length_is_rejected() {
        // SAFETY: the contract allows passing an invalid combination to test
        // the reject path; nothing is read because the check fires first.
        let written = unsafe { coral_write(1, std::ptr::null(), 4) };
        assert_eq!(written, -1);
    }

    #[test]
    fn unknown_stream_is_rejected() {
        let text = b"x";
        // SAFETY: `text` is valid for its whole length for the call duration.
        let written = unsafe { coral_write(9, text.as_ptr(), text.len()) };
        assert_eq!(written, -1);
    }
}
