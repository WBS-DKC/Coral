//! Minimal Coral runtime (compiler design §11.8).
//!
//! The runtime supplies what a freestanding Coral executable needs and nothing
//! more: the process entry point that reaches the compiled program, writes to
//! the standard streams, and the panic boundary that turns a panic inside the
//! runtime into a deterministic process exit. It is `no_std`, has no
//! dependencies, and is linked into AOT executables only — JIT and device
//! runtimes are separate crates.
//!
//! This crate is the registered `unsafe` exception for startup, system calls
//! and the C ABI (engineering standard §5.2). Every unsafe block carries a
//! `// SAFETY:` note and every unsafe function documents its contract.
//!
//! A stream write either delivers the whole buffer or reports an error: see
//! [`sys::write`]. The unit tests below run on the host's real stream handles
//! and need the test harness, so the startup entry point, the `coral_main`
//! import and the `#[panic_handler]` are compiled out under `cfg(test)` where
//! the harness supplies its own.
//!
//! The compiled program is reached through the `coral_main` symbol, which the
//! Cranelift backend synthesizes as a wrapper around the Coral `main` item so
//! that the runtime never has to know whether the program returns a value.

#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]
#![allow(unsafe_code)]

#[cfg(test)]
extern crate std;

mod sys;

/// Exit code of a process that panicked inside the runtime.
pub const PANIC_EXIT_CODE: i32 = 101;

/// Capacity of the buffer a panic message is formatted into.
#[cfg(not(test))]
const PANIC_MESSAGE_CAPACITY: usize = 256;

#[cfg(not(test))]
unsafe extern "C" {
    /// Entry point of the compiled Coral program.
    ///
    /// Takes no arguments and returns the exit code the program produced; the
    /// backend emits `0` for a `main` item that returns unit.
    fn coral_main() -> i32;
}

/// Process entry point called by the C runtime.
///
/// The C runtime owns startup and teardown; this function only forwards to the
/// compiled program and passes its result back as the process exit code.
#[cfg(not(test))]
#[unsafe(no_mangle)]
pub extern "C" fn main(_argc: i32, _argv: *const *const u8) -> i32 {
    // SAFETY: `coral_main` is defined by the Coral object file linked into
    // this executable, takes no arguments and returns the program exit code.
    unsafe { coral_main() }
}

/// Writes bytes to a standard stream and reports how many were written.
///
/// Returns `-1` when the arguments do not describe a readable buffer, the
/// stream is not one of the two standard outputs, or the write failed before
/// the whole buffer was delivered. A short buffer count is never reported as a
/// success.
///
/// # Safety
///
/// `buffer` must be valid for reads of `length` bytes for the duration of the
/// call, and the bytes must not be mutated by another thread meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coral_write(stream: i32, buffer: *const u8, length: usize) -> i32 {
    let Some(bytes) = slice(buffer, length) else {
        return -1;
    };
    let target = match stream {
        1 => sys::Stream::Stdout,
        2 => sys::Stream::Stderr,
        _ => return -1,
    };
    match sys::write(target, bytes) {
        Ok(written) => i32::try_from(written).unwrap_or(i32::MAX),
        Err(_) => -1,
    }
}

/// Writes a message to the standard error stream and terminates the process
/// with [`PANIC_EXIT_CODE`].
///
/// The message is delivered in full or not at all; a failed write cannot be
/// reported anywhere, because this function is the reporting channel itself.
///
/// # Safety
///
/// `buffer` must be valid for reads of `length` bytes for the duration of the
/// call. The function never returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coral_panic(buffer: *const u8, length: usize) -> ! {
    if let Some(message) = slice(buffer, length) {
        let _ = sys::write(sys::Stream::Stderr, message);
    }
    sys::exit(PANIC_EXIT_CODE)
}

