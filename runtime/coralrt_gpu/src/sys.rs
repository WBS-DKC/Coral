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
