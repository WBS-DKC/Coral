//! Logical devices: discovery mapping and the context-owning device handle.
//!
//! Raw driver limits are translated into the portable `coralc_device`
//! vocabulary here, so capability decisions elsewhere (selection, launch
//! validation) never consult CUDA attributes directly. The mapping is a pure
//! function of the limits and is unit-tested against representative compute
//! capabilities.

use std::rc::Rc;

use coralc_device::{Capability, DeviceCapabilities, DeviceId, DeviceInfo, Family};

use crate::buffer::{Buffer, Kind};
use crate::driver::Driver;
use crate::error::{CudaError, GpuError};
use crate::module::Module;
use crate::pinned::PinnedBuffer;
use crate::stream::Stream;
use crate::sys::{CU_MEM_ATTACH_GLOBAL, CUcontext, CUdevice};

/// `CUdevice_attribute` identifiers used during discovery (cuda.h values).
const ATTR_MAX_THREADS_PER_BLOCK: i32 = 1;
const ATTR_MAX_BLOCK_DIM_X: i32 = 2;
const ATTR_MAX_BLOCK_DIM_Y: i32 = 3;
const ATTR_MAX_BLOCK_DIM_Z: i32 = 4;
const ATTR_MAX_GRID_DIM_X: i32 = 5;
const ATTR_MAX_GRID_DIM_Y: i32 = 6;
const ATTR_MAX_GRID_DIM_Z: i32 = 7;
const ATTR_MAX_SHARED_MEMORY_PER_BLOCK: i32 = 8;
const ATTR_TOTAL_CONSTANT_MEMORY: i32 = 9;
const ATTR_COMPUTE_CAPABILITY_MAJOR: i32 = 75;
const ATTR_COMPUTE_CAPABILITY_MINOR: i32 = 76;
const ATTR_MANAGED_MEMORY: i32 = 83;

/// Raw limits of one device, as reported by the driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limits {
    /// Threads per block (`MAX_THREADS_PER_BLOCK`).
    pub(crate) max_threads: u32,
    /// Per-dimension block limits.
    pub(crate) max_block: [u32; 3],
    /// Per-dimension grid limits.
    pub(crate) max_grid: [u32; 3],
    /// Shared memory per block in bytes.
    pub(crate) shared_memory: u32,
    /// Constant memory in bytes.
    pub(crate) constant_memory: i32,
    /// Whether managed (unified) memory is supported.
    pub(crate) managed_memory: i32,
    /// Compute capability as `(major, minor)`.
    pub(crate) compute_capability: (i32, i32),
}

/// Reads the attributes backing [`Limits`].
pub(crate) fn read_limits(driver: &Driver, ordinal: CUdevice) -> Result<Limits, CudaError> {
    let read = |attribute: i32| driver.attribute(ordinal, attribute);
    let to_u32 = |value: i32| u32::try_from(value).unwrap_or(0);
    Ok(Limits {
        max_threads: to_u32(read(ATTR_MAX_THREADS_PER_BLOCK)?),
        max_block: [
            to_u32(read(ATTR_MAX_BLOCK_DIM_X)?),
            to_u32(read(ATTR_MAX_BLOCK_DIM_Y)?),
            to_u32(read(ATTR_MAX_BLOCK_DIM_Z)?),
        ],
        max_grid: [
            to_u32(read(ATTR_MAX_GRID_DIM_X)?),
            to_u32(read(ATTR_MAX_GRID_DIM_Y)?),
            to_u32(read(ATTR_MAX_GRID_DIM_Z)?),
        ],
        shared_memory: to_u32(read(ATTR_MAX_SHARED_MEMORY_PER_BLOCK)?),
        constant_memory: read(ATTR_TOTAL_CONSTANT_MEMORY)?,
        managed_memory: read(ATTR_MANAGED_MEMORY)?,
        compute_capability: (
            read(ATTR_COMPUTE_CAPABILITY_MAJOR)?,
            read(ATTR_COMPUTE_CAPABILITY_MINOR)?,
        ),
    })
}

