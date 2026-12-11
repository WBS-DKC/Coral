//! Runtime loading of the CUDA driver library (engineering standard §5.2:
//! this module is part of the registered GPU driver FFI exception).
//!
//! The library is probed by name at runtime and resolved entry points are
//! called through plain function pointers, so no CUDA toolkit, import library
//! or header is required to build the workspace.

use std::ffi::c_void;

use crate::error::LoadError;

#[cfg(windows)]
const CANDIDATES: &[&str] = &["nvcuda.dll"];
#[cfg(unix)]
const CANDIDATES: &[&str] = &["libcuda.so.1", "libcuda.so"];

/// Loaded driver library; unloaded on drop.
pub(crate) struct Library {
    handle: *mut c_void,
}

impl Library {
    /// Probes the platform's candidate library names in order.
    pub(crate) fn open() -> Result<Self, LoadError> {
        for name in CANDIDATES {
            if let Some(handle) = open_library(name) {
                return Ok(Self { handle });
            }
        }
        Err(LoadError::LibraryNotFound { tried: TRIED })
    }

    /// Probes an explicit candidate list, returning the first library found.
    pub(crate) fn open_named(candidates: &[&str]) -> Option<Self> {
        for name in candidates {
            if let Some(handle) = open_library(name) {
                return Some(Self { handle });
            }
        }
        None
    }

    /// Address of one exported symbol, if the library provides it.
    pub(crate) fn symbol(&self, name: &str) -> Option<*mut c_void> {
        symbol_from(self.handle, name)
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: `handle` came from `open_library` and is not used afterwards;
        // every resolved function pointer stays unused after this because the
        // `Driver` that owns the table owns this `Library`.
        unsafe { close_library(self.handle) };
    }
}

#[cfg(windows)]
const TRIED: &str = "nvcuda.dll";

#[cfg(unix)]
const TRIED: &str = "libcuda.so.1, libcuda.so";

#[cfg(windows)]
fn open_library(name: &str) -> Option<*mut c_void> {
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;

    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is NUL-terminated and alive for the call; the returned
    // module handle is owned by `Library` and released on drop.
    let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
    (!handle.is_null()).then_some(handle)
}

#[cfg(windows)]
fn symbol_from(handle: *mut c_void, name: &str) -> Option<*mut c_void> {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;

    let mut bytes = Vec::with_capacity(name.len() + 1);
    bytes.extend_from_slice(name.as_bytes());
    bytes.push(0);
    // SAFETY: `handle` came from `LoadLibraryW` and outlives the call; `bytes`
    // is a NUL-terminated ASCII symbol name.
    let procedure = unsafe { GetProcAddress(handle, bytes.as_ptr()) };
    procedure.map(|function| function as *const () as *mut c_void)
}

#[cfg(windows)]
unsafe fn close_library(handle: *mut c_void) {
    use windows_sys::Win32::Foundation::FreeLibrary;

    // SAFETY: guaranteed by the caller; the handle is not used afterwards.
    unsafe {
        FreeLibrary(handle);
    }
}

#[cfg(unix)]
fn open_library(name: &str) -> Option<*mut c_void> {
    let name = std::ffi::CString::new(name).ok()?;
    // SAFETY: `name` is a valid NUL-terminated string; immediate binding with
    // local visibility is the standard probe mode.
    let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    (!handle.is_null()).then_some(handle)
}

#[cfg(unix)]
fn symbol_from(handle: *mut c_void, name: &str) -> Option<*mut c_void> {
    let name = std::ffi::CString::new(name).ok()?;
    // SAFETY: `handle` came from `dlopen` and outlives the call; `name` is a
    // NUL-terminated symbol name.
    let symbol = unsafe { libc::dlsym(handle, name.as_ptr()) };
    (!symbol.is_null()).then_some(symbol)
}

#[cfg(unix)]
unsafe fn close_library(handle: *mut c_void) {
    // SAFETY: guaranteed by the caller; the handle is not used afterwards.
    unsafe {
        libc::dlclose(handle);
    }
}
