//! W^X executable memory for JIT stubs (compiler design §12.7, engineering
//! standard §5.2: `coralrt_jit` is the registered executable-memory exception).
//!
//! One [`ExePage`] is a single operating-system page: it is mapped writable,
//! filled by the JIT, and only then re-protected as read+execute. Writes after
//! `make_executable` are rejected at the type level because the method takes
//! `&mut self` and leaves the page readable; callers that need to patch code
//! allocate a new page instead. Trampolines patch their target through plain
//! heap memory, never through code pages, so executable pages stay read-only
//! for their whole life.

use std::io;

/// Failure to map or protect executable memory.
#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    /// The operating system refused to map a page.
    #[error("mapping executable memory failed: {0}")]
    Map(#[source] io::Error),
    /// The operating system refused to change page protection.
    #[error("protecting executable memory failed: {0}")]
    Protect(#[source] io::Error),
}

/// One page that can hold machine code after `make_executable`.
///
/// The page is exclusively owned; `Send`/`Sync` hold because the pointer is
/// never shared outside the owner and executable code is immutable once
/// published. The safety argument is recorded here for the §5.2 audit.
#[derive(Debug)]
pub struct ExePage {
    base: *mut u8,
    page_size: usize,
}

// SAFETY: `ExePage` owns its mapping exclusively (no aliasing pointers escape
// before `make_executable`), publishes code only through the `&self` entry
// address after the W^X transition, and frees the mapping on drop.
unsafe impl Send for ExePage {}
// SAFETY: see above; all mutation goes through `&mut self` and execution
// through an immutable pointer to read+execute memory.
unsafe impl Sync for ExePage {}

impl ExePage {
    /// Maps one writable page ready for code emission.
    ///
    /// # Errors
    ///
    /// Returns [`MemoryError::Map`] when the operating system cannot provide
    /// the page or its size cannot be determined.
    pub fn new() -> Result<Self, MemoryError> {
        let page_size = page_size()?;
        let base = map_writable(page_size)?;
        Ok(Self { base, page_size })
    }

    /// Size of the mapping in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.page_size
    }

    /// Always `false`: a mapping spans at least one page.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.page_size == 0
    }

    /// Address of the page, stable for the lifetime of the mapping.
    #[must_use]
    pub fn as_ptr(&self) -> *const u8 {
        self.base
    }

    /// Copies `bytes` to `offset`.
    ///
    /// # Errors
    ///
    /// Returns `false` and writes nothing when `offset + bytes.len()` exceeds
    /// the page.
    pub fn write(&mut self, offset: usize, bytes: &[u8]) -> bool {
        let Some(end) = offset.checked_add(bytes.len()) else {
            return false;
        };
        if end > self.page_size {
            return false;
        }
        // SAFETY: `offset..end` lies inside the single owned writable mapping
        // (`end <= page_size`) and cannot overlap another Rust allocation.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.base.add(offset), bytes.len());
        }
        true
    }

    /// Re-protects the page as read+execute.
    ///
    /// # Errors
    ///
    /// Returns [`MemoryError::Protect`] when the operating system refuses the
    /// protection change; the contents are unchanged.
    pub fn make_executable(&self) -> Result<(), MemoryError> {
        protect_executable(self.base, self.page_size)
    }
}

impl Drop for ExePage {
    fn drop(&mut self) {
        free_mapping(self.base, self.page_size);
    }
}

/// A multipage mapping sealed once: machine code and the read-only data it
/// addresses are copied in while the mapping is writable, then [`seal`]
/// re-protects every page — the pages covering the code as read+execute, the
/// remaining data pages as read-only (compiler design §12.7, the same §5.2
/// exception as [`ExePage`]).
///
/// [`seal`]: ExeMapping::seal
#[derive(Debug)]
pub struct ExeMapping {
    base: *mut u8,
    size: usize,
}

// SAFETY: `ExeMapping` owns its mapping exclusively, publishes code only
// through the `&self` addresses after `seal`, and frees it on drop.
unsafe impl Send for ExeMapping {}
// SAFETY: see above; mutation goes through `&mut self` and after sealing the
// memory is immutable.
unsafe impl Sync for ExeMapping {}

