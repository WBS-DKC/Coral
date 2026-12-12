//! Cross-family external memory and events (compiler design §13.5, draft
//! §10.5).
//!
//! [`SharedBuffer`] is a CUDA allocation created through the virtual-memory
//! management API (`cuMemCreate`) with an exportable handle, mapped into the
//! device address space so kernels can use its [`SharedBuffer::device_address`]
//! directly. [`SharedBuffer::export`] hands out an [`ExternalBuffer`] — the
//! runtime counterpart of `gpu::Buffer::export()` — that another family (for
//! example the Vulkan device of the same physical GPU) imports as its own
//! buffer. [`Device::import_timeline_semaphore`] imports an external timeline
//! semaphore and [`ExternalSemaphore::signal`] records a value on a stream,
//! giving consumers a cross-family ordering point (`gpu::Event::export()`).
//!
//! The NT-handle path is Windows-only (CUDA `CU_MEM_HANDLE_TYPE_WIN32` and
//! Vulkan `VK_KHR_external_memory_win32`/`VK_KHR_external_semaphore_win32`);
//! the allocation itself works on every platform.

#[cfg(windows)]
use std::ffi::c_void;
use std::fmt;

use coralc_device::Capability;
#[cfg(windows)]
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

use crate::device::Device;
use crate::error::GpuError;
use crate::stream::Stream;
#[cfg(windows)]
use crate::sys::{
    CU_EXTERNAL_SEMAPHORE_HANDLE_TYPE_TIMELINE_SEMAPHORE_WIN32, CUDAExternalSemaphoreHandleDesc,
};
use crate::sys::{
    CU_MEM_ACCESS_FLAGS_PROT_READWRITE, CU_MEM_ALLOC_GRANULARITY_MINIMUM,
    CU_MEM_ALLOCATION_TYPE_PINNED, CU_MEM_HANDLE_TYPE_WIN32, CU_MEM_LOCATION_TYPE_DEVICE,
    CUDAExternalSemaphoreSignalParams, CUexternalSemaphore, CUmemAccessDesc, CUmemAllocationProp,
    CUmemGenericAllocationHandle, CUmemLocation,
};

/// A CUDA allocation that can be exported to other families.
///
/// The allocation is granularity-rounded; [`SharedBuffer::len`] reports the
/// mapped capacity. Dropping the value unmaps, frees the address range and
/// releases the allocation.
pub struct SharedBuffer {
    device: Device,
    address: u64,
    len: usize,
    allocation: CUmemGenericAllocationHandle,
}

impl SharedBuffer {
    /// Mapped capacity in bytes (the requested size rounded up to the
    /// driver's allocation granularity).
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the allocation is empty; the driver rejects zero sizes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Device address kernels receive as their buffer pointer.
    #[must_use]
    pub fn device_address(&self) -> u64 {
        self.address
    }

    /// Uploads host bytes to the start of the allocation.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::BufferOverrun`] when `bytes` exceeds the capacity
    /// and the driver error when the copy fails.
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
            (driver.api.cu_memcpy_h_to_d)(self.address, bytes.as_ptr().cast(), bytes.len())
        })?;
        Ok(())
    }

    /// Downloads the start of the allocation into `bytes`.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::BufferOverrun`] when `bytes` exceeds the capacity
    /// and the driver error when the copy fails.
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
            (driver.api.cu_memcpy_d_to_h)(bytes.as_mut_ptr().cast(), self.address, bytes.len())
        })?;
        Ok(())
    }

    /// Exports the allocation as an opaque Win32 NT handle.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::Unsupported`] when the device lacks
    /// [`Capability::ExternalMemory`] and the driver error when the export
    /// fails.
    #[cfg(windows)]
    pub fn export(&self) -> Result<ExternalBuffer, GpuError> {
        if !self
            .device
            .info()
            .capabilities()
            .contains(Capability::ExternalMemory)
        {
            return Err(GpuError::Unsupported {
                capability: Capability::ExternalMemory,
            });
        }
        self.device.make_current()?;
        let driver = self.device.driver();
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: `handle` is a valid out-pointer for the NT handle the
        // driver writes; the allocation is live and exportable.
        driver.check(unsafe {
            (driver.api.cu_mem_export_to_shareable_handle)(
                (&mut handle as *mut *mut c_void).cast(),
                self.allocation,
                CU_MEM_HANDLE_TYPE_WIN32,
                0,
            )
        })?;
        Ok(ExternalBuffer {
            handle: handle as usize as u64,
            len: self.len,
        })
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
}

