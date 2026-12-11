//! Platform system calls behind the Coral runtime.
//!
//! The runtime keeps every operating system dependency in this module so the
//! unsafe surface stays in one audited place (engineering standard §5.2).

/// Standard stream a write is directed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

#[cfg(windows)]
mod platform {
    use core::ffi::c_void;

    use super::Stream;

    /// `GetStdHandle` argument for the standard output stream.
    const STD_OUTPUT_HANDLE: u32 = u32::MAX - 10;
    /// `GetStdHandle` argument for the standard error stream.
    const STD_ERROR_HANDLE: u32 = u32::MAX - 11;
    /// `WriteFile` failure indicator.
    const FALSE: i32 = 0;

    unsafe extern "system" {
        fn GetStdHandle(handle: u32) -> *mut c_void;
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

    pub(super) fn write(stream: Stream, bytes: &[u8]) -> usize {
        // SAFETY: `GetStdHandle` returns either a valid stream handle or a
        // null/invalid value that is checked before use; `WriteFile` receives
        // the slice storage, its length and a pointer to a local that stays
        // alive for the call. The handle is never closed here because it is
        // owned by the process.
        unsafe {
            let handle = GetStdHandle(handle_of(stream));
            if handle.is_null() || handle == usize::MAX as *mut c_void {
                return 0;
            }
            let length = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
            let mut written = 0u32;
            let ok = WriteFile(
                handle,
                bytes.as_ptr(),
                length,
                &mut written,
                core::ptr::null_mut(),
            );
            if ok == FALSE {
                return 0;
            }
            usize::try_from(written).unwrap_or(0)
        }
    }

    pub(super) fn exit(code: i32) -> ! {
        // SAFETY: `ExitProcess` terminates the process; the exit code is
        // reinterpreted as the unsigned value the Win32 API expects.
        unsafe { ExitProcess(code as u32) }
    }
}

#[cfg(unix)]
mod platform {
    use super::Stream;

    const STDOUT: i32 = 1;
    const STDERR: i32 = 2;

    unsafe extern "C" {
        #[link_name = "write"]
        fn sys_write(descriptor: i32, buffer: *const u8, length: usize) -> isize;
        fn _exit(code: i32) -> !;
    }

    fn descriptor_of(stream: Stream) -> i32 {
        match stream {
            Stream::Stdout => STDOUT,
            Stream::Stderr => STDERR,
        }
    }

    pub(super) fn write(stream: Stream, bytes: &[u8]) -> usize {
        // SAFETY: the descriptor is one of the three the process starts with,
        // and the buffer and length describe the same live slice for the
        // duration of the call. A negative result means the write failed and
        // is reported as zero bytes written.
        unsafe {
            let written = sys_write(descriptor_of(stream), bytes.as_ptr(), bytes.len());
            usize::try_from(written).unwrap_or(0)
        }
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
pub(crate) fn write(stream: Stream, bytes: &[u8]) -> usize {
    platform::write(stream, bytes)
}

#[cfg(any(windows, unix))]
pub(crate) fn exit(code: i32) -> ! {
    platform::exit(code)
}
