//! CUDA driver API surface used by this crate: C types, status constants, the
//! resolved entry-point table and the symbol resolver.
//!
//! Signatures follow `cuda.h` of CUDA 13.0; entry points are resolved at
//! runtime, with the versioned export preferred and the legacy name as
//! fallback (`cuMemAlloc_v2` etc.).

use std::ffi::{c_char, c_void};

use crate::error::LoadError;
use crate::loader::Library;

/// Driver status code (`CUresult`).
pub(crate) type CUresult = i32;
/// Device ordinal handle (`CUdevice`).
pub(crate) type CUdevice = i32;
/// Device pointer value (`CUdeviceptr`).
pub(crate) type CUdeviceptr = u64;
/// Primary or explicit context handle (`CUcontext`).
pub(crate) type CUcontext = *mut c_void;
/// Loaded module handle (`CUmodule`).
pub(crate) type CUmodule = *mut c_void;
/// Kernel function handle (`CUfunction`).
pub(crate) type CUfunction = *mut c_void;
/// Stream handle (`CUstream`); null is the legacy default stream.
pub(crate) type CUstream = *mut c_void;
/// Event handle (`CUevent`).
pub(crate) type CUevent = *mut c_void;
/// Virtual-memory allocation handle (`CUmemGenericAllocationHandle`).
pub(crate) type CUmemGenericAllocationHandle = u64;
/// External semaphore handle (`CUexternalSemaphore`), opaque to the driver.
pub(crate) type CUexternalSemaphore = *mut c_void;

/// `OBJECT_ATTRIBUTES` (Win64 layout): where CUDA 13 looks for security
/// attributes on `CU_MEM_HANDLE_TYPE_WIN32` allocations.
///
/// `CUmemAllocationProp::win32HandleMetaData` is documented as a
/// `POBJECT_ATTRIBUTES`; passing a plain `SECURITY_ATTRIBUTES` hands the
/// driver a shorter buffer, and the fields past `Length` it reads
/// (`Attributes`, `SecurityDescriptor`) become uninitialised stack bytes.
/// A zeroed structure with only `Length` set scopes the handle to the
/// calling process under the default security descriptor.
#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ObjectAttributes {
    /// `sizeof(OBJECT_ATTRIBUTES)`; the driver validates it.
    pub(crate) length: u32,
    pub(crate) reserved0: u32,
    pub(crate) root_directory: *mut c_void,
    pub(crate) object_name: *mut c_void,
    pub(crate) attributes: u32,
    pub(crate) reserved1: u32,
    pub(crate) security_descriptor: *mut c_void,
    pub(crate) security_quality_of_service: *mut c_void,
}

#[cfg(windows)]
impl ObjectAttributes {
    /// A process-scoped object name with the default security descriptor.
    pub(crate) fn process_scoped() -> Self {
        Self {
            length: std::mem::size_of::<Self>() as u32,
            reserved0: 0,
            root_directory: std::ptr::null_mut(),
            object_name: std::ptr::null_mut(),
            attributes: 0,
            reserved1: 0,
            security_descriptor: std::ptr::null_mut(),
            security_quality_of_service: std::ptr::null_mut(),
        }
    }
}

/// `CUmemLocation`: where an allocation lives.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct CUmemLocation {
    /// `CUmemLocationType`.
    pub(crate) location_type: i32,
    /// Device ordinal for `CU_MEM_LOCATION_TYPE_DEVICE`.
    pub(crate) id: i32,
}

/// `CUmemAllocationProp`: properties of a `cuMemCreate` allocation.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CUmemAllocationProp {
    /// `CUmemAllocationType`; pinned is the only exportable kind.
    pub(crate) allocation_type: i32,
    /// `CUmemAllocationHandleType` bitmask.
    pub(crate) requested_handle_types: i32,
    /// Where the allocation lives.
    pub(crate) location: CUmemLocation,
    /// Windows `POBJECT_ATTRIBUTES`; CUDA 13 requires a valid
    /// `ObjectAttributes` here for `CU_MEM_HANDLE_TYPE_WIN32` allocations.
    pub(crate) win32_handle_metadata: *mut c_void,
    /// Compression hint (`CUmemAllocationCompType`).
    pub(crate) compression_type: u8,
    /// RDMA hint.
    pub(crate) gpu_direct_rdma_capable: u8,
    /// `CUmemCreateUsage` bitmask.
    pub(crate) usage: u16,
    /// Reserved by the ABI.
    pub(crate) reserved: [u8; 4],
}