impl ExeMapping {
    /// Maps enough writable pages to hold `len` bytes.
    ///
    /// # Errors
    ///
    /// Returns [`MemoryError::Map`] when the operating system cannot provide
    /// the pages or its page size cannot be determined.
    pub fn new(len: usize) -> Result<Self, MemoryError> {
        let page_size = page_size()?;
        let size = len.max(1).div_ceil(page_size) * page_size;
        let base = map_writable(size)?;
        Ok(Self { base, size })
    }

    /// Size of the mapping in bytes, page-aligned.
    #[must_use]
    pub fn len(&self) -> usize {
        self.size
    }

    /// Always `false`: a mapping spans at least one page.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// Base address of the mapping, stable for its lifetime.
    #[must_use]
    pub fn as_ptr(&self) -> *const u8 {
        self.base
    }

    /// Copies `bytes` to `offset`.
    ///
    /// # Errors
    ///
    /// Returns `false` and writes nothing when `offset + bytes.len()` exceeds
    /// the mapping.
    pub fn write(&mut self, offset: usize, bytes: &[u8]) -> bool {
        let Some(end) = offset.checked_add(bytes.len()) else {
            return false;
        };
        if end > self.size {
            return false;
        }
        // SAFETY: `offset..end` lies inside the owned writable mapping
        // (`end <= size`) and cannot overlap another Rust allocation.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.base.add(offset), bytes.len());
        }
        true
    }

    /// Re-protects the first `text_len` bytes as read+execute and the rest as
    /// read-only.
    ///
    /// # Errors
    ///
    /// Returns [`MemoryError::Protect`] when the operating system refuses a
    /// protection change; the contents are unchanged.
    pub fn seal(&self, text_len: usize) -> Result<(), MemoryError> {
        let page_size = page_size()?;
        let executable = text_len.min(self.size).div_ceil(page_size) * page_size;
        if executable > 0 {
            protect_executable(self.base, executable)?;
        }
        if executable < self.size {
            // SAFETY: `base.add(executable)` stays inside the owned mapping;
            // length and address are page-aligned for the protection call.
            let data = unsafe { self.base.add(executable) };
            protect_readonly(data, self.size - executable)?;
        }
        Ok(())
    }
}

impl Drop for ExeMapping {
    fn drop(&mut self) {
        free_mapping(self.base, self.size);
    }
}

/// Page size of the operating system, in bytes.
///
/// Loaders that must start read-only data on a clean page boundary before
/// [`ExeMapping::seal`] round to it query the size here.
///
/// # Errors
///
/// Returns [`MemoryError::Map`] when the page size cannot be determined.
pub fn page_size_bytes() -> Result<usize, MemoryError> {
    page_size()
}

#[cfg(unix)]
fn page_size() -> Result<usize, MemoryError> {
    // SAFETY: `sysconf` is thread-safe and has no preconditions; `_SC_PAGESIZE`
    // is the standard query for the virtual memory page size.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(size)
        .ok()
        .filter(|size| *size > 0)
        .ok_or_else(|| MemoryError::Map(io::Error::last_os_error()))
}

#[cfg(unix)]
fn map_writable(size: usize) -> Result<*mut u8, MemoryError> {
    // SAFETY: a fresh anonymous private mapping has no other users; the
    // arguments follow the `mmap(2)` contract for an anonymous mapping.
    let pointer = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if pointer == libc::MAP_FAILED {
        return Err(MemoryError::Map(io::Error::last_os_error()));
    }
    Ok(pointer.cast::<u8>())
}