/// Maps raw driver limits to the portable capability contract.
pub(crate) fn capabilities(limits: &Limits) -> DeviceCapabilities {
    let (major, minor) = limits.compute_capability;
    let at_least = |required_major: i32, required_minor: i32| {
        (major, minor) >= (required_major, required_minor)
    };
    let mut capabilities =
        DeviceCapabilities::new(limits.max_block, limits.max_grid, limits.shared_memory);
    let gated = [
        (limits.managed_memory != 0, Capability::UnifiedMemory),
        (limits.shared_memory > 0, Capability::WorkgroupSharedMemory),
        (limits.constant_memory > 0, Capability::ConstantMemory),
        (at_least(1, 3), Capability::Float64),
        (at_least(5, 3), Capability::Float16),
        (at_least(8, 0), Capability::BFloat16),
        (at_least(8, 0), Capability::AsyncCopy),
        (at_least(8, 9), Capability::Float8),
        (at_least(10, 0), Capability::Float4),
        (at_least(7, 0), Capability::MatrixMultiply),
        (at_least(2, 0), Capability::Atomics),
        (at_least(6, 0), Capability::ExternalMemory),
        (at_least(6, 0), Capability::ExternalEvents),
        (true, Capability::InlineAsm),
        (at_least(3, 5), Capability::DynamicParallelism),
    ];
    for (enabled, capability) in gated {
        if enabled {
            capabilities = capabilities.with(capability);
        }
    }
    capabilities
}

/// Portable description of one device ordinal.
pub(crate) fn info(driver: &Driver, ordinal: u32) -> Result<DeviceInfo, CudaError> {
    let handle = CUdevice::try_from(ordinal).unwrap_or(CUdevice::MAX);
    let name = driver.device_name(handle)?;
    let limits = read_limits(driver, handle)?;
    Ok(DeviceInfo::new(
        DeviceId(ordinal),
        Family::Cuda,
        name,
        capabilities(&limits),
    ))
}

/// An opened device owning its retained primary context.
///
/// Cloning is cheap and shares the context; the context is released only when
/// the last clone — including the copies held by [`Buffer`], [`Stream`],
/// [`Module`] and [`crate::Event`] — is dropped.
#[derive(Clone)]
pub struct Device {
    inner: Rc<DeviceInner>,
}

struct DeviceInner {
    driver: Rc<Driver>,
    ordinal: CUdevice,
    context: CUcontext,
    info: DeviceInfo,
    limits: Limits,
}

impl Drop for DeviceInner {
    fn drop(&mut self) {
        // SAFETY: the context was retained in `Device::open` and every holder
        // of it (this crate's resource types) is gone before this runs.
        unsafe {
            (self.driver.api.cu_device_primary_ctx_release)(self.ordinal);
        }
    }
}

impl Device {
    /// Opens `id` by retaining the device's primary context.
    pub(crate) fn open(driver: Rc<Driver>, id: DeviceId) -> Result<Self, GpuError> {
        let ordinal = CUdevice::try_from(id.0).unwrap_or(CUdevice::MAX);
        let name = driver.device_name(ordinal)?;
        let limits = read_limits(&driver, ordinal)?;
        let mut context: CUcontext = std::ptr::null_mut();
        // SAFETY: `context` is a valid out-pointer; retaining the primary
        // context is paired with the release in `DeviceInner::drop`.
        let retained = unsafe { (driver.api.cu_device_primary_ctx_retain)(&mut context, ordinal) };
        driver.check(retained)?;
        // SAFETY: the retained context handle is live.
        if let Err(error) = driver.check(unsafe { (driver.api.cu_ctx_set_current)(context) }) {
            // SAFETY: releasing the context retained above; nothing else uses
            // it because construction failed.
            unsafe {
                (driver.api.cu_device_primary_ctx_release)(ordinal);
            }
            return Err(error.into());
        }
        Ok(Self {
            inner: Rc::new(DeviceInner {
                driver,
                ordinal,
                context,
                info: DeviceInfo::new(id, Family::Cuda, name, capabilities(&limits)),
                limits,
            }),
        })
    }