impl Default for CUmemAllocationProp {
    fn default() -> Self {
        Self {
            allocation_type: 0,
            requested_handle_types: 0,
            location: CUmemLocation::default(),
            win32_handle_metadata: std::ptr::null_mut(),
            compression_type: 0,
            gpu_direct_rdma_capable: 0,
            usage: 0,
            reserved: [0; 4],
        }
    }
}

/// `CUmemAccessDesc`: one access grant for `cuMemSetAccess`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CUmemAccessDesc {
    /// Location the grant applies to.
    pub(crate) location: CUmemLocation,
    /// `CUmemAccess_flags` bitmask.
    pub(crate) flags: i32,
}

/// `CUDA_EXTERNAL_SEMAPHORE_HANDLE_DESC`: import description.
///
/// The Windows union member is the only one this crate uses; its two
/// pointers give the union the size and alignment of the C layout. CUDA 13
/// appends `reserved[16]`; the driver reads it and requires zeros.
#[cfg(windows)]
#[repr(C)]
pub(crate) struct CUDAExternalSemaphoreHandleDesc {
    /// `CUexternalSemaphoreHandleType`.
    pub(crate) handle_type: i32,
    /// NT handle value.
    pub(crate) handle: *mut c_void,
    /// Optional name; unused.
    pub(crate) name: *const c_void,
    /// Reserved; must be zero.
    pub(crate) flags: u32,
    /// Reserved by the ABI; must be zero.
    pub(crate) reserved: [u32; 16],
}

#[cfg(windows)]
impl CUDAExternalSemaphoreHandleDesc {
    pub(crate) fn win32(handle_type: i32, handle: *mut c_void) -> Self {
        Self {
            handle_type,
            handle,
            name: std::ptr::null(),
            flags: 0,
            reserved: [0; 16],
        }
    }
}

/// `CUDA_EXTERNAL_SEMAPHORE_SIGNAL_PARAMS`: timeline value to signal.
#[repr(C)]
pub(crate) struct CUDAExternalSemaphoreSignalParams {
    /// Fence value to signal (timeline semaphores).
    pub(crate) fence_value: u64,
    /// NvSciSync fence; unused.
    pub(crate) nv_scisync: u64,
    /// Keyed-mutex key; unused.
    pub(crate) keyed_mutex_key: u64,
    /// Reserved by the ABI.
    pub(crate) reserved: [u32; 12],
    /// Reserved; must be zero.
    pub(crate) flags: u32,
    /// Reserved by the ABI.
    pub(crate) reserved2: [u32; 16],
}

impl CUDAExternalSemaphoreSignalParams {
    pub(crate) fn timeline(value: u64) -> Self {
        Self {
            fence_value: value,
            nv_scisync: 0,
            keyed_mutex_key: 0,
            reserved: [0; 12],
            flags: 0,
            reserved2: [0; 16],
        }
    }
}

/// `CUDA_SUCCESS`.
pub(crate) const CUDA_SUCCESS: CUresult = 0;

/// Flags of `cuStreamCreate` and `cuEventCreate` used by this crate.
pub(crate) const CREATE_DEFAULT: u32 = 0;

/// `CU_MEM_ATTACH_GLOBAL`: managed memory is attached to every context.
pub(crate) const CU_MEM_ATTACH_GLOBAL: u32 = 0x1;

/// `CU_MEMHOSTALLOC_PORTABLE`: pinned memory is portable across contexts.
pub(crate) const CU_MEMHOSTALLOC_PORTABLE: u32 = 0x01;

/// `CU_MEMHOSTALLOC_DEVICEMAP`: pinned memory maps into the device address
/// space, so `cuMemHostGetDevicePointer` yields a usable device address.
pub(crate) const CU_MEMHOSTALLOC_DEVICEMAP: u32 = 0x02;

/// `CU_MEM_ALLOCATION_TYPE_PINNED`: the exportable allocation kind.
pub(crate) const CU_MEM_ALLOCATION_TYPE_PINNED: i32 = 0x1;

/// `CU_MEM_HANDLE_TYPE_WIN32`: export as a shareable NT handle.
pub(crate) const CU_MEM_HANDLE_TYPE_WIN32: i32 = 0x2;

/// `CU_MEM_LOCATION_TYPE_DEVICE`: allocations on one device.
pub(crate) const CU_MEM_LOCATION_TYPE_DEVICE: i32 = 0x1;

