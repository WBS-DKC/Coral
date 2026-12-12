//! Minimal Vulkan 1.x FFI for compute: raw structs, constants and the
//! function-pointer tables resolved at runtime (engineering standard §5.2:
//! this crate is the registered GPU driver FFI exception).
//!
//! Only the subset a compute-only workload needs is declared: instance and
//! device creation, storage buffers, compute pipelines with a single
//! descriptor set, push constants, one command buffer per kernel and fence
//! synchronisation. Handles keep the Vulkan ABI definitions — dispatchable
//! handles are pointers, non-dispatchable handles `u64` — and every struct is
//! `#[repr(C)]` with the header-defined `sType` filled by its constructor.

#![allow(unsafe_code)]

use std::ffi::{c_char, c_void};

use crate::vulkan::error::VkLoadError;

/// Result code of every Vulkan entry point.
pub(crate) type VkResult = i32;
pub(crate) const VK_SUCCESS: VkResult = 0;
pub(crate) const VK_INCOMPLETE: VkResult = 5;
pub(crate) const VK_ERROR_INCOMPATIBLE_DRIVER: VkResult = -9;

// Structure types (`VkStructureType`).
pub(crate) const STRUCTURE_TYPE_APPLICATION_INFO: i32 = 0;
pub(crate) const STRUCTURE_TYPE_INSTANCE_CREATE_INFO: i32 = 1;
pub(crate) const STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO: i32 = 2;
pub(crate) const STRUCTURE_TYPE_DEVICE_CREATE_INFO: i32 = 3;
pub(crate) const STRUCTURE_TYPE_SUBMIT_INFO: i32 = 4;
pub(crate) const STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO: i32 = 5;
pub(crate) const STRUCTURE_TYPE_FENCE_CREATE_INFO: i32 = 8;
pub(crate) const STRUCTURE_TYPE_BUFFER_CREATE_INFO: i32 = 12;
pub(crate) const STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO: i32 = 16;
pub(crate) const STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO: i32 = 18;
pub(crate) const STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO: i32 = 29;
pub(crate) const STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO: i32 = 30;
pub(crate) const STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO: i32 = 32;
pub(crate) const STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO: i32 = 33;
pub(crate) const STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO: i32 = 34;
pub(crate) const STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET: i32 = 35;
pub(crate) const STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO: i32 = 39;
pub(crate) const STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO: i32 = 40;
pub(crate) const STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO: i32 = 42;
pub(crate) const STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2: i32 = 1_000_059_000;
pub(crate) const STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES: i32 = 1_000_207_000;
pub(crate) const STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO: i32 = 1_000_207_003;

// Win32 external-memory and external-semaphore constants; the NT-handle
// interop path is Windows-only.
#[cfg(windows)]
pub(crate) const STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO: i32 = 9;
#[cfg(windows)]
pub(crate) const STRUCTURE_TYPE_EXTERNAL_MEMORY_BUFFER_CREATE_INFO: i32 = 1_000_072_000;
#[cfg(windows)]
pub(crate) const STRUCTURE_TYPE_IMPORT_MEMORY_WIN32_HANDLE_INFO_KHR: i32 = 1_000_073_000;
#[cfg(windows)]
pub(crate) const STRUCTURE_TYPE_EXPORT_SEMAPHORE_CREATE_INFO: i32 = 1_000_077_000;
#[cfg(windows)]
pub(crate) const STRUCTURE_TYPE_SEMAPHORE_GET_WIN32_HANDLE_INFO_KHR: i32 = 1_000_078_003;
#[cfg(windows)]
pub(crate) const STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO: i32 = 1_000_127_001;
#[cfg(windows)]
pub(crate) const STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO: i32 = 1_000_207_002;

/// `VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_WIN32_BIT`.
#[cfg(windows)]
pub(crate) const EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_WIN32: u32 = 0x2;

/// `VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_OPAQUE_WIN32_BIT`.
#[cfg(windows)]
pub(crate) const EXTERNAL_SEMAPHORE_HANDLE_TYPE_OPAQUE_WIN32: u32 = 0x2;

/// `VK_SEMAPHORE_TYPE_TIMELINE`.
#[cfg(windows)]
pub(crate) const SEMAPHORE_TYPE_TIMELINE: i32 = 1;

/// `VK_PIPELINE_STAGE_ALL_COMMANDS_BIT`, the wait for external producers.
pub(crate) const PIPELINE_STAGE_ALL_COMMANDS: u32 = 0x0001_0000;

