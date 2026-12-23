//! Platform system calls behind the Coral runtime.
//!
//! The runtime keeps every operating system dependency in this module so the
//! unsafe surface stays in one audited place (engineering standard §5.2).
//!
//! A write delivers the whole buffer or reports why it stopped: [`write`] loops
//! over the platform primitive until every byte is out, retries a call the
//! kernel interrupted, and never turns a failure into "zero bytes written".

/// Standard stream a write is directed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

/// Why a write stopped before the buffer was delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WriteError {
    /// The stream is not reachable: no handle, or a rejected descriptor.
    /// Only the Windows path constructs it; Unix `write` fails with an errno.
    #[cfg_attr(not(windows), allow(dead_code))]
    Unavailable,
    /// The call succeeded but consumed no byte, so retrying cannot progress.
    NoProgress,
    /// The call was interrupted before it did anything; the same bytes are
    /// worth another attempt. Only the Unix path constructs it: `WriteFile`
    /// has no interruptable failure.
    #[cfg_attr(not(unix), allow(dead_code))]
    Interrupted,
    /// The operating system refused the write with this error number.
    Os(i32),
}

/// Delivers `bytes` through `pump`, which writes at most `chunk_limit` bytes per
/// call and reports how many it took.
///
/// Every interrupt is retried and every short write continues at the byte it
/// stopped at, so the only `Ok` result is the full length.
fn deliver(
    chunk_limit: usize,
    mut pump: impl FnMut(&[u8]) -> Result<usize, WriteError>,
    bytes: &[u8],
) -> Result<usize, WriteError> {
    let chunk_limit = chunk_limit.max(1);
    let mut done = 0usize;
    while done < bytes.len() {
        let end = done.saturating_add(chunk_limit).min(bytes.len());
        match pump(&bytes[done..end]) {
            Ok(0) => return Err(WriteError::NoProgress),
            Ok(taken) if taken > end - done => return Err(WriteError::NoProgress),
            Ok(taken) => done += taken,
            Err(WriteError::Interrupted) => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(done)
}

#[cfg(windows)]
mod platform {
    use core::ffi::c_void;

    use super::{Stream, WriteError, deliver};

    /// `GetStdHandle` argument for the standard output stream.
    const STD_OUTPUT_HANDLE: u32 = u32::MAX - 10;
    /// `GetStdHandle` argument for the standard error stream.
    const STD_ERROR_HANDLE: u32 = u32::MAX - 11;
    /// `WriteFile` failure indicator.
    const FALSE: i32 = 0;

    /// `WriteFile` takes a `u32` length, so a longer buffer is chunked instead
    /// of being silently shortened to `u32::MAX`.
    const CHUNK_LIMIT: usize = u32::MAX as usize;

    unsafe extern "system" {
        fn GetStdHandle(handle: u32) -> *mut c_void;
        fn GetLastError() -> u32;
        fn WriteFile(
            handle: *mut c_void,
            buffer: *const u8,
            length: u32,
            written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn ExitProcess(code: u32) -> !;
    }

    fn handle_of(stream: Stream) -> u32 {
        match stream {
            Stream::Stdout => STD_OUTPUT_HANDLE,
            Stream::Stderr => STD_ERROR_HANDLE,
        }
    }

    /// One `WriteFile` call: `bytes` is never longer than the `u32` length field.
    fn write_chunk(handle: *mut c_void, bytes: &[u8]) -> Result<usize, WriteError> {
        let length = u32::try_from(bytes.len()).expect("chunk limit is u32::MAX");
        let mut written = 0u32;
        // SAFETY: `handle` was checked by the caller and stays open because the
        // process owns it; `bytes` is a live slice, `written` is a local out
        // parameter alive for the call, and no overlapped structure is passed.
        let ok = unsafe {
            WriteFile(
                handle,
                bytes.as_ptr(),
                length,
                &mut written,
                core::ptr::null_mut(),
            )
        };
        if ok == FALSE {
            // SAFETY: `GetLastError` has no preconditions and returns a plain
            // error code valid until the next failing call.
            return Err(WriteError::Os(unsafe { GetLastError() } as i32));
        }
        Ok(usize::try_from(written).unwrap_or(0))
    }

    pub(super) fn write(stream: Stream, bytes: &[u8]) -> Result<usize, WriteError> {
        // SAFETY: `GetStdHandle` returns either a valid stream handle or a
        // null/invalid value, which is rejected before any use.
        let handle = unsafe { GetStdHandle(handle_of(stream)) };
        if handle.is_null() || handle == usize::MAX as *mut c_void {
            return Err(WriteError::Unavailable);
        }
        deliver(CHUNK_LIMIT, |chunk| write_chunk(handle, chunk), bytes)
    }

    pub(super) fn exit(code: i32) -> ! {
        // SAFETY: `ExitProcess` terminates the process; the exit code is
        // reinterpreted as the unsigned value the Win32 API expects.
        unsafe { ExitProcess(code as u32) }
    }
}

#[cfg(unix)]
mod platform {
    use super::{Stream, WriteError, deliver};

    const STDOUT: i32 = 1;
    const STDERR: i32 = 2;
    /// `EINTR` on every supported Linux and BSD family host.
    const EINTR: i32 = 4;
    /// `write(2)` takes an `isize` count; larger requests are chunked.
    const CHUNK_LIMIT: usize = isize::MAX as usize;

    unsafe extern "C" {
        #[link_name = "write"]
        fn sys_write(descriptor: i32, buffer: *const u8, length: usize) -> isize;
        fn _exit(code: i32) -> !;
    }

    // Thread-local `errno` slot of the host C library.
    unsafe extern "C" {
        #[cfg(target_vendor = "apple")]
        #[link_name = "__error"]
        fn errno_location() -> *mut i32;
        #[cfg(target_os = "android")]
        #[link_name = "__errno"]
        fn errno_location() -> *mut i32;
        #[cfg(not(any(target_vendor = "apple", target_os = "android")))]
        #[link_name = "__errno_location"]
        fn errno_location() -> *mut i32;
    }

    /// `errno` of the calling thread.
    fn errno() -> i32 {
        // SAFETY: each supported libc exports this accessor and it returns a
        // pointer to thread-local storage that outlives the read below.
        let slot = unsafe { errno_location() };
        if slot.is_null() {
            return 0;
        }
        // SAFETY: the slot addresses the thread's own `errno` object.
        unsafe { *slot }
    }

    fn descriptor_of(stream: Stream) -> i32 {
        match stream {
            Stream::Stdout => STDOUT,
            Stream::Stderr => STDERR,
        }
    }

    pub(super) fn write(stream: Stream, bytes: &[u8]) -> Result<usize, WriteError> {
        let descriptor = descriptor_of(stream);
        deliver(
            CHUNK_LIMIT,
            |chunk| {
                // SAFETY: the descriptor is one of the three the process starts
                // with, and `chunk` is a live slice for the duration of the call.
                let written = unsafe { sys_write(descriptor, chunk.as_ptr(), chunk.len()) };
                if written < 0 {
                    let code = errno();
                    return Err(if code == EINTR {
                        WriteError::Interrupted
                    } else {
                        WriteError::Os(code)
                    });
                }
                usize::try_from(written).map_err(|_| WriteError::NoProgress)
            },
            bytes,
        )
    }

    pub(super) fn exit(code: i32) -> ! {
        // SAFETY: `_exit` terminates the process without running cleanup,
        // which is what a panic boundary wants.
        unsafe { _exit(code) }
    }
}

#[cfg(not(any(windows, unix)))]
compile_error!("coralrt_core supports Windows and Unix hosts only");

#[cfg(any(windows, unix))]
pub(crate) fn write(stream: Stream, bytes: &[u8]) -> Result<usize, WriteError> {
    platform::write(stream, bytes)
}

#[cfg(any(windows, unix))]
pub(crate) fn exit(code: i32) -> ! {
    platform::exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    /// Scripted pump: each entry is one call's outcome, and every request is
    /// recorded so the chunking can be inspected afterwards.
    struct Pump {
        answers: Vec<Result<usize, WriteError>>,
        requests: Vec<usize>,
        next: usize,
    }

    impl Pump {
        fn call(&mut self, bytes: &[u8]) -> Result<usize, WriteError> {
            self.requests.push(bytes.len());
            let answer = self
                .answers
                .get(self.next)
                .copied()
                .unwrap_or(Ok(bytes.len()))
                .and_then(|taken| {
                    if taken > bytes.len() {
                        Err(WriteError::NoProgress)
                    } else {
                        Ok(taken)
                    }
                });
            self.next += 1;
            answer
        }
    }

    #[test]
    fn a_partial_write_continues_where_it_stopped() {
        let mut pump = Pump {
            answers: vec![Ok(3), Ok(2), Ok(3)],
            requests: Vec::new(),
            next: 0,
        };
        let bytes = *b"abcdefgh";
        assert_eq!(deliver(8, |chunk| pump.call(chunk), &bytes), Ok(8));
        assert_eq!(pump.requests, vec![8, 5, 3], "each call starts at the gap");
    }

    #[test]
    fn an_interrupted_call_is_retried_with_the_same_bytes() {
        let mut pump = Pump {
            answers: vec![
                Err(WriteError::Interrupted),
                Err(WriteError::Interrupted),
                Ok(6),
            ],
            requests: Vec::new(),
            next: 0,
        };
        let bytes = *b"abcdef";
        assert_eq!(deliver(6, |chunk| pump.call(chunk), &bytes), Ok(6));
        assert_eq!(pump.requests, vec![6, 6, 6], "a retry never skips a byte");
    }

    #[test]
    fn a_real_failure_is_reported_instead_of_zero_bytes() {
        let mut pump = Pump {
            answers: vec![Err(WriteError::Os(28))],
            requests: Vec::new(),
            next: 0,
        };
        let bytes = *b"abcdef";
        assert_eq!(
            deliver(6, |chunk| pump.call(chunk), &bytes),
            Err(WriteError::Os(28))
        );
    }

    #[test]
    fn a_write_without_progress_ends_the_loop() {
        // Pre-fix, a zero result advanced nothing and the caller looped forever.
        let mut pump = Pump {
            answers: vec![Ok(0)],
            requests: Vec::new(),
            next: 0,
        };
        let bytes = *b"abc";
        assert_eq!(
            deliver(3, |chunk| pump.call(chunk), &bytes),
            Err(WriteError::NoProgress)
        );
    }

    #[test]
    fn a_long_buffer_is_split_at_the_platform_chunk_limit() {
        let mut pump = Pump {
            answers: Vec::new(),
            requests: Vec::new(),
            next: 0,
        };
        let bytes = vec![b'.'; 10];
        assert_eq!(deliver(4, |chunk| pump.call(chunk), &bytes), Ok(10));
        assert_eq!(pump.requests, vec![4, 4, 2], "no call exceeds the limit");
    }

    #[test]
    fn an_empty_buffer_is_written_without_a_call() {
        let mut pump = Pump {
            answers: Vec::new(),
            requests: Vec::new(),
            next: 0,
        };
        assert_eq!(deliver(4, |chunk| pump.call(chunk), &[]), Ok(0));
        assert!(pump.requests.is_empty(), "nothing to deliver");
    }

    #[test]
    fn a_real_stream_write_delivers_the_whole_buffer() {
        let text = b"coralrt_core: full delivery\n";
        let written = write(Stream::Stderr, text).expect("stderr accepts the write");
        assert_eq!(written, text.len(), "the count is the full length");

        // Larger than any pipe buffer: a single syscall would report a partial
        // write as if it had finished.
        let bulk = vec![b'#'; 256 * 1024];
        assert_eq!(
            write(Stream::Stderr, &bulk).expect("bulk write"),
            bulk.len()
        );
    }
}