/// `CU_MEM_ACCESS_FLAGS_PROT_READWRITE`.
pub(crate) const CU_MEM_ACCESS_FLAGS_PROT_READWRITE: i32 = 0x3;

/// `CU_MEM_ALLOC_GRANULARITY_MINIMUM`.
pub(crate) const CU_MEM_ALLOC_GRANULARITY_MINIMUM: i32 = 0x0;

/// `CU_EXTERNAL_SEMAPHORE_HANDLE_TYPE_TIMELINE_SEMAPHORE_WIN32`.
#[cfg(windows)]
pub(crate) const CU_EXTERNAL_SEMAPHORE_HANDLE_TYPE_TIMELINE_SEMAPHORE_WIN32: i32 = 10;

type LaunchKernelFn = unsafe extern "system" fn(
    CUfunction,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    CUstream,
    *mut *mut c_void,
    *mut *mut c_void,
) -> CUresult;

/// Resolved entry points of the CUDA driver.
pub(crate) struct Api {
    pub(crate) cu_init: unsafe extern "system" fn(u32) -> CUresult,
    pub(crate) cu_get_error_name:
        unsafe extern "system" fn(CUresult, *mut *const c_char) -> CUresult,
    pub(crate) cu_get_error_string:
        unsafe extern "system" fn(CUresult, *mut *const c_char) -> CUresult,
    pub(crate) cu_device_get_count: unsafe extern "system" fn(*mut i32) -> CUresult,
    pub(crate) cu_device_get_name:
        unsafe extern "system" fn(*mut c_char, i32, CUdevice) -> CUresult,
    pub(crate) cu_device_get_attribute:
        unsafe extern "system" fn(*mut i32, i32, CUdevice) -> CUresult,
    pub(crate) cu_device_primary_ctx_retain:
        unsafe extern "system" fn(*mut CUcontext, CUdevice) -> CUresult,
    pub(crate) cu_device_primary_ctx_release: unsafe extern "system" fn(CUdevice) -> CUresult,
    pub(crate) cu_ctx_set_current: unsafe extern "system" fn(CUcontext) -> CUresult,
    pub(crate) cu_ctx_synchronize: unsafe extern "system" fn() -> CUresult,
    pub(crate) cu_mem_alloc: unsafe extern "system" fn(*mut CUdeviceptr, usize) -> CUresult,
    pub(crate) cu_mem_alloc_managed:
        unsafe extern "system" fn(*mut CUdeviceptr, usize, u32) -> CUresult,
    pub(crate) cu_mem_free: unsafe extern "system" fn(CUdeviceptr) -> CUresult,
    pub(crate) cu_mem_host_alloc:
        unsafe extern "system" fn(*mut *mut c_void, usize, u32) -> CUresult,
    pub(crate) cu_mem_host_get_device_pointer:
        unsafe extern "system" fn(*mut CUdeviceptr, *mut c_void, u32) -> CUresult,
    pub(crate) cu_mem_free_host: unsafe extern "system" fn(*mut c_void) -> CUresult,
    pub(crate) cu_mem_prefetch:
        unsafe extern "system" fn(CUdeviceptr, usize, CUdevice, CUstream) -> CUresult,
    pub(crate) cu_memcpy_h_to_d:
        unsafe extern "system" fn(CUdeviceptr, *const c_void, usize) -> CUresult,
    pub(crate) cu_memcpy_d_to_h:
        unsafe extern "system" fn(*mut c_void, CUdeviceptr, usize) -> CUresult,
    pub(crate) cu_memcpy_h_to_d_async:
        unsafe extern "system" fn(CUdeviceptr, *const c_void, usize, CUstream) -> CUresult,
    pub(crate) cu_memcpy_d_to_h_async:
        unsafe extern "system" fn(*mut c_void, CUdeviceptr, usize, CUstream) -> CUresult,
    pub(crate) cu_module_load_data:
        unsafe extern "system" fn(*mut CUmodule, *const c_void) -> CUresult,
    pub(crate) cu_module_unload: unsafe extern "system" fn(CUmodule) -> CUresult,
    pub(crate) cu_module_get_function:
        unsafe extern "system" fn(*mut CUfunction, CUmodule, *const c_char) -> CUresult,
    pub(crate) cu_launch_kernel: LaunchKernelFn,
    pub(crate) cu_stream_create: unsafe extern "system" fn(*mut CUstream, u32) -> CUresult,
    pub(crate) cu_stream_destroy: unsafe extern "system" fn(CUstream) -> CUresult,
    pub(crate) cu_stream_synchronize: unsafe extern "system" fn(CUstream) -> CUresult,
    pub(crate) cu_stream_wait_event: unsafe extern "system" fn(CUstream, CUevent, u32) -> CUresult,
    pub(crate) cu_event_create: unsafe extern "system" fn(*mut CUevent, u32) -> CUresult,
    pub(crate) cu_event_destroy: unsafe extern "system" fn(CUevent) -> CUresult,
    pub(crate) cu_event_record: unsafe extern "system" fn(CUevent, CUstream) -> CUresult,
    pub(crate) cu_event_synchronize: unsafe extern "system" fn(CUevent) -> CUresult,
    pub(crate) cu_event_elapsed_time:
        unsafe extern "system" fn(*mut f32, CUevent, CUevent) -> CUresult,
    pub(crate) cu_mem_get_allocation_granularity:
        unsafe extern "system" fn(*mut usize, *const CUmemAllocationProp, i32) -> CUresult,
    pub(crate) cu_mem_create: unsafe extern "system" fn(
        *mut CUmemGenericAllocationHandle,
        usize,
        *const CUmemAllocationProp,
        u64,
    ) -> CUresult,
    pub(crate) cu_mem_release: unsafe extern "system" fn(CUmemGenericAllocationHandle) -> CUresult,
    pub(crate) cu_mem_address_reserve:
        unsafe extern "system" fn(*mut CUdeviceptr, usize, usize, CUdeviceptr, u64) -> CUresult,
    pub(crate) cu_mem_address_free: unsafe extern "system" fn(CUdeviceptr, usize) -> CUresult,
    pub(crate) cu_mem_map: unsafe extern "system" fn(
        CUdeviceptr,
        usize,
        usize,
        CUmemGenericAllocationHandle,
        u64,
    ) -> CUresult,
    pub(crate) cu_mem_unmap: unsafe extern "system" fn(CUdeviceptr, usize) -> CUresult,
    pub(crate) cu_mem_set_access:
        unsafe extern "system" fn(CUdeviceptr, usize, *const CUmemAccessDesc, usize) -> CUresult,
    /// Resolved only for the Windows NT-handle export path.
    #[cfg(windows)]
    pub(crate) cu_mem_export_to_shareable_handle:
        unsafe extern "system" fn(*mut c_void, CUmemGenericAllocationHandle, i32, u64) -> CUresult,
    /// Resolved only for the Windows NT-handle import path.
    #[cfg(windows)]
    pub(crate) cu_import_external_semaphore: unsafe extern "system" fn(
        *mut CUexternalSemaphore,
        *const CUDAExternalSemaphoreHandleDesc,
    ) -> CUresult,
    pub(crate) cu_signal_external_semaphores: unsafe extern "system" fn(
        *const CUexternalSemaphore,
        *const CUDAExternalSemaphoreSignalParams,
        u32,
        CUstream,
    ) -> CUresult,
    pub(crate) cu_destroy_external_semaphore:
        unsafe extern "system" fn(CUexternalSemaphore) -> CUresult,
}