// Queue, buffer, memory and pipeline constants.
pub(crate) const QUEUE_COMPUTE_BIT: u32 = 0x0000_0002;
pub(crate) const BUFFER_USAGE_TRANSFER_SRC: u32 = 0x0000_0001;
pub(crate) const BUFFER_USAGE_TRANSFER_DST: u32 = 0x0000_0002;
pub(crate) const BUFFER_USAGE_STORAGE_BUFFER: u32 = 0x0000_0020;
pub(crate) const SHARING_MODE_EXCLUSIVE: i32 = 0;
pub(crate) const MEMORY_PROPERTY_DEVICE_LOCAL: u32 = 0x0000_0001;
pub(crate) const MEMORY_PROPERTY_HOST_VISIBLE: u32 = 0x0000_0002;
pub(crate) const MEMORY_PROPERTY_HOST_COHERENT: u32 = 0x0000_0004;
pub(crate) const DESCRIPTOR_TYPE_STORAGE_BUFFER: i32 = 7;
pub(crate) const SHADER_STAGE_COMPUTE_BIT: u32 = 0x0000_0020;
pub(crate) const PIPELINE_BIND_POINT_COMPUTE: i32 = 1;
pub(crate) const COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT: u32 = 0x0000_0002;
pub(crate) const COMMAND_BUFFER_LEVEL_PRIMARY: i32 = 0;
pub(crate) const COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT: u32 = 0x0000_0001;
pub(crate) const VK_WHOLE_SIZE: u64 = u64::MAX;
pub(crate) const VK_TRUE: u32 = 1;

/// Vulkan 1.0.0 encoded as `VK_MAKE_API_VERSION(0, 1, 0, 0)`.
pub(crate) const API_VERSION_1_0: u32 = 1 << 22;
/// Vulkan 1.2.0 encoded as `VK_MAKE_API_VERSION(0, 1, 2, 0)`.
pub(crate) const API_VERSION_1_2: u32 = (1 << 22) | (2 << 12);
/// Vulkan 1.3.0 encoded as `VK_MAKE_API_VERSION(0, 1, 3, 0)`.
pub(crate) const API_VERSION_1_3: u32 = (1 << 22) | (3 << 12);

// Dispatchable handles.
pub(crate) type VkInstance = *mut c_void;
pub(crate) type VkPhysicalDevice = *mut c_void;
pub(crate) type VkDevice = *mut c_void;
pub(crate) type VkQueue = *mut c_void;
pub(crate) type VkCommandBuffer = *mut c_void;
pub(crate) type VkDescriptorSet = *mut c_void;

// Non-dispatchable handles.
pub(crate) type VkBuffer = u64;
pub(crate) type VkDeviceMemory = u64;
pub(crate) type VkShaderModule = u64;
pub(crate) type VkDescriptorSetLayout = u64;
pub(crate) type VkPipelineLayout = u64;
pub(crate) type VkPipeline = u64;
pub(crate) type VkDescriptorPool = u64;
pub(crate) type VkCommandPool = u64;
pub(crate) type VkFence = u64;
pub(crate) type VkPipelineCache = u64;

/// `VK_NULL_HANDLE` for non-dispatchable handles.
pub(crate) const NULL_HANDLE: u64 = 0;

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkApplicationInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) application_name: *const c_char,
    pub(crate) application_version: u32,
    pub(crate) engine_name: *const c_char,
    pub(crate) engine_version: u32,
    pub(crate) api_version: u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkInstanceCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) p_application_info: *const VkApplicationInfo,
    pub(crate) enabled_layer_count: u32,
    pub(crate) pp_enabled_layer_names: *const *const c_char,
    pub(crate) enabled_extension_count: u32,
    pub(crate) pp_enabled_extension_names: *const *const c_char,
}

/// Sized generously: the driver writes `sizeof(VkPhysicalDeviceProperties)`
/// (824 bytes on current headers); only the version words and the device name
/// are read back.
#[repr(C)]
pub(crate) struct VkPhysicalDeviceProperties {
    pub(crate) api_version: u32,
    pub(crate) driver_version: u32,
    pub(crate) vendor_id: u32,
    pub(crate) device_id: u32,
    pub(crate) device_type: i32,
    pub(crate) device_name: [u8; 256],
    pub(crate) rest: [u8; 748],
}