impl fmt::Debug for SharedBuffer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SharedBuffer")
            .field("device", &self.device.raw_ordinal())
            .field("address", &format_args!("0x{:x}", self.address))
            .field("len", &self.len)
            .finish()
    }
}

impl Drop for SharedBuffer {
    fn drop(&mut self) {
        // Best effort: a failed unmap or release leaves the allocation to
        // context teardown, and `Drop` cannot report it.
        let _ = self.device.make_current();
        let driver = self.device.driver();
        // SAFETY: the address range was mapped from this allocation, which is
        // released exactly once and not referenced afterwards.
        unsafe {
            (driver.api.cu_mem_unmap)(self.address, self.len);
            (driver.api.cu_mem_address_free)(self.address, self.len);
            (driver.api.cu_mem_release)(self.allocation);
        }
    }
}

/// An exportable allocation handle produced by [`SharedBuffer::export`].
///
/// The handle owns the NT handle and closes it on drop; importers must import
/// before the value is dropped.
#[derive(Debug)]
pub struct ExternalBuffer {
    handle: u64,
    len: usize,
}

impl ExternalBuffer {
    /// Opaque Win32 NT handle value, for `VK_KHR_external_memory_win32`.
    #[must_use]
    pub fn win32_handle(&self) -> u64 {
        self.handle
    }

    /// Size of the exported allocation in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the exported allocation is empty; exports always carry a
    /// non-zero size.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[cfg(windows)]
impl Drop for ExternalBuffer {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;

        // SAFETY: the handle came from `cuMemExportToShareableHandle` and is
        // closed exactly once; any importer duplicated it already.
        unsafe {
            CloseHandle(self.handle as usize as *mut c_void);
        }
    }
}

/// A timeline semaphore imported from another family.
///
/// Signals are stream-ordered: a consumer that waits for `value` on another
/// family observes every operation issued on `stream` before the signal.
pub struct ExternalSemaphore {
    device: Device,
    handle: CUexternalSemaphore,
}

impl ExternalSemaphore {
    /// Signals `value` once `stream` reaches the signal operation.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::DeviceMismatch`] for a stream of another device
    /// and the driver error when the signal fails.
    pub fn signal(&self, stream: &Stream, value: u64) -> Result<(), GpuError> {
        if !self.device.same(stream.device()) {
            return Err(GpuError::DeviceMismatch {
                expected: self.device.raw_ordinal().unsigned_abs(),
                found: stream.device().raw_ordinal().unsigned_abs(),
            });
        }
        self.device.make_current()?;
        let driver = self.device.driver();
        let params = CUDAExternalSemaphoreSignalParams::timeline(value);
        // SAFETY: the semaphore was imported into this device's context, the
        // stream belongs to the same context, and `params` is a live value
        // carrying the timeline value.
        driver.check(unsafe {
            (driver.api.cu_signal_external_semaphores)(
                &self.handle,
                &params,
                1,
                stream.raw_stream(),
            )
        })?;
        Ok(())
    }
}

impl fmt::Debug for ExternalSemaphore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExternalSemaphore")
            .field("device", &self.device.raw_ordinal())
            .finish_non_exhaustive()
    }
}

impl Drop for ExternalSemaphore {
    fn drop(&mut self) {
        // Best effort: the driver destroys the imported handle; pending
        // signals must have been synchronized by the caller.
        let _ = self.device.make_current();
        let driver = self.device.driver();
        // SAFETY: the handle was imported once and is destroyed exactly once.
        unsafe {
            (driver.api.cu_destroy_external_semaphore)(self.handle);
        }
    }
}