/// Personality placeholder for ELF and Mach-O links of this static library.
///
/// `core` objects carry `DW.ref.rust_eh_personality` references in their
/// unwind metadata; a `panic = "abort"` build links no panic runtime that
/// defines the symbol, and GNU `ld` rejects the link without it. The
/// personality is never invoked because panics abort instead of unwinding.
#[cfg(not(windows))]
#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() {}

/// Builds a slice from a raw buffer, rejecting an absent buffer with a
/// non-zero length.
fn slice<'a>(buffer: *const u8, length: usize) -> Option<&'a [u8]> {
    if buffer.is_null() {
        return if length == 0 { Some(&[]) } else { None };
    }
    // SAFETY: the caller guarantees the pointer is valid for `length` bytes
    // and stays unaliased for the duration of the call; a null pointer with a
    // non-zero length is rejected above.
    Some(unsafe { core::slice::from_raw_parts(buffer, length) })
}

#[cfg(not(test))]
mod startup {
    use super::{PANIC_EXIT_CODE, PANIC_MESSAGE_CAPACITY, sys};
    use core::fmt::{self, Write};
    use core::panic::PanicInfo;

    /// Formats into a fixed buffer so a panic can be reported without allocating.
    pub(super) struct MessageWriter<'a> {
        buffer: &'a mut [u8; PANIC_MESSAGE_CAPACITY],
        filled: usize,
    }

    impl fmt::Write for MessageWriter<'_> {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            let bytes = text.as_bytes();
            let available = PANIC_MESSAGE_CAPACITY.saturating_sub(self.filled);
            let taken = bytes.len().min(available);
            self.buffer[self.filled..self.filled + taken].copy_from_slice(&bytes[..taken]);
            self.filled += taken;
            Ok(())
        }
    }

    #[panic_handler]
    fn panic(info: &PanicInfo<'_>) -> ! {
        let mut buffer = [0u8; PANIC_MESSAGE_CAPACITY];
        let filled = {
            let mut writer = MessageWriter {
                buffer: &mut buffer,
                filled: 0,
            };
            let _ = writeln!(writer, "coral runtime: panic: {info}");
            writer.filled
        };
        let _ = sys::write(sys::Stream::Stderr, &buffer[..filled]);
        sys::exit(PANIC_EXIT_CODE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    #[test]
    fn a_valid_write_reports_the_whole_buffer() {
        let text = b"coralrt_core reports the full length\n";
        // SAFETY: `text` is live for its whole length for the duration of the call.
        let written = unsafe { coral_write(2, text.as_ptr(), text.len()) };
        assert_eq!(usize::try_from(written).expect("no error"), text.len());
    }

    #[test]
    fn a_write_beyond_one_page_still_reports_the_whole_buffer() {
        // The old single-syscall path reported the length of the first partial
        // write as if the buffer had been delivered.
        let bulk = vec![b'.'; 32 * 1024];
        // SAFETY: `bulk` is live for its whole length for the duration of the call.
        let written = unsafe { coral_write(1, bulk.as_ptr(), bulk.len()) };
        assert_eq!(usize::try_from(written).expect("no error"), bulk.len());
    }

    #[test]
    fn an_unreachable_stream_is_an_error_not_zero_bytes() {
        // SAFETY: the buffer is valid; stream `7` is not a standard stream, so
        // the argument check rejects it before any handle is used.
        let text = b"x";
        let written = unsafe { coral_write(7, text.as_ptr(), text.len()) };
        assert_eq!(written, -1, "a rejected stream reports an error");
    }

    #[test]
    fn an_absent_buffer_is_rejected() {
        // SAFETY: a null buffer with a non-zero length is the contract's reject
        // case; nothing is read because the check fires first.
        assert_eq!(unsafe { coral_write(1, core::ptr::null(), 4) }, -1);
        // SAFETY: null with length zero describes an empty buffer.
        assert_eq!(unsafe { coral_write(1, core::ptr::null(), 0) }, 0);
    }
}