impl Default for VkPhysicalDeviceProperties {
    fn default() -> Self {
        Self {
            api_version: 0,
            driver_version: 0,
            vendor_id: 0,
            device_id: 0,
            device_type: 0,
            device_name: [0; 256],
            rest: [0; 748],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct VkExtent3D {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) depth: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct VkQueueFamilyProperties {
    pub(crate) queue_flags: u32,
    pub(crate) queue_count: u32,
    pub(crate) timestamp_valid_bits: u32,
    pub(crate) min_image_transfer_granularity: VkExtent3D,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct VkMemoryType {
    pub(crate) property_flags: u32,
    pub(crate) heap_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct VkMemoryHeap {
    pub(crate) size: u64,
    pub(crate) flags: u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkPhysicalDeviceMemoryProperties {
    pub(crate) memory_type_count: u32,
    pub(crate) memory_types: [VkMemoryType; 32],
    pub(crate) memory_heap_count: u32,
    pub(crate) memory_heaps: [VkMemoryHeap; 16],
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkDeviceQueueCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) queue_family_index: u32,
    pub(crate) queue_count: u32,
    pub(crate) p_queue_priorities: *const f32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkDeviceCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) queue_create_info_count: u32,
    pub(crate) p_queue_create_infos: *const VkDeviceQueueCreateInfo,
    pub(crate) enabled_layer_count: u32,
    pub(crate) pp_enabled_layer_names: *const *const c_char,
    pub(crate) enabled_extension_count: u32,
    pub(crate) pp_enabled_extension_names: *const *const c_char,
    pub(crate) p_enabled_features: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct VkMemoryRequirements {
    pub(crate) size: u64,
    pub(crate) alignment: u64,
    pub(crate) memory_type_bits: u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkMemoryAllocateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) allocation_size: u64,
    pub(crate) memory_type_index: u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkBufferCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) size: u64,
    pub(crate) usage: u32,
    pub(crate) sharing_mode: i32,
    pub(crate) queue_family_index_count: u32,
    pub(crate) p_queue_family_indices: *const u32,
}

#[repr(C)]
pub(crate) struct VkDescriptorSetLayoutBinding {
    pub(crate) binding: u32,
    pub(crate) descriptor_type: i32,
    pub(crate) descriptor_count: u32,
    pub(crate) stage_flags: u32,
    pub(crate) p_immutable_samplers: *const c_void,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkDescriptorSetLayoutCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) binding_count: u32,
    pub(crate) p_bindings: *const VkDescriptorSetLayoutBinding,
}

#[repr(C)]
pub(crate) struct VkDescriptorPoolSize {
    pub(crate) ty: i32,
    pub(crate) descriptor_count: u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkDescriptorPoolCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) max_sets: u32,
    pub(crate) pool_size_count: u32,
    pub(crate) p_pool_sizes: *const VkDescriptorPoolSize,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkDescriptorSetAllocateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) descriptor_pool: VkDescriptorPool,
    pub(crate) descriptor_set_count: u32,
    pub(crate) p_set_layouts: *const VkDescriptorSetLayout,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VkDescriptorBufferInfo {
    pub(crate) buffer: VkBuffer,
    pub(crate) offset: u64,
    pub(crate) range: u64,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkWriteDescriptorSet {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) dst_set: VkDescriptorSet,
    pub(crate) dst_binding: u32,
    pub(crate) dst_array_element: u32,
    pub(crate) descriptor_count: u32,
    pub(crate) descriptor_type: i32,
    pub(crate) p_image_info: *const c_void,
    pub(crate) p_buffer_info: *const VkDescriptorBufferInfo,
    pub(crate) p_texel_buffer_view: *const c_void,
}

#[repr(C)]
pub(crate) struct VkPushConstantRange {
    pub(crate) stage_flags: u32,
    pub(crate) offset: u32,
    pub(crate) size: u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkPipelineLayoutCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) set_layout_count: u32,
    pub(crate) p_set_layouts: *const VkDescriptorSetLayout,
    pub(crate) push_constant_range_count: u32,
    pub(crate) p_push_constant_ranges: *const VkPushConstantRange,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkShaderModuleCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) code_size: usize,
    pub(crate) p_code: *const u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkPipelineShaderStageCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) stage: i32,
    pub(crate) module: VkShaderModule,
    pub(crate) p_name: *const c_char,
    pub(crate) p_specialization_info: *const c_void,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkComputePipelineCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) stage: VkPipelineShaderStageCreateInfo,
    pub(crate) layout: VkPipelineLayout,
    pub(crate) base_pipeline_handle: VkPipeline,
    pub(crate) base_pipeline_index: i32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkCommandPoolCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) queue_family_index: u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkCommandBufferAllocateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) command_pool: VkCommandPool,
    pub(crate) level: i32,
    pub(crate) command_buffer_count: u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkCommandBufferBeginInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) p_inheritance_info: *const c_void,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkSubmitInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) wait_semaphore_count: u32,
    pub(crate) p_wait_semaphores: *const u64,
    pub(crate) p_wait_dst_stage_mask: *const u32,
    pub(crate) command_buffer_count: u32,
    pub(crate) p_command_buffers: *const VkCommandBuffer,
    pub(crate) signal_semaphore_count: u32,
    pub(crate) p_signal_semaphores: *const u64,
}

