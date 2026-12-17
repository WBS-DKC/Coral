//! W^X executable memory for JIT stubs (compiler design §12.7, engineering
//! standard §5.2: `coralrt_jit` is the registered executable-memory exception).
//!
//! One [`ExePage`] is a single operating-system page: it is mapped writable,
//! filled by the JIT, and only then re-protected as read+execute. Writes after
//! the W^X transition are rejected twice over: [`ExePage::make_executable`]
//! and [`ExeMapping::seal`] take `&mut self`, so no write borrow can outlive
//! the call, and both mark the mapping sealed, after which every [`write`]
//! returns `false` without touching the memory. A caller that needs to patch
//! code allocates a new page instead. Trampolines patch their target through
//! plain heap memory, never through code pages, so executable pages stay
//! read-only for their whole life.
//!
//! Coherence: `protect_executable` is the only place this module turns memory
//! executable, and it ends every successful transition with `flush_icache` —
//! `FlushInstructionCache` on Windows, a real instruction-cache clear on Unix
//! aarch64. Because no write is ever accepted after the transition, that single
//! barrier per [`ExePage::make_executable`] and per [`ExeMapping::seal`] covers
//! every path that publishes machine code.
//!
//! [`write`]: ExeMapping::write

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
    /// The requested length does not round up to a whole number of pages that
    /// still fits the address space.
    #[error("a mapping of {0} bytes does not fit the address space")]
    TooLarge(usize),
    /// The operating system reports a page size that is not a power of two.
    #[error("the system page size {0:#x} is not a non-zero power of two")]
    PageSize(usize),
}