impl Device {
    /// Allocates `bytes` of exportable device memory (virtual-memory API).
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::Unsupported`] when the device lacks
    /// [`Capability::ExternalMemory`] and a driver [`GpuError`] when the
    /// allocation, mapping or access grant fails.
    pub fn allocate_shared(&self, bytes: usize) -> Result<SharedBuffer, GpuError> {
        if !self
            .info()
            .capabilities()
            .contains(Capability::ExternalMemory)
        {
            return Err(GpuError::Unsupported {
                capability: Capability::ExternalMemory,
            });
        }
        self.make_current()?;
        let driver = self.driver();
        // CUDA 13 rejects a null `win32HandleMetaData` for
        // `CU_MEM_HANDLE_TYPE_WIN32` with CUDA_ERROR_INVALID_VALUE; an
        // all-default SECURITY_ATTRIBUTES is the documented in-process scope.
        #[cfg(windows)]
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 0,
        };
        let prop = CUmemAllocationProp {
            allocation_type: CU_MEM_ALLOCATION_TYPE_PINNED,
            requested_handle_types: CU_MEM_HANDLE_TYPE_WIN32,
            location: CUmemLocation {
                location_type: CU_MEM_LOCATION_TYPE_DEVICE,
                id: self.raw_ordinal(),
            },
            ..CUmemAllocationProp::default()
        };
        #[cfg(windows)]
        let prop = {
            let mut prop = prop;
            prop.win32_handle_metadata = (&mut attributes as *mut SECURITY_ATTRIBUTES).cast();
            prop
        };
        let mut granularity: usize = 0;
        driver.check(unsafe {
            (driver.api.cu_mem_get_allocation_granularity)(
                &mut granularity,
                &prop,
                CU_MEM_ALLOC_GRANULARITY_MINIMUM,
            )
        })?;
        let granularity = granularity.max(1);
        let len = bytes
            .checked_next_multiple_of(granularity)
            .ok_or(GpuError::BufferOverrun {
                requested: bytes,
                available: usize::MAX - granularity,
            })?;
        let mut allocation: CUmemGenericAllocationHandle = 0;
        // SAFETY: `allocation` is a valid out-pointer and `prop` describes a
        // pinned device allocation with an exportable Win32 handle.
        driver.check(unsafe { (driver.api.cu_mem_create)(&mut allocation, len, &prop, 0) })?;
        let mut address: u64 = 0;
        // SAFETY: `address` is a valid out-pointer; the reserved range is
        // freed on every failure path below and in `Drop`.
        if let Err(error) = driver.check(unsafe {
            (driver.api.cu_mem_address_reserve)(&mut address, len, granularity, 0, 0)
        }) {
            // SAFETY: releasing the allocation created above.
            unsafe {
                (driver.api.cu_mem_release)(allocation);
            }
            return Err(error.into());
        }
        // SAFETY: the reserved range covers `len` bytes and the allocation is
        // `len` bytes; the mapping is undone on failure and in `Drop`.
        if let Err(error) =
            driver.check(unsafe { (driver.api.cu_mem_map)(address, len, 0, allocation, 0) })
        {
            // SAFETY: unmapping nothing succeeded yet; the address range and
            // allocation are released exactly once.
            unsafe {
                (driver.api.cu_mem_address_free)(address, len);
                (driver.api.cu_mem_release)(allocation);
            }
            return Err(error.into());
        }
        let access = CUmemAccessDesc {
            location: prop.location,
            flags: CU_MEM_ACCESS_FLAGS_PROT_READWRITE,
        };
        // SAFETY: the mapping is live for `len` bytes; one access descriptor
        // grants read-write access to this device.
        if let Err(error) =
            driver.check(unsafe { (driver.api.cu_mem_set_access)(address, len, &access, 1) })
        {
            // SAFETY: undoing the mapping created above, then the reservation
            // and allocation, each exactly once.
            unsafe {
                (driver.api.cu_mem_unmap)(address, len);
                (driver.api.cu_mem_address_free)(address, len);
                (driver.api.cu_mem_release)(allocation);
            }
            return Err(error.into());
        }
        Ok(SharedBuffer {
            device: self.clone(),
            address,
            len,
            allocation,
        })
    }

    /// Imports an external timeline semaphore from its Win32 NT handle.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::Unsupported`] when the device lacks
    /// [`Capability::ExternalEvents`] and the driver error when the import
    /// fails.
    #[cfg(windows)]
    pub fn import_timeline_semaphore(
        &self,
        win32_handle: u64,
    ) -> Result<ExternalSemaphore, GpuError> {
        if !self
            .info()
            .capabilities()
            .contains(Capability::ExternalEvents)
        {
            return Err(GpuError::Unsupported {
                capability: Capability::ExternalEvents,
            });
        }
        self.make_current()?;
        let driver = self.driver();
        let desc = CUDAExternalSemaphoreHandleDesc::win32(
            CU_EXTERNAL_SEMAPHORE_HANDLE_TYPE_TIMELINE_SEMAPHORE_WIN32,
            win32_handle as usize as *mut c_void,
        );
        let mut handle: CUexternalSemaphore = std::ptr::null_mut();
        // SAFETY: `handle` is a valid out-pointer; `desc` references the live
        // NT handle, which the driver duplicates during the import.
        driver.check(unsafe { (driver.api.cu_import_external_semaphore)(&mut handle, &desc) })?;
        Ok(ExternalSemaphore {
            device: self.clone(),
            handle,
        })
    }
}