/// `VkPhysicalDeviceFeatures`: the 55 boolean core features as raw cells.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VkPhysicalDeviceFeatures {
    pub(crate) values: [u32; 55],
}

impl Default for VkPhysicalDeviceFeatures {
    fn default() -> Self {
        Self { values: [0; 55] }
    }
}

/// `VkPhysicalDeviceFeatures2`, the probe wrapper for `pNext`-chained
/// feature structs.
#[repr(C)]
#[derive(Default)]
pub(crate) struct VkPhysicalDeviceFeatures2 {
    pub(crate) s_type: i32,
    pub(crate) p_next: *mut c_void,
    pub(crate) features: VkPhysicalDeviceFeatures,
}

/// `VkPhysicalDeviceTimelineSemaphoreFeatures`.
#[repr(C)]
#[derive(Default)]
pub(crate) struct VkPhysicalDeviceTimelineSemaphoreFeatures {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) timeline_semaphore: u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkFenceCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
}

/// `VkExtensionProperties`: one device extension name and version.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VkExtensionProperties {
    pub(crate) name: [u8; 256],
    pub(crate) version: u32,
}

impl Default for VkExtensionProperties {
    fn default() -> Self {
        Self {
            name: [0; 256],
            version: 0,
        }
    }
}

// Win32 interop structs; only the NT-handle interop path constructs them.
#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
pub(crate) struct VkExternalMemoryBufferCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) handle_types: u32,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
pub(crate) struct VkImportMemoryWin32HandleInfoKHR {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) handle_type: u32,
    pub(crate) handle: *mut c_void,
    pub(crate) name: *const u16,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
pub(crate) struct VkMemoryDedicatedAllocateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) image: u64,
    pub(crate) buffer: VkBuffer,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
pub(crate) struct VkSemaphoreCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
pub(crate) struct VkExportSemaphoreCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) handle_types: u32,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
pub(crate) struct VkSemaphoreTypeCreateInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) semaphore_type: i32,
    pub(crate) initial_value: u64,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
pub(crate) struct VkSemaphoreGetWin32HandleInfoKHR {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) semaphore: u64,
    pub(crate) handle_type: u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkTimelineSemaphoreSubmitInfo {
    pub(crate) s_type: i32,
    pub(crate) p_next: *const c_void,
    pub(crate) wait_semaphore_value_count: u32,
    pub(crate) p_wait_semaphore_values: *const u64,
    pub(crate) signal_semaphore_value_count: u32,
    pub(crate) p_signal_semaphore_values: *const u64,
}

// Entry-point signatures. Vulkan uses the platform's standard calling
// convention (`VKAPI_PTR`), which is `extern "system"` on every host the
// compiler supports.
pub(crate) type GetInstanceProcAddrFn =
    unsafe extern "system" fn(VkInstance, *const c_char) -> *mut c_void;
pub(crate) type EnumerateInstanceVersionFn = unsafe extern "system" fn(*mut u32) -> VkResult;
pub(crate) type CreateInstanceFn = unsafe extern "system" fn(
    *const VkInstanceCreateInfo,
    *const c_void,
    *mut VkInstance,
) -> VkResult;
pub(crate) type DestroyInstanceFn = unsafe extern "system" fn(VkInstance, *const c_void);
pub(crate) type EnumeratePhysicalDevicesFn =
    unsafe extern "system" fn(VkInstance, *mut u32, *mut VkPhysicalDevice) -> VkResult;
pub(crate) type GetPhysicalDevicePropertiesFn =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceProperties);
pub(crate) type GetPhysicalDeviceFeatures2Fn =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceFeatures2);
pub(crate) type GetPhysicalDeviceQueueFamilyPropertiesFn =
    unsafe extern "system" fn(VkPhysicalDevice, *mut u32, *mut VkQueueFamilyProperties);
pub(crate) type GetPhysicalDeviceMemoryPropertiesFn =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceMemoryProperties);
pub(crate) type CreateDeviceFn = unsafe extern "system" fn(
    VkPhysicalDevice,
    *const VkDeviceCreateInfo,
    *const c_void,
    *mut VkDevice,
) -> VkResult;
pub(crate) type GetDeviceProcAddrFn =
    unsafe extern "system" fn(VkDevice, *const c_char) -> *mut c_void;
