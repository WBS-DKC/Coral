//! Device-side error slots: the shared status cell between a kernel and its
//! host launcher.
//!
//! ABI: a slot is eight bytes of device memory — a 32-bit `code` at offset 0
//! and a 32-bit `payload` at offset 4, both little-endian. Kernels report the
//! first error with a compare-and-swap from zero, so concurrent writers keep
//! the first report while later ones drop theirs; the host reads the slot at
//! a synchronisation point and clears it before reuse.

use crate::buffer::Buffer;
use crate::device::Device;
use crate::error::{GpuError, KernelAbort};

/// A cleared, kernel-writable error slot on one device.
pub struct ErrorSlot {
    buffer: Buffer,
}

impl ErrorSlot {
    /// Allocates a zeroed slot on `device`.
    ///
    /// # Errors
    ///
    /// Returns a driver error when the allocation or the initial clear fails.
    pub fn allocate(device: &Device) -> Result<Self, GpuError> {
        let slot = Self {
            buffer: device.allocate(8)?,
        };
        slot.clear()?;
        Ok(slot)
    }

    /// Device address kernels receive as their slot pointer parameter.
    #[must_use]
    pub fn device_address(&self) -> u64 {
        self.buffer.device_address()
    }

    /// Overwrites the slot with "no error".
    ///
    /// Call this after the producing launches completed; clearing a slot that
    /// queued kernels still write races with them at the driver's discretion.
    ///
    /// # Errors
    ///
    /// Returns a driver error when the upload fails.
    pub fn clear(&self) -> Result<(), GpuError> {
        self.buffer.copy_from_host(&[0u8; 8])
    }

    /// Reads the slot; `Some` when a kernel reported an error.
    ///
    /// # Errors
    ///
    /// Returns a driver error when the download fails.
    pub fn read(&self) -> Result<Option<KernelAbort>, GpuError> {
        let mut bytes = [0u8; 8];
        self.buffer.copy_to_host(&mut bytes)?;
        let code = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let payload = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if code == 0 {
            return Ok(None);
        }
        Ok(Some(KernelAbort { code, payload }))
    }

    pub(crate) fn buffer(&self) -> &Buffer {
        &self.buffer
    }
}
