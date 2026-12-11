//! Pinned (page-locked) host memory for asynchronous transfers.

use std::fmt;
use std::ptr;
use std::slice;

use crate::device::Device;
use crate::error::GpuError;
use crate::sys::{CU_MEMHOSTALLOC_DEVICEMAP, CU_MEMHOSTALLOC_PORTABLE, CUdeviceptr};

/// A page-locked host allocation mapped into the device address space.
///
/// Pinned memory gives the copy engines stable physical pages, so transfers
/// through [`crate::Stream::copy_to_device_async`] and
/// [`crate::Stream::copy_to_host_async`] need no staging copy. The mapping
/// uses the device-mapped flavour of `cuMemHostAlloc`, so
/// [`device_address`](PinnedBuffer::device_address) is valid for kernel
/// arguments on every device of the allocation's context.
pub struct PinnedBuffer {
    device: Device,
    host: *mut u8,
    device_pointer: CUdeviceptr,
    len: usize,
}

impl fmt::Debug for PinnedBuffer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PinnedBuffer")
            .field("device", &self.device.ordinal())
            .field("address", &format_args!("0x{:x}", self.device_pointer))
            .field("len", &self.len)
            .finish()
    }
}

impl PinnedBuffer {
    pub(crate) fn new(device: Device, bytes: usize) -> Result<Self, GpuError> {
        device.make_current()?;
        let driver = device.driver();
        let mut host: *mut std::ffi::c_void = ptr::null_mut();
        let flags = CU_MEMHOSTALLOC_PORTABLE | CU_MEMHOSTALLOC_DEVICEMAP;
        // SAFETY: `host` is a valid out-pointer; the allocation is released by
        // `Drop` through `cuMemFreeHost`.
        driver.check(unsafe { (driver.api.cu_mem_host_alloc)(&mut host, bytes, flags) })?;
        let mut device_pointer: CUdeviceptr = 0;
        // SAFETY: `host` was allocated with `CU_MEMHOSTALLOC_DEVICEMAP` and
        // `device_pointer` is a valid out-pointer.
        if let Err(error) = driver.check(unsafe {
            (driver.api.cu_mem_host_get_device_pointer)(&mut device_pointer, host, 0)
        }) {
            // SAFETY: `host` was allocated above and nothing else owns it yet.
            unsafe {
                (driver.api.cu_mem_free_host)(host);
            }
            return Err(error.into());
        }
        Ok(Self {
            device,
            host: host.cast(),
            device_pointer,
            len: bytes,
        })
    }

    /// Allocation size in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the allocation is empty; allocations are always non-empty
    /// because the driver rejects zero-byte requests.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Host view of the pinned bytes.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: the allocation spans `len` initialised bytes and lives as
        // long as `self`; shared access borrows `self`.
        unsafe { slice::from_raw_parts(self.host, self.len) }
    }

    /// Mutable host view of the pinned bytes.
    #[must_use]
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: as `as_slice`, exclusive access via `&mut self`.
        unsafe { slice::from_raw_parts_mut(self.host, self.len) }
    }

    /// Device address of the mapping, for kernel arguments and copies.
    #[must_use]
    pub fn device_address(&self) -> u64 {
        self.device_pointer
    }
}

impl Drop for PinnedBuffer {
    fn drop(&mut self) {
        // Best effort: the driver rejects freeing host memory with queued
        // mappings; a failure leaves the release to process teardown.
        let _ = self.device.make_current();
        let driver = self.device.driver();
        // SAFETY: the host pointer came from `cuMemHostAlloc` and is freed
        // exactly once; the buffer owns it exclusively.
        unsafe {
            (driver.api.cu_mem_free_host)(self.host.cast());
        }
    }
}