pub(crate) type GetDeviceQueueFn = unsafe extern "system" fn(VkDevice, u32, u32, *mut VkQueue);
pub(crate) type DestroyDeviceFn = unsafe extern "system" fn(VkDevice, *const c_void);
pub(crate) type DeviceWaitIdleFn = unsafe extern "system" fn(VkDevice) -> VkResult;
pub(crate) type CreateBufferFn = unsafe extern "system" fn(
    VkDevice,
    *const VkBufferCreateInfo,
    *const c_void,
    *mut VkBuffer,
) -> VkResult;
pub(crate) type GetBufferMemoryRequirementsFn =
    unsafe extern "system" fn(VkDevice, VkBuffer, *mut VkMemoryRequirements);
pub(crate) type AllocateMemoryFn = unsafe extern "system" fn(
    VkDevice,
    *const VkMemoryAllocateInfo,
    *const c_void,
    *mut VkDeviceMemory,
) -> VkResult;
pub(crate) type BindBufferMemoryFn =
    unsafe extern "system" fn(VkDevice, VkBuffer, VkDeviceMemory, u64) -> VkResult;
pub(crate) type DestroyBufferFn = unsafe extern "system" fn(VkDevice, VkBuffer, *const c_void);
pub(crate) type FreeMemoryFn = unsafe extern "system" fn(VkDevice, VkDeviceMemory, *const c_void);
pub(crate) type MapMemoryFn = unsafe extern "system" fn(
    VkDevice,
    VkDeviceMemory,
    u64,
    u64,
    u32,
    *mut *mut c_void,
) -> VkResult;
pub(crate) type UnmapMemoryFn = unsafe extern "system" fn(VkDevice, VkDeviceMemory);
pub(crate) type CreateShaderModuleFn = unsafe extern "system" fn(
    VkDevice,
    *const VkShaderModuleCreateInfo,
    *const c_void,
    *mut VkShaderModule,
) -> VkResult;
pub(crate) type DestroyShaderModuleFn =
    unsafe extern "system" fn(VkDevice, VkShaderModule, *const c_void);
pub(crate) type CreateDescriptorSetLayoutFn = unsafe extern "system" fn(
    VkDevice,
    *const VkDescriptorSetLayoutCreateInfo,
    *const c_void,
    *mut VkDescriptorSetLayout,
) -> VkResult;
pub(crate) type DestroyDescriptorSetLayoutFn =
    unsafe extern "system" fn(VkDevice, VkDescriptorSetLayout, *const c_void);
pub(crate) type CreatePipelineLayoutFn = unsafe extern "system" fn(
    VkDevice,
    *const VkPipelineLayoutCreateInfo,
    *const c_void,
    *mut VkPipelineLayout,
) -> VkResult;
pub(crate) type DestroyPipelineLayoutFn =
    unsafe extern "system" fn(VkDevice, VkPipelineLayout, *const c_void);
pub(crate) type CreateComputePipelinesFn = unsafe extern "system" fn(
    VkDevice,
    VkPipelineCache,
    u32,
    *const VkComputePipelineCreateInfo,
    *const c_void,
    *mut VkPipeline,
) -> VkResult;
pub(crate) type DestroyPipelineFn = unsafe extern "system" fn(VkDevice, VkPipeline, *const c_void);
pub(crate) type CreateDescriptorPoolFn = unsafe extern "system" fn(
    VkDevice,
    *const VkDescriptorPoolCreateInfo,
    *const c_void,
    *mut VkDescriptorPool,
) -> VkResult;
pub(crate) type DestroyDescriptorPoolFn =
    unsafe extern "system" fn(VkDevice, VkDescriptorPool, *const c_void);
pub(crate) type AllocateDescriptorSetsFn = unsafe extern "system" fn(
    VkDevice,
    *const VkDescriptorSetAllocateInfo,
    *mut VkDescriptorSet,
) -> VkResult;
pub(crate) type UpdateDescriptorSetsFn =
    unsafe extern "system" fn(VkDevice, u32, *const VkWriteDescriptorSet, u32, *const c_void);
pub(crate) type CreateCommandPoolFn = unsafe extern "system" fn(
    VkDevice,
    *const VkCommandPoolCreateInfo,
    *const c_void,
    *mut VkCommandPool,
) -> VkResult;
pub(crate) type DestroyCommandPoolFn =
    unsafe extern "system" fn(VkDevice, VkCommandPool, *const c_void);