impl Api {
    /// Resolves every entry point this crate uses.
    pub(crate) fn resolve(library: &Library) -> Result<Self, LoadError> {
        Ok(Self {
            cu_init: resolve(library, &["cuInit"])?,
            cu_get_error_name: resolve(library, &["cuGetErrorName"])?,
            cu_get_error_string: resolve(library, &["cuGetErrorString"])?,
            cu_device_get_count: resolve(library, &["cuDeviceGetCount"])?,
            cu_device_get_name: resolve(library, &["cuDeviceGetName"])?,
            cu_device_get_attribute: resolve(library, &["cuDeviceGetAttribute"])?,
            cu_device_primary_ctx_retain: resolve(library, &["cuDevicePrimaryCtxRetain"])?,
            cu_device_primary_ctx_release: resolve(
                library,
                &["cuDevicePrimaryCtxRelease_v2", "cuDevicePrimaryCtxRelease"],
            )?,
            cu_ctx_set_current: resolve(library, &["cuCtxSetCurrent"])?,
            cu_ctx_synchronize: resolve(library, &["cuCtxSynchronize"])?,
            cu_mem_alloc: resolve(library, &["cuMemAlloc_v2", "cuMemAlloc"])?,
            cu_mem_alloc_managed: resolve(library, &["cuMemAllocManaged"])?,
            cu_mem_free: resolve(library, &["cuMemFree_v2", "cuMemFree"])?,
            cu_mem_host_alloc: resolve(library, &["cuMemHostAlloc"])?,
            cu_mem_host_get_device_pointer: resolve(
                library,
                &["cuMemHostGetDevicePointer_v2", "cuMemHostGetDevicePointer"],
            )?,
            cu_mem_free_host: resolve(library, &["cuMemFreeHost"])?,
            cu_mem_prefetch: resolve(library, &["cuMemPrefetchAsync"])?,
            cu_memcpy_h_to_d: resolve(library, &["cuMemcpyHtoD_v2", "cuMemcpyHtoD"])?,
            cu_memcpy_d_to_h: resolve(library, &["cuMemcpyDtoH_v2", "cuMemcpyDtoH"])?,
            cu_memcpy_h_to_d_async: resolve(
                library,
                &["cuMemcpyHtoDAsync_v2", "cuMemcpyHtoDAsync"],
            )?,
            cu_memcpy_d_to_h_async: resolve(
                library,
                &["cuMemcpyDtoHAsync_v2", "cuMemcpyDtoHAsync"],
            )?,
            cu_module_load_data: resolve(library, &["cuModuleLoadData"])?,
            cu_module_unload: resolve(library, &["cuModuleUnload"])?,
            cu_module_get_function: resolve(library, &["cuModuleGetFunction"])?,
            cu_launch_kernel: resolve(library, &["cuLaunchKernel"])?,
            cu_stream_create: resolve(library, &["cuStreamCreate"])?,
            cu_stream_destroy: resolve(library, &["cuStreamDestroy_v2", "cuStreamDestroy"])?,
            cu_stream_synchronize: resolve(library, &["cuStreamSynchronize"])?,
            cu_stream_wait_event: resolve(library, &["cuStreamWaitEvent"])?,
            cu_event_create: resolve(library, &["cuEventCreate"])?,
            cu_event_destroy: resolve(library, &["cuEventDestroy_v2", "cuEventDestroy"])?,
            cu_event_record: resolve(library, &["cuEventRecord"])?,
            cu_event_synchronize: resolve(library, &["cuEventSynchronize"])?,
            cu_event_elapsed_time: resolve(library, &["cuEventElapsedTime"])?,
            cu_mem_get_allocation_granularity: resolve(
                library,
                &["cuMemGetAllocationGranularity"],
            )?,
            cu_mem_create: resolve(library, &["cuMemCreate"])?,
            cu_mem_release: resolve(library, &["cuMemRelease"])?,
            cu_mem_address_reserve: resolve(library, &["cuMemAddressReserve"])?,
            cu_mem_address_free: resolve(library, &["cuMemAddressFree"])?,
            cu_mem_map: resolve(library, &["cuMemMap"])?,
            cu_mem_unmap: resolve(library, &["cuMemUnmap"])?,
            cu_mem_set_access: resolve(library, &["cuMemSetAccess"])?,
            #[cfg(windows)]
            cu_mem_export_to_shareable_handle: resolve(library, &["cuMemExportToShareableHandle"])?,
            #[cfg(windows)]
            cu_import_external_semaphore: resolve(library, &["cuImportExternalSemaphore"])?,
            cu_signal_external_semaphores: resolve(library, &["cuSignalExternalSemaphoresAsync"])?,
            cu_destroy_external_semaphore: resolve(library, &["cuDestroyExternalSemaphore"])?,
        })
    }
}

/// Resolves the first exported name to a function pointer.
///
/// All driver entry points are plain C function pointers; the cast between
/// the erased symbol address and the typed pointer is the single place that
/// relies on the `cuda.h` prototypes being typed correctly above.
fn resolve<F: Copy>(library: &Library, names: &'static [&'static str]) -> Result<F, LoadError> {
    for name in names {
        if let Some(symbol) = library.symbol(name) {
            // SAFETY: `symbol` is a non-null address of an exported function
            // whose signature is the one declared in the field type (cuda.h
            // C ABI); the size check inside `transmute_copy` guards the cast.
            return Ok(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&symbol) });
        }
    }
    Err(LoadError::MissingSymbol { name: names[0] })
}

#[cfg(all(test, windows))]
mod tests {
    use super::ObjectAttributes;

    #[test]
    fn object_attributes_match_the_win64_layout() {
        // CUDA reads a full `POBJECT_ATTRIBUTES`; a shorter structure makes
        // it interpret stack garbage as `Attributes`/`SecurityDescriptor`.
        assert_eq!(std::mem::size_of::<ObjectAttributes>(), 48);
        assert_eq!(ObjectAttributes::process_scoped().length, 48);
    }
}