    /// Portable description of this device.
    #[must_use]
    pub fn info(&self) -> &DeviceInfo {
        &self.inner.info
    }

    /// Driver ordinal of this device, for `gpu::raw` interop.
    #[must_use]
    pub fn raw_ordinal(&self) -> i32 {
        self.inner.ordinal
    }

    /// Raw `CUcontext` handle for `gpu::raw` interop.
    ///
    /// The context belongs to this device: callers must not release it and
    /// must not use it after the last clone is dropped.
    #[must_use]
    pub fn raw_context(&self) -> *mut std::ffi::c_void {
        self.inner.context
    }

    /// Allocates `bytes` of device memory owned by this device.
    ///
    /// # Errors
    ///
    /// Returns a driver [`CudaError`] when the allocation fails.
    pub fn allocate(&self, bytes: usize) -> Result<Buffer, GpuError> {
        self.make_current()?;
        let mut pointer = 0;
        // SAFETY: `pointer` is a valid out-pointer; the allocation is freed by
        // `Buffer::drop`.
        let allocated = unsafe { (self.inner.driver.api.cu_mem_alloc)(&mut pointer, bytes) };
        self.inner.driver.check(allocated)?;
        Ok(Buffer::new(self.clone(), pointer, bytes, Kind::Device))
    }

    /// Allocates `bytes` of managed (unified) memory shared with the host.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::Unsupported`] when the device has no
    /// [`Capability::UnifiedMemory`], and a driver [`CudaError`] when the
    /// allocation fails.
    pub fn allocate_unified(&self, bytes: usize) -> Result<Buffer, GpuError> {
        if !self
            .inner
            .info
            .capabilities()
            .contains(Capability::UnifiedMemory)
        {
            return Err(GpuError::Unsupported {
                capability: Capability::UnifiedMemory,
            });
        }
        self.make_current()?;
        let mut pointer = 0;
        // SAFETY: `pointer` is a valid out-pointer; managed memory is released
        // by `Buffer::drop` through `cuMemFree`.
        self.inner.driver.check(unsafe {
            (self.inner.driver.api.cu_mem_alloc_managed)(&mut pointer, bytes, CU_MEM_ATTACH_GLOBAL)
        })?;
        Ok(Buffer::new(self.clone(), pointer, bytes, Kind::Unified))
    }

    /// Allocates `bytes` of pinned (page-locked) host memory mapped into this
    /// device's address space.
    ///
    /// # Errors
    ///
    /// Returns a driver [`CudaError`] when the allocation or the mapping
    /// fails.
    pub fn allocate_pinned(&self, bytes: usize) -> Result<PinnedBuffer, GpuError> {
        PinnedBuffer::new(self.clone(), bytes)
    }

    /// Creates one FIFO stream on this device.
    ///
    /// # Errors
    ///
    /// Returns a driver [`CudaError`] when the stream cannot be created.
    pub fn stream(&self) -> Result<Stream, GpuError> {
        self.make_current()?;
        let mut handle = std::ptr::null_mut();
        // SAFETY: `handle` is a valid out-pointer; the stream is destroyed by
        // `Stream::drop`.
        self.inner.driver.check(unsafe {
            (self.inner.driver.api.cu_stream_create)(&mut handle, crate::sys::CREATE_DEFAULT)
        })?;
        Ok(Stream::new(self.clone(), handle))
    }

    /// Loads a PTX module from its assembly text.
    ///
    /// # Errors
    ///
    /// Returns a driver [`CudaError`] when the driver rejects the image (for
    /// example because it targets an unsupported PTX version).
    pub fn load_module(&self, ptx: &str) -> Result<Module, GpuError> {
        self.make_current()?;
        let mut image = Vec::with_capacity(ptx.len() + 1);
        image.extend_from_slice(ptx.as_bytes());
        image.push(0);
        let mut handle = std::ptr::null_mut();
        // SAFETY: `image` is NUL-terminated and alive for the call; the module
        // is unloaded by `Module::drop`.
        self.inner.driver.check(unsafe {
            (self.inner.driver.api.cu_module_load_data)(&mut handle, image.as_ptr().cast())
        })?;
        Ok(Module::new(self.clone(), handle))
    }