pub(crate) type AllocateCommandBuffersFn = unsafe extern "system" fn(
    VkDevice,
    *const VkCommandBufferAllocateInfo,
    *mut VkCommandBuffer,
) -> VkResult;
pub(crate) type BeginCommandBufferFn =
    unsafe extern "system" fn(VkCommandBuffer, *const VkCommandBufferBeginInfo) -> VkResult;
pub(crate) type EndCommandBufferFn = unsafe extern "system" fn(VkCommandBuffer) -> VkResult;
pub(crate) type ResetCommandBufferFn = unsafe extern "system" fn(VkCommandBuffer, u32) -> VkResult;
pub(crate) type CmdBindPipelineFn = unsafe extern "system" fn(VkCommandBuffer, i32, VkPipeline);
pub(crate) type CmdBindDescriptorSetsFn = unsafe extern "system" fn(
    VkCommandBuffer,
    i32,
    VkPipelineLayout,
    u32,
    u32,
    *const VkDescriptorSet,
    u32,
    *const u32,
);
pub(crate) type CmdPushConstantsFn =
    unsafe extern "system" fn(VkCommandBuffer, VkPipelineLayout, u32, u32, u32, *const c_void);
pub(crate) type CmdDispatchFn = unsafe extern "system" fn(VkCommandBuffer, u32, u32, u32);
pub(crate) type CreateFenceFn = unsafe extern "system" fn(
    VkDevice,
    *const VkFenceCreateInfo,
    *const c_void,
    *mut VkFence,
) -> VkResult;
pub(crate) type DestroyFenceFn = unsafe extern "system" fn(VkDevice, VkFence, *const c_void);
pub(crate) type WaitForFencesFn =
    unsafe extern "system" fn(VkDevice, u32, *const VkFence, u32, u64) -> VkResult;
pub(crate) type ResetFencesFn =
    unsafe extern "system" fn(VkDevice, u32, *const VkFence) -> VkResult;
pub(crate) type QueueSubmitFn =
    unsafe extern "system" fn(VkQueue, u32, *const VkSubmitInfo, VkFence) -> VkResult;
pub(crate) type EnumerateDeviceExtensionPropertiesFn = unsafe extern "system" fn(
    VkPhysicalDevice,
    *const c_char,
    *mut u32,
    *mut VkExtensionProperties,
) -> VkResult;
#[cfg(windows)]
pub(crate) type CreateSemaphoreFn = unsafe extern "system" fn(
    VkDevice,
    *const VkSemaphoreCreateInfo,
    *const c_void,
    *mut u64,
) -> VkResult;
#[cfg(windows)]
pub(crate) type DestroySemaphoreFn = unsafe extern "system" fn(VkDevice, u64, *const c_void);
#[cfg(windows)]
pub(crate) type GetSemaphoreWin32HandleFn = unsafe extern "system" fn(
    VkDevice,
    *const VkSemaphoreGetWin32HandleInfoKHR,
    *mut *mut c_void,
) -> VkResult;

/// Instance-level entry points, resolved through `vkGetInstanceProcAddr`.
pub(crate) struct InstanceApi {
    pub(crate) destroy_instance: DestroyInstanceFn,
    pub(crate) enumerate_physical_devices: EnumeratePhysicalDevicesFn,
    pub(crate) get_physical_device_properties: GetPhysicalDevicePropertiesFn,
    pub(crate) get_physical_device_queue_family_properties:
        GetPhysicalDeviceQueueFamilyPropertiesFn,
    pub(crate) get_physical_device_memory_properties: GetPhysicalDeviceMemoryPropertiesFn,
    pub(crate) create_device: CreateDeviceFn,
    pub(crate) get_device_proc_addr: GetDeviceProcAddrFn,
    pub(crate) enumerate_device_extension_properties: EnumerateDeviceExtensionPropertiesFn,
    /// Core in Vulkan 1.1; absent on a 1.0 loader.
    pub(crate) get_physical_device_features2: Option<GetPhysicalDeviceFeatures2Fn>,
}

