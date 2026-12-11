//! Device-memory buffers owned by the runtime.

use std::fmt;

use crate::device::Device;
use crate::error::GpuError;
use crate::sys::CUdeviceptr;

/// Where a buffer's memory lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Device memory (`cuMemAlloc`).
    Device,
    /// Managed memory shared with the host (`cuMemAllocManaged`).
    Unified,
}

/// One device-memory allocation.
///
/// The buffer owns the allocation for its lifetime: host uploads and
/// downloads use `cuMemcpy` against the same context that allocated it, and
/// dropping the buffer frees the memory. Kernel arguments pass the device
/// address through [`crate::Arg::Buffer`].
pub struct Buffer {
    device: Device,
    pointer: CUdeviceptr,
    len: usize,
    kind: Kind,
}

impl fmt::Debug for Buffer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Buffer")
            .field("device", &self.device.ordinal())
            .field("address", &format_args!("0x{:x}", self.pointer))
            .field("len", &self.len)
            .finish()
    }
}

impl Buffer {
    pub(crate) fn new(device: Device, pointer: CUdeviceptr, len: usize, kind: Kind) -> Self {
        Self {
            device,
            pointer,
            len,
            kind,
        }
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

    /// Whether this is a managed allocation shared with the host.
    #[must_use]
    pub fn is_unified(&self) -> bool {
        self.kind == Kind::Unified
    }

    /// Raw device address, for kernel parameters and view offsets.
    #[must_use]
    pub fn device_address(&self) -> u64 {
        self.pointer
    }

    /// Uploads `bytes` to the start of the buffer.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::BufferOverrun`] when `bytes` is longer than the
    /// allocation and the driver error when the copy fails.
    pub fn copy_from_host(&self, bytes: &[u8]) -> Result<(), GpuError> {
        self.check_len(bytes.len())?;
        if bytes.is_empty() {
            return Ok(());
        }
        self.device.make_current()?;
        let driver = self.device.driver();
        // SAFETY: the destination holds `len` bytes and `bytes` is valid for
        // `bytes.len()` bytes, which `check_len` bounded.
        driver.check(unsafe {
            (driver.api.cu_memcpy_h_to_d)(self.pointer, bytes.as_ptr().cast(), bytes.len())
        })?;
        Ok(())
    }

    /// Downloads the start of the buffer into `bytes`.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::BufferOverrun`] when `bytes` is longer than the
    /// allocation and the driver error when the copy fails.
    pub fn copy_to_host(&self, bytes: &mut [u8]) -> Result<(), GpuError> {
        self.check_len(bytes.len())?;
        if bytes.is_empty() {
            return Ok(());
        }
        self.device.make_current()?;
        let driver = self.device.driver();
        // SAFETY: the source holds `len` bytes and `bytes` is writable for
        // `bytes.len()` bytes, which `check_len` bounded.
        driver.check(unsafe {
            (driver.api.cu_memcpy_d_to_h)(bytes.as_mut_ptr().cast(), self.pointer, bytes.len())
        })?;
        Ok(())
    }

    fn check_len(&self, requested: usize) -> Result<(), GpuError> {
        if requested > self.len {
            return Err(GpuError::BufferOverrun {
                requested,
                available: self.len,
            });
        }
        Ok(())
    }

    /// Device that owns the allocation.
    pub(crate) fn device(&self) -> &Device {
        &self.device
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // Best effort: a failed release leaves the allocation to context
        // teardown, and `Drop` cannot report it.
        let _ = self.device.make_current();
        let driver = self.device.driver();
        // SAFETY: the pointer came from `cuMemAlloc` and is freed exactly
        // once; the buffer owns it exclusively.
        unsafe {
            (driver.api.cu_mem_free)(self.pointer);
        }
    }
}