    /// Blocks until all work on this device's primary context completes.
    ///
    /// # Errors
    ///
    /// Returns the first driver error the context reports.
    pub fn synchronize(&self) -> Result<(), GpuError> {
        self.make_current()?;
        // SAFETY: no arguments; acts on the current context elected above.
        let synchronized = unsafe { (self.inner.driver.api.cu_ctx_synchronize)() };
        self.inner.driver.check(synchronized)?;
        Ok(())
    }

    /// Re-elects this device's primary context on the calling thread.
    pub(crate) fn make_current(&self) -> Result<(), CudaError> {
        // SAFETY: the context was retained by `Device::open` and nothing
        // releases it while any clone exists.
        self.inner
            .driver
            .check(unsafe { (self.inner.driver.api.cu_ctx_set_current)(self.inner.context) })
    }

    /// Whether two handles refer to the same device ordinal.
    pub(crate) fn same(&self, other: &Device) -> bool {
        self.inner.ordinal == other.inner.ordinal
    }

    /// Device ordinal assigned by the driver.
    pub(crate) fn ordinal(&self) -> u32 {
        u32::try_from(self.inner.ordinal).unwrap_or(0)
    }

    /// Raw limits reported at discovery time.
    pub(crate) fn limits(&self) -> &Limits {
        &self.inner.limits
    }

    /// The driver table backing every operation.
    pub(crate) fn driver(&self) -> &Driver {
        &self.inner.driver
    }
}

#[cfg(test)]
mod tests {
    use coralc_device::Capability;

    use super::{Limits, capabilities};

    fn limits(compute_capability: (i32, i32)) -> Limits {
        Limits {
            max_threads: 1024,
            max_block: [1024, 1024, 64],
            max_grid: [2_147_483_647, 65_535, 65_535],
            shared_memory: 49_152,
            constant_memory: 65_536,
            managed_memory: 1,
            compute_capability,
        }
    }

    #[test]
    fn compute_capability_gates_capabilities() {
        let turing = capabilities(&limits((7, 5)));
        assert!(turing.contains(Capability::MatrixMultiply));
        assert!(turing.contains(Capability::Float16));
        assert!(!turing.contains(Capability::BFloat16));
        assert!(!turing.contains(Capability::AsyncCopy));
        assert!(!turing.contains(Capability::Float8));

        let ampere = capabilities(&limits((8, 6)));
        assert!(ampere.contains(Capability::BFloat16));
        assert!(ampere.contains(Capability::AsyncCopy));
        assert!(!ampere.contains(Capability::Float8));

        let hopper = capabilities(&limits((8, 9)));
        assert!(hopper.contains(Capability::Float8));
        assert!(!hopper.contains(Capability::Float4));

        let blackwell = capabilities(&limits((12, 0)));
        assert!(blackwell.contains(Capability::Float4));
        assert!(blackwell.contains(Capability::UnifiedMemory));
        assert!(blackwell.contains(Capability::ExternalMemory));
        assert!(blackwell.contains(Capability::ExternalEvents));
        assert!(blackwell.contains(Capability::Atomics));
        assert!(blackwell.contains(Capability::InlineAsm));
        assert!(blackwell.contains(Capability::DynamicParallelism));
        assert_eq!(blackwell.max_workgroup(), [1024, 1024, 64]);
        assert_eq!(blackwell.max_grid()[1], 65_535);
        assert_eq!(blackwell.shared_memory_bytes(), 49_152);
    }

    #[test]
    fn missing_constant_and_managed_memory_are_not_claimed() {
        let mut raw = limits((8, 0));
        raw.constant_memory = 0;
        raw.managed_memory = 0;
        let mapped = capabilities(&raw);
        assert!(!mapped.contains(Capability::ConstantMemory));
        assert!(!mapped.contains(Capability::UnifiedMemory));
        assert!(mapped.contains(Capability::WorkgroupSharedMemory));
    }
}