/// Rounds `len` up to whole pages, rejecting a result that does not fit.
fn round_pages(len: usize, page_size: usize) -> Result<usize, MemoryError> {
    if page_size == 0 || !page_size.is_power_of_two() {
        return Err(MemoryError::PageSize(page_size));
    }
    len.div_ceil(page_size)
        .checked_mul(page_size)
        .ok_or(MemoryError::TooLarge(len))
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
    executable: bool,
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
        Ok(Self {
            base,
            page_size,
            executable: false,
        })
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
    /// Returns `false` and writes nothing when the page is already executable
    /// or `offset + bytes.len()` exceeds it.
    pub fn write(&mut self, offset: usize, bytes: &[u8]) -> bool {
        if self.executable {
            return false;
        }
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

    /// Whether [`ExePage::make_executable`] already switched the page.
    #[must_use]
    pub fn is_executable(&self) -> bool {
        self.executable
    }

    /// Re-protects the page as read+execute and closes it for writing.
    ///
    /// A successful switch ends with the instruction-cache barrier of
    /// `flush_icache`, so the stub written before the call is fetchable.
    ///
    /// # Errors
    ///
    /// Returns [`MemoryError::Protect`] when the operating system refuses the
    /// protection change; the contents and the writable state are unchanged.
    pub fn make_executable(&mut self) -> Result<(), MemoryError> {
        protect_executable(self.base, self.page_size)?;
        self.executable = true;
        Ok(())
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
    sealed: bool,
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
    /// the pages or its page size cannot be determined, and
    /// [`MemoryError::TooLarge`] when `len` does not round up to a mapping that
    /// fits the address space.
    pub fn new(len: usize) -> Result<Self, MemoryError> {
        let page_size = page_size()?;
        let size = round_pages(len.max(1), page_size)?;
        let base = map_writable(size)?;
        Ok(Self {
            base,
            size,
            sealed: false,
        })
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
    /// Returns `false` and writes nothing when the mapping is sealed or
    /// `offset + bytes.len()` exceeds it.
    pub fn write(&mut self, offset: usize, bytes: &[u8]) -> bool {
        if self.sealed {
            return false;
        }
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

    /// Whether [`ExeMapping::seal`] already re-protected the mapping.
    #[must_use]
    pub fn is_sealed(&self) -> bool {
        self.sealed
    }

    /// Re-protects the first `text_len` bytes as read+execute and the rest as
    /// read-only, closing the mapping for writing.
    ///
    /// The executable half ends with one instruction-cache barrier
    /// (`flush_icache`); `seal(0)` turns nothing fetchable and therefore runs
    /// none. Every later [`ExeMapping::write`] is rejected, so no patched
    /// instruction can escape without that barrier.
    ///
    /// # Errors
    ///
    /// Returns [`MemoryError::Protect`] when the operating system refuses a
    /// protection change; the contents and the writable state are unchanged.
    pub fn seal(&mut self, text_len: usize) -> Result<(), MemoryError> {
        let page_size = page_size()?;
        let executable = round_pages(text_len.min(self.size), page_size)?;
        if executable > 0 {
            protect_executable(self.base, executable)?;
        }
        if executable < self.size {
            // SAFETY: `base.add(executable)` stays inside the owned mapping;
            // length and address are page-aligned for the protection call.
            let data = unsafe { self.base.add(executable) };
            protect_readonly(data, self.size - executable)?;
        }
        self.sealed = true;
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

/// The system page size, checked to be a non-zero power of two.
fn page_size() -> Result<usize, MemoryError> {
    let size = os_page_size()?;
    if !size.is_power_of_two() {
        return Err(MemoryError::PageSize(size));
    }
    Ok(size)
}

#[cfg(unix)]
fn os_page_size() -> Result<usize, MemoryError> {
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
    flush_icache(base, size);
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
fn os_page_size() -> Result<usize, MemoryError> {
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
    flush_icache(base, size);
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

// Test seam: barriers applied by the calling thread (§5.2 audit evidence).
//
// The counter is thread-local, so a unit test can assert an exact delta even
// though `cargo test` runs the suite on many threads: every transition below
// happens on the thread that requested it.
#[cfg(test)]
thread_local! {
    static BARRIERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Barriers applied by this thread so far.
#[cfg(test)]
pub(crate) fn icache_barriers() -> usize {
    BARRIERS.with(|count| count.get())
}

/// Instruction-cache coherence barrier for the range `base .. base + size`.
///
/// Called by `protect_executable` after the operating system has agreed that
/// the range is fetchable, which makes it the single coherence point of this
/// module: `ExePage::make_executable` (trampolines) and `ExeMapping::seal`
/// (loaded cache images) both arrive here, and no accepted write can postdate
/// it because both types refuse writes once sealed.
fn flush_icache(base: *mut u8, size: usize) {
    // The seam records the dispatch on every host: that is what the unit tests
    // can observe here. The platform call behind it is only verifiable on the
    // architecture it serves (arm64 hardware, Windows on any arch).
    #[cfg(test)]
    BARRIERS.with(|count| count.set(count.get() + 1));
    platform_flush_icache(base, size);
}

// `FlushInstructionCache`/`GetCurrentProcess` from kernel32.
//
// `windows-sys` gates these behind `Win32_System_Diagnostics_Debug` and
// `Win32_System_Threading`, which the workspace does not enable, so the two
// declarations live here instead of widening a shared dependency.
#[cfg(windows)]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut std::ffi::c_void;
    fn FlushInstructionCache(
        process: *mut std::ffi::c_void,
        base_address: *const u8,
        size: usize,
    ) -> i32;
}

#[cfg(windows)]
fn platform_flush_icache(base: *mut u8, size: usize) {
    // SAFETY: `GetCurrentProcess` returns the pseudo-handle of the calling
    // process, valid for `FlushInstructionCache`, and `base .. base + size` is
    // the live mapping that was just switched to read+execute.
    let flushed = unsafe { FlushInstructionCache(GetCurrentProcess(), base, size) } != 0;
    debug_assert!(
        flushed,
        "FlushInstructionCache rejected a live mapping: {}",
        io::Error::last_os_error()
    );
}

// Darwin's `sys_icache_invalidate` (`<libkern/OSCacheControl.h>`, libSystem).
#[cfg(all(unix, target_arch = "aarch64", target_vendor = "apple"))]
unsafe extern "C" {
    fn sys_icache_invalidate(start: *mut std::ffi::c_void, len: usize);
}

#[cfg(all(unix, target_arch = "aarch64", target_vendor = "apple"))]
fn platform_flush_icache(base: *mut u8, size: usize) {
    // SAFETY: `base .. base + size` is the mapping that was just made
    // executable; the call only inspects that range and is thread-safe.
    unsafe { sys_icache_invalidate(base.cast(), size) };
}

// The libgcc/libcompiler-rt backing of `__builtin___clear_cache`.
#[cfg(all(unix, target_arch = "aarch64", not(target_vendor = "apple")))]
unsafe extern "C" {
    fn __clear_cache(start: *mut u8, end: *mut u8);
}

#[cfg(all(unix, target_arch = "aarch64", not(target_vendor = "apple")))]
fn platform_flush_icache(base: *mut u8, size: usize) {
    // SAFETY: `base .. base + size` is the live mapping that was just made
    // executable; the arguments are the half-open range the builtin takes.
    unsafe { __clear_cache(base, base.wrapping_add(size)) };
}

#[cfg(all(unix, not(target_arch = "aarch64")))]
fn platform_flush_icache(_base: *mut u8, _size: usize) {
    // x86-64 snoops stores into the instruction cache, so a write that is
    // visible in the data cache is fetchable; no barrier is defined for it.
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
        assert!(page.is_executable(), "the transition is recorded");
    }

    #[test]
    fn writes_are_rejected_once_the_memory_is_published() {
        let page = page_size_bytes().expect("page size");
        let mut small = ExePage::new().expect("page maps");
        assert!(small.write(0, &[0x90; 4]), "a fresh page accepts writes");
        small.make_executable().expect("protect succeeds");
        assert!(
            !small.write(0, &[0xC3]),
            "an executable page rejects writes instead of faulting"
        );

        let mut mapping = ExeMapping::new(2 * page).expect("mapping");
        assert!(
            mapping.write(0, &[0x90; 4]),
            "a fresh mapping accepts writes"
        );
        mapping.seal(page).expect("seal succeeds");
        assert!(mapping.is_sealed(), "the seal is recorded");
        assert!(
            !mapping.write(0, &[0xC3]),
            "a sealed mapping rejects writes instead of faulting"
        );
        assert!(
            !mapping.write(page, &[0xC3]),
            "the read-only half rejects writes too"
        );
        // SAFETY: a sealed mapping is readable for its whole length.
        let first = unsafe { *mapping.as_ptr() };
        assert_eq!(first, 0x90, "the rejected write left the code untouched");
    }

    #[test]
    fn page_rounding_rejects_unrepresentable_sizes() {
        // `seal(0)` keeps every page read-only data; `ExeMapping::new` maps its
        // first page through `len.max(1)` instead.
        assert_eq!(round_pages(0, 4096).expect("no page"), 0);
        assert_eq!(round_pages(4096, 4096).expect("exact"), 4096);
        assert_eq!(round_pages(4097, 4096).expect("two pages"), 8192);
        // The pre-fix `div_ceil * page_size` wrapped here and mapped page 0.
        assert!(matches!(
            round_pages(usize::MAX, 4096),
            Err(MemoryError::TooLarge(_))
        ));
        assert!(matches!(round_pages(1, 0), Err(MemoryError::PageSize(0))));
        assert!(matches!(
            round_pages(1, 3072),
            Err(MemoryError::PageSize(3072))
        ));
        assert!(matches!(
            ExeMapping::new(usize::MAX),
            Err(MemoryError::TooLarge(_))
        ));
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

    #[test]
    fn every_executable_transition_runs_one_coherence_barrier() {
        // Transition point 1: `ExePage::make_executable` (the trampoline path).
        let mut page = ExePage::new().expect("page maps");
        assert!(page.write(0, &[0x90; 4]), "the stub is written first");
        let before = icache_barriers();
        page.make_executable().expect("protect succeeds");
        assert_eq!(
            icache_barriers(),
            before + 1,
            "publishing a page applies exactly one barrier"
        );

        // Transition point 2: `ExeMapping::seal` (the loaded-image path).
        let page_len = page_size_bytes().expect("page size");
        let mut mapping = ExeMapping::new(2 * page_len).expect("mapping");
        assert!(
            mapping.write(0, &[0x90; 4]),
            "code is written before sealing"
        );
        assert!(mapping.write(page_len, &[7]), "and so is data");
        let before = icache_barriers();
        mapping.seal(page_len).expect("seal succeeds");
        assert_eq!(
            icache_barriers(),
            before + 1,
            "sealing one executable region applies exactly one barrier"
        );
    }

    #[test]
    fn a_second_transition_barriers_again() {
        // The barrier is per transition, not a one-shot process flag: a second
        // page published after the first must be flushed on its own.
        let mut first = ExePage::new().expect("page maps");
        first.make_executable().expect("protect succeeds");
        let before = icache_barriers();
        let mut second = ExePage::new().expect("page maps");
        second.make_executable().expect("protect succeeds");
        assert_eq!(
            icache_barriers(),
            before + 1,
            "the second page barriers too"
        );
    }

    #[test]
    fn a_transition_that_never_happens_runs_no_barrier() {
        // Nothing became fetchable, so nothing needs invalidating: a refused
        // protection change and a data-only seal must leave the seam alone.
        let before = icache_barriers();
        let error = protect_executable(std::ptr::null_mut(), page_size_bytes().expect("size"))
            .expect_err("the null address is not a mapping");
        assert!(matches!(error, MemoryError::Protect(_)));
        assert_eq!(
            icache_barriers(),
            before,
            "a failed protect runs no barrier"
        );

        let page_len = page_size_bytes().expect("page size");
        let mut mapping = ExeMapping::new(page_len).expect("mapping");
        mapping.seal(0).expect("a data-only seal succeeds");
        assert_eq!(
            icache_barriers(),
            before,
            "sealing without an executable region runs no barrier"
        );
    }
}