impl InstanceApi {
    /// Resolves the table through `get`, which must call
    /// `vkGetInstanceProcAddr` for the instance being built.
    pub(crate) fn resolve(
        get: impl Fn(&'static str) -> Option<*mut c_void>,
    ) -> Result<Self, VkLoadError> {
        Ok(Self {
            destroy_instance: resolve(&get, "vkDestroyInstance")?,
            enumerate_physical_devices: resolve(&get, "vkEnumeratePhysicalDevices")?,
            get_physical_device_properties: resolve(&get, "vkGetPhysicalDeviceProperties")?,
            get_physical_device_queue_family_properties: resolve(
                &get,
                "vkGetPhysicalDeviceQueueFamilyProperties",
            )?,
            get_physical_device_memory_properties: resolve(
                &get,
                "vkGetPhysicalDeviceMemoryProperties",
            )?,
            create_device: resolve(&get, "vkCreateDevice")?,
            get_device_proc_addr: resolve(&get, "vkGetDeviceProcAddr")?,
            enumerate_device_extension_properties: resolve(
                &get,
                "vkEnumerateDeviceExtensionProperties",
            )?,
            get_physical_device_features2: resolve_optional(&get, "vkGetPhysicalDeviceFeatures2"),
        })
    }
}

/// Device-level entry points, resolved through `vkGetDeviceProcAddr`.
pub(crate) struct DeviceApi {
    pub(crate) get_device_queue: GetDeviceQueueFn,
    pub(crate) destroy_device: DestroyDeviceFn,
    pub(crate) device_wait_idle: DeviceWaitIdleFn,
    pub(crate) create_buffer: CreateBufferFn,
    pub(crate) get_buffer_memory_requirements: GetBufferMemoryRequirementsFn,
    pub(crate) allocate_memory: AllocateMemoryFn,
    pub(crate) bind_buffer_memory: BindBufferMemoryFn,
    pub(crate) destroy_buffer: DestroyBufferFn,
    pub(crate) free_memory: FreeMemoryFn,
    pub(crate) map_memory: MapMemoryFn,
    pub(crate) unmap_memory: UnmapMemoryFn,
    pub(crate) create_shader_module: CreateShaderModuleFn,
    pub(crate) destroy_shader_module: DestroyShaderModuleFn,
    pub(crate) create_descriptor_set_layout: CreateDescriptorSetLayoutFn,
    pub(crate) destroy_descriptor_set_layout: DestroyDescriptorSetLayoutFn,
    pub(crate) create_pipeline_layout: CreatePipelineLayoutFn,
    pub(crate) destroy_pipeline_layout: DestroyPipelineLayoutFn,
    pub(crate) create_compute_pipelines: CreateComputePipelinesFn,
    pub(crate) destroy_pipeline: DestroyPipelineFn,
    pub(crate) create_descriptor_pool: CreateDescriptorPoolFn,
    pub(crate) destroy_descriptor_pool: DestroyDescriptorPoolFn,
    pub(crate) allocate_descriptor_sets: AllocateDescriptorSetsFn,
    pub(crate) update_descriptor_sets: UpdateDescriptorSetsFn,
    pub(crate) create_command_pool: CreateCommandPoolFn,
    pub(crate) destroy_command_pool: DestroyCommandPoolFn,
    pub(crate) allocate_command_buffers: AllocateCommandBuffersFn,
    pub(crate) begin_command_buffer: BeginCommandBufferFn,
    pub(crate) end_command_buffer: EndCommandBufferFn,
    pub(crate) reset_command_buffer: ResetCommandBufferFn,
    pub(crate) cmd_bind_pipeline: CmdBindPipelineFn,
    pub(crate) cmd_bind_descriptor_sets: CmdBindDescriptorSetsFn,
    pub(crate) cmd_push_constants: CmdPushConstantsFn,
    pub(crate) cmd_dispatch: CmdDispatchFn,
    pub(crate) create_fence: CreateFenceFn,
    pub(crate) destroy_fence: DestroyFenceFn,
    pub(crate) wait_for_fences: WaitForFencesFn,
    pub(crate) reset_fences: ResetFencesFn,
    pub(crate) queue_submit: QueueSubmitFn,
    /// Resolved only on the Windows NT-handle interop path.
    #[cfg(windows)]
    pub(crate) create_semaphore: CreateSemaphoreFn,
    /// Resolved only on the Windows NT-handle interop path.
    #[cfg(windows)]
    pub(crate) destroy_semaphore: DestroySemaphoreFn,
    /// Resolved only when `VK_KHR_external_semaphore_win32` is enabled.
    #[cfg(windows)]
    pub(crate) get_semaphore_win32_handle: Option<GetSemaphoreWin32HandleFn>,
}

impl DeviceApi {
    /// Resolves the table through `get`, which must call `vkGetDeviceProcAddr`
    /// for the device being built.
    pub(crate) fn resolve(
        get: impl Fn(&'static str) -> Option<*mut c_void>,
    ) -> Result<Self, VkLoadError> {
        Ok(Self {
            get_device_queue: resolve(&get, "vkGetDeviceQueue")?,
            destroy_device: resolve(&get, "vkDestroyDevice")?,
            device_wait_idle: resolve(&get, "vkDeviceWaitIdle")?,
            create_buffer: resolve(&get, "vkCreateBuffer")?,
            get_buffer_memory_requirements: resolve(&get, "vkGetBufferMemoryRequirements")?,
            allocate_memory: resolve(&get, "vkAllocateMemory")?,
            bind_buffer_memory: resolve(&get, "vkBindBufferMemory")?,
            destroy_buffer: resolve(&get, "vkDestroyBuffer")?,
            free_memory: resolve(&get, "vkFreeMemory")?,
            map_memory: resolve(&get, "vkMapMemory")?,
            unmap_memory: resolve(&get, "vkUnmapMemory")?,
            create_shader_module: resolve(&get, "vkCreateShaderModule")?,
            destroy_shader_module: resolve(&get, "vkDestroyShaderModule")?,
            create_descriptor_set_layout: resolve(&get, "vkCreateDescriptorSetLayout")?,
            destroy_descriptor_set_layout: resolve(&get, "vkDestroyDescriptorSetLayout")?,
            create_pipeline_layout: resolve(&get, "vkCreatePipelineLayout")?,
            destroy_pipeline_layout: resolve(&get, "vkDestroyPipelineLayout")?,
            create_compute_pipelines: resolve(&get, "vkCreateComputePipelines")?,
            destroy_pipeline: resolve(&get, "vkDestroyPipeline")?,
            create_descriptor_pool: resolve(&get, "vkCreateDescriptorPool")?,
            destroy_descriptor_pool: resolve(&get, "vkDestroyDescriptorPool")?,
            allocate_descriptor_sets: resolve(&get, "vkAllocateDescriptorSets")?,
            update_descriptor_sets: resolve(&get, "vkUpdateDescriptorSets")?,
            create_command_pool: resolve(&get, "vkCreateCommandPool")?,
            destroy_command_pool: resolve(&get, "vkDestroyCommandPool")?,
            allocate_command_buffers: resolve(&get, "vkAllocateCommandBuffers")?,
            begin_command_buffer: resolve(&get, "vkBeginCommandBuffer")?,
            end_command_buffer: resolve(&get, "vkEndCommandBuffer")?,
            reset_command_buffer: resolve(&get, "vkResetCommandBuffer")?,
            cmd_bind_pipeline: resolve(&get, "vkCmdBindPipeline")?,
            cmd_bind_descriptor_sets: resolve(&get, "vkCmdBindDescriptorSets")?,
            cmd_push_constants: resolve(&get, "vkCmdPushConstants")?,
            cmd_dispatch: resolve(&get, "vkCmdDispatch")?,
            create_fence: resolve(&get, "vkCreateFence")?,
            destroy_fence: resolve(&get, "vkDestroyFence")?,
            wait_for_fences: resolve(&get, "vkWaitForFences")?,
            reset_fences: resolve(&get, "vkResetFences")?,
            queue_submit: resolve(&get, "vkQueueSubmit")?,
            #[cfg(windows)]
            create_semaphore: resolve(&get, "vkCreateSemaphore")?,
            #[cfg(windows)]
            destroy_semaphore: resolve(&get, "vkDestroySemaphore")?,
            #[cfg(windows)]
            get_semaphore_win32_handle: resolve_optional(&get, "vkGetSemaphoreWin32HandleKHR"),
        })
    }
}

/// Resolves one entry point, returning `None` when the loader or driver does
/// not expose it (for example because an optional extension is disabled).
pub(crate) fn resolve_optional<T: Copy>(
    get: &impl Fn(&'static str) -> Option<*mut c_void>,
    name: &'static str,
) -> Option<T> {
    let pointer = get(name)?;
    // SAFETY: same contract as `resolve`; the loader returned an address for
    // `name` and the caller's struct field fixes the signature.
    Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&pointer) })
}

/// Resolves one entry point through a loader closure.
pub(crate) fn resolve<T: Copy>(
    get: &impl Fn(&'static str) -> Option<*mut c_void>,
    name: &'static str,
) -> Result<T, VkLoadError> {
    let pointer = get(name).ok_or(VkLoadError::MissingSymbol { name })?;
    // SAFETY: `pointer` was resolved by the Vulkan loader for `name`; the
    // caller's struct field fixes the signature, which the loader contract
    // guarantees for the queried name.
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&pointer) })
}

/// Builds the NUL-terminated ASCII name a `*const c_char` loader argument
/// expects. Vulkan entry-point names are all ASCII.
pub(crate) fn c_name(name: &'static str) -> std::ffi::CString {
    std::ffi::CString::new(name).expect("Vulkan entry-point names are NUL-free ASCII")
}