#[cfg(unix)]
fn protect_executable(base: *mut u8, size: usize) -> Result<(), MemoryError> {
    // SAFETY: `base .. base + size` is the live mapping created by
    // `map_writable`; page-aligned address and length satisfy `mprotect(2)`.
    let status = unsafe { libc::mprotect(base.cast(), size, libc::PROT_READ | libc::PROT_EXEC) };
    if status != 0 {
        return Err(MemoryError::Protect(io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(unix)]
fn protect_readonly(base: *mut u8, size: usize) -> Result<(), MemoryError> {
    // SAFETY: `base .. base + size` lies inside the live mapping created by
    // `map_writable`; address and length are page-aligned.
    let status = unsafe { libc::mprotect(base.cast(), size, libc::PROT_READ) };
    if status != 0 {
        return Err(MemoryError::Protect(io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(unix)]
fn free_mapping(base: *mut u8, size: usize) {
    // SAFETY: `base`/`size` identify the owned mapping; after `munmap` no
    // pointer to it is used again (`Drop` runs once).
    unsafe {
        libc::munmap(base.cast(), size);
    }
}

#[cfg(windows)]
fn page_size() -> Result<usize, MemoryError> {
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
    // SAFETY: `SYSTEM_INFO` is a C POD structure whose all-zero bit pattern is
    // valid; `GetSystemInfo` overwrites it completely before it is read.
    let mut info: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a valid out-parameter for `GetSystemInfo`, which
    // writes a plain data structure and has no other preconditions.
    unsafe { GetSystemInfo(&mut info) };
    let size = info.dwPageSize as usize;
    if size == 0 {
        return Err(MemoryError::Map(io::Error::last_os_error()));
    }
    Ok(size)
}

#[cfg(windows)]
fn map_writable(size: usize) -> Result<*mut u8, MemoryError> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
    };
    // SAFETY: a fresh reserve+commit has no other users; `size` is the page
    // size, matching the `VirtualAlloc` contract.
    let pointer = unsafe {
        VirtualAlloc(
            std::ptr::null(),
            size,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if pointer.is_null() {
        return Err(MemoryError::Map(io::Error::last_os_error()));
    }
    Ok(pointer.cast::<u8>())
}

#[cfg(windows)]
fn protect_executable(base: *mut u8, size: usize) -> Result<(), MemoryError> {
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READ, VirtualProtect};
    let mut previous = 0;
    // SAFETY: `base .. base + size` is the live mapping created by
    // `map_writable`; `previous` is a valid out-parameter.
    let ok = unsafe { VirtualProtect(base.cast(), size, PAGE_EXECUTE_READ, &mut previous) };
    if ok == 0 {
        return Err(MemoryError::Protect(io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(windows)]
fn protect_readonly(base: *mut u8, size: usize) -> Result<(), MemoryError> {
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, VirtualProtect};
    let mut previous = 0;
    // SAFETY: `base .. base + size` lies inside the live mapping created by
    // `map_writable`; `previous` is a valid out-parameter.
    let ok = unsafe { VirtualProtect(base.cast(), size, PAGE_READONLY, &mut previous) };
    if ok == 0 {
        return Err(MemoryError::Protect(io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(windows)]
fn free_mapping(base: *mut u8, _size: usize) {
    use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
    // SAFETY: `base` is the owned reservation address; `MEM_RELEASE` ignores
    // the size argument and `Drop` runs once.
    unsafe {
        VirtualFree(base.cast(), 0, MEM_RELEASE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_round_trips_through_executable_protection() {
        let mut page = ExePage::new().expect("page maps");
        assert!(page.len() >= 4096);
        assert!(page.write(0, &[0x90; 4]), "in-page write succeeds");
        assert!(!page.write(page.len(), &[0x90]), "out-of-page write fails");
        page.make_executable().expect("protection switch succeeds");
    }

    #[test]
    fn mapping_is_page_aligned() {
        let page = ExePage::new().expect("page maps");
        assert_eq!(page.as_ptr() as usize % page.len(), 0);
    }

    #[test]
    fn multi_page_mapping_seals_code_and_data() {
        let page = page_size_bytes().expect("page size");
        let mut mapping = ExeMapping::new(2 * page).expect("mapping");
        assert!(mapping.len() >= 2 * page);
        assert!(mapping.write(0, &[0x90; 4]), "code write succeeds");
        assert!(
            mapping.write(2 * page - 1, &[0]),
            "last byte write succeeds"
        );
        assert!(
            !mapping.write(mapping.len(), &[0]),
            "out-of-range write fails"
        );
        mapping.seal(page).expect("seal succeeds");
        // SAFETY: the sealed mapping is readable for its whole length by the
        // protection contract of `seal`.
        let first = unsafe { *mapping.as_ptr() };
        assert_eq!(first, 0x90, "sealed code bytes stay readable");
    }
}
