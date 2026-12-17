//! Vulkan compute runtime for the Vulkan family (compiler design §10.5).
//!
//! The runtime loads the platform Vulkan loader at run time (`vulkan-1.dll`,
//! `libvulkan.so.1`), creates an instance, and exposes a compute-only device
//! path: host-visible storage buffers, one compute pipeline per kernel with a
//! single descriptor set (bindings follow the kernel's device-slice parameter
//! order), an optional push-constant block for scalar parameters, and a
//! synchronous launch — record, submit with a fence, wait.
//!
//! Inputs are the SPIR-V images [`coralc_codegen_gpu::SpirvBackend`] emits;
//! entry-point names are the mangled `_coral_*` symbols of the image.
//!
//! [`coralc_codegen_gpu::SpirvBackend`]: https://docs.rs/coralc_codegen_gpu

mod error;
mod sys;

use std::ffi::{CStr, CString};
use std::fmt;
use std::ptr::{null, null_mut};
use std::rc::Rc;

use coralc_device::{DeviceCapabilities, DeviceId, DeviceInfo, Family};

use error::check;
pub use error::{VkError, VkLoadError, VkStatus};

#[cfg(windows)]
use crate::external::ExternalBuffer;
use crate::loader::Library;
use sys::*;

/// Candidate loader names on Windows.
#[cfg(windows)]
const CANDIDATES: &[&str] = &["vulkan-1.dll"];
/// Candidate loader names on Unix.
#[cfg(unix)]
const CANDIDATES: &[&str] = &["libvulkan.so.1", "libvulkan.so"];

#[cfg(windows)]
const TRIED: &str = "vulkan-1.dll";
#[cfg(unix)]
const TRIED: &str = "libvulkan.so.1, libvulkan.so";

/// Vulkan guarantees every compute device can push at least this many bytes.
const MAX_PUSH_CONSTANT_BYTES: u32 = 128;

/// A loaded Vulkan instance.
///
/// Construction probes the loader library, negotiates the instance API
/// version (1.3 when the loader supports it, 1.0 otherwise) and resolves the
/// instance-level entry points. Dropping the last [`Vulkan`], [`VulkanDevice`]
/// and buffer/kernel handle destroys the instance.
pub struct Vulkan {
    inner: Rc<InstanceInner>,
}

struct InstanceInner {
    /// Keeps the loader mapped; the resolved function pointers stay valid
    /// while this field is alive.
    _library: Library,
    instance: VkInstance,
    api: InstanceApi,
    /// Destroy hook for the device path before the device table resolves;
    /// exported directly by the loader.
    destroy_device: DestroyDeviceFn,
}

impl Drop for InstanceInner {
    fn drop(&mut self) {
        // SAFETY: the instance came from this loader, and every device created
        // from it holds this struct alive through an `Rc`, so all devices were
        // destroyed before this point.
        unsafe { (self.api.destroy_instance)(self.instance, null()) };
    }
}

impl fmt::Debug for Vulkan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vulkan").finish_non_exhaustive()
    }
}

impl Vulkan {
    /// Loads the Vulkan loader and creates an instance.
    ///
    /// # Errors
    ///
    /// Returns [`VkLoadError::LibraryNotFound`] when no platform loader is
    /// installed, [`VkLoadError::NoDriver`] when the loader has no registered
    /// ICD, [`VkLoadError::MissingSymbol`] when a required entry point is
    /// absent, or [`VkError::Status`] when instance creation fails.
    pub fn load() -> Result<Self, VkError> {
        let library =
            Library::open_named(CANDIDATES).ok_or(VkLoadError::LibraryNotFound { tried: TRIED })?;
        let get_instance_proc_addr: GetInstanceProcAddrFn =
            resolve(&|name| library.symbol(name), "vkGetInstanceProcAddr")?;
        let create_instance: CreateInstanceFn =
            resolve(&|name| library.symbol(name), "vkCreateInstance")?;
        let destroy_instance: DestroyInstanceFn =
            resolve(&|name| library.symbol(name), "vkDestroyInstance")?;
        let destroy_device: DestroyDeviceFn =
            resolve(&|name| library.symbol(name), "vkDestroyDevice")?;

        let mut api_version = API_VERSION_1_0;
        let enumerate_version: Option<EnumerateInstanceVersionFn> =
            resolve(&|name| library.symbol(name), "vkEnumerateInstanceVersion").ok();
        if let Some(enumerate_version) = enumerate_version {
            let mut loader_version: u32 = 0;
            // SAFETY: the out-pointer refers to a live local.
            if unsafe { enumerate_version(&mut loader_version) } == VK_SUCCESS {
                api_version = loader_version.clamp(API_VERSION_1_0, API_VERSION_1_3);
            }
        }

        let application = c"coral".to_owned();
        let engine = c"coralrt".to_owned();
        let mut app = VkApplicationInfo {
            s_type: STRUCTURE_TYPE_APPLICATION_INFO,
            application_name: application.as_ptr(),
            application_version: 1,
            engine_name: engine.as_ptr(),
            engine_version: 1,
            api_version,
            ..Default::default()
        };
        let mut instance: VkInstance = null_mut();
        // SAFETY: the create-info temporary and the `app` it points at live for
        // the call; `instance` is a valid out-pointer.
        let mut result = unsafe { create_instance(&instance_info(&app), null(), &mut instance) };
        if result == VK_ERROR_INCOMPATIBLE_DRIVER && api_version > API_VERSION_1_0 {
            // A 1.0-only driver rejects a newer instance version; retry at
            // the compatibility floor.
            app.api_version = API_VERSION_1_0;
            // SAFETY: same live create-info and out-pointer as the first attempt.
            result = unsafe { create_instance(&instance_info(&app), null(), &mut instance) };
        }
        if result == VK_ERROR_INCOMPATIBLE_DRIVER {
            // Rejected even at the 1.0 floor: the loader found no ICD behind
            // it, so the host has no usable Vulkan implementation.
            return Err(VkLoadError::NoDriver.into());
        }
        check(result)?;

        let api = match InstanceApi::resolve(|name| {
            let name = c_name(name);
            // SAFETY: `instance` is the instance just created by this loader
            // and `name` is a NUL-terminated entry-point name.
            let pointer = unsafe { get_instance_proc_addr(instance, name.as_ptr()) };
            (!pointer.is_null()).then_some(pointer)
        }) {
            Ok(api) => api,
            Err(error) => {
                // SAFETY: the instance was created above and no device exists.
                unsafe { destroy_instance(instance, null()) };
                return Err(error.into());
            }
        };
        Ok(Self {
            inner: Rc::new(InstanceInner {
                _library: library,
                instance,
                api,
                destroy_device,
            }),
        })
    }

    /// Raw `VkInstance` handle for `gpu::raw` interop.
    ///
    /// The instance belongs to this handle: callers must not destroy it and
    /// must not use it after the last Vulkan handle is dropped.
    #[must_use]
    pub fn raw_instance(&self) -> *mut std::ffi::c_void {
        self.inner.instance
    }

    /// Portable descriptions of every Vulkan physical device, in loader
    /// order, with identifiers 0..n.
    ///
    /// # Errors
    ///
    /// Returns [`VkError::Status`] when enumeration fails.
    pub fn devices(&self) -> Result<Vec<DeviceInfo>, VkError> {
        let api = &self.inner.api;
        let instance = self.inner.instance;
        let mut count: u32 = 0;
        // SAFETY: a null device array asks the loader for the count.
        check(unsafe { (api.enumerate_physical_devices)(instance, &mut count, null_mut()) })?;
        if count == 0 {
            return Ok(Vec::new());
        }
        let mut handles: Vec<VkPhysicalDevice> = vec![null_mut(); count as usize];
        loop {
            let mut written = u32::try_from(handles.len()).unwrap_or(u32::MAX);
            // SAFETY: `handles` is sized for `written` entries.
            let status = unsafe {
                (api.enumerate_physical_devices)(instance, &mut written, handles.as_mut_ptr())
            };
            if status == VK_INCOMPLETE {
                // The loader saw more devices between the two calls.
                handles = vec![null_mut(); handles.len() * 2];
                continue;
            }
            check(status)?;
            handles.truncate(written as usize);
            break;
        }
        let mut devices = Vec::with_capacity(handles.len());
        for (index, handle) in handles.iter().enumerate() {
            let mut properties = VkPhysicalDeviceProperties::default();
            // SAFETY: `properties` is a live out-pointer for the call.
            unsafe { (api.get_physical_device_properties)(*handle, &mut properties) };
            let id = DeviceId(u32::try_from(index).unwrap_or(u32::MAX));
            // Conservative minimums: every conformant Vulkan 1.0 compute
            // implementation supports these limits; optional capabilities
            // (Float64, Float16, atomics, …) are not claimed without probing
            // the physical-device feature set.
            let capabilities =
                DeviceCapabilities::new([128, 128, 64], [65535, 65535, 65535], 16_384);
            devices.push(DeviceInfo::new(
                id,
                Family::Vulkan,
                c_string(&properties.device_name),
                capabilities,
            ));
        }
        Ok(devices)
    }

    /// Opens a compute-capable device and creates its queue.
    ///
    /// # Errors
    ///
    /// Returns [`VkError::Invalid`] when `id` does not name a visible device
    /// or the device has no compute queue family, and [`VkError::Status`]
    /// when device creation fails.
    pub fn open(&self, id: DeviceId) -> Result<VulkanDevice, VkError> {
        let api = &self.inner.api;
        let instance = self.inner.instance;
        let mut count: u32 = 0;
        // SAFETY: a null device array asks the loader for the count.
        check(unsafe { (api.enumerate_physical_devices)(instance, &mut count, null_mut()) })?;
        if count == 0 {
            return Err(VkError::Invalid {
                detail: "no Vulkan physical device is visible".to_owned(),
            });
        }
        let mut handles: Vec<VkPhysicalDevice> = vec![null_mut(); count as usize];
        let mut written = count;
        // SAFETY: `handles` is sized for `written` entries.
        check(unsafe {
            (api.enumerate_physical_devices)(instance, &mut written, handles.as_mut_ptr())
        })?;
        let physical = handles
            .get(id.0 as usize)
            .copied()
            .filter(|handle| !handle.is_null())
            .ok_or_else(|| VkError::Invalid {
                detail: format!("device {} is not visible to the Vulkan loader", id.0),
            })?;

        let mut properties = VkPhysicalDeviceProperties::default();
        // SAFETY: `properties` is a live out-pointer for the call.
        unsafe { (api.get_physical_device_properties)(physical, &mut properties) };
        let name = c_string(&properties.device_name);

        let mut family_count: u32 = 0;
        // SAFETY: a null array asks for the queue-family count.
        unsafe {
            (api.get_physical_device_queue_family_properties)(
                physical,
                &mut family_count,
                null_mut(),
            );
        }
        if family_count == 0 {
            return Err(VkError::Invalid {
                detail: format!("device `{name}` reports no queue family"),
            });
        }
        let mut families = vec![VkQueueFamilyProperties::default(); family_count as usize];
        let mut written = family_count;
        // SAFETY: `families` is sized for `written` entries.
        unsafe {
            (api.get_physical_device_queue_family_properties)(
                physical,
                &mut written,
                families.as_mut_ptr(),
            );
        }
        families.truncate(written as usize);
        let (family_index, _) = families
            .iter()
            .enumerate()
            .find(|(_, family)| {
                family.queue_flags & QUEUE_COMPUTE_BIT != 0 && family.queue_count > 0
            })
            .ok_or_else(|| VkError::Invalid {
                detail: format!("device `{name}` has no compute queue family"),
            })?;
        let queue_family = u32::try_from(family_index).unwrap_or(0);

        let priorities = [1.0f32];
        let queue_info = VkDeviceQueueCreateInfo {
            s_type: STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
            p_queue_priorities: priorities.as_ptr(),
            queue_family_index: queue_family,
            queue_count: 1,
            ..Default::default()
        };
        #[cfg(windows)]
        let (extensions, external_memory, external_semaphore) = device_extensions(api, physical)?;
        #[cfg(unix)]
        let (extensions, _, _) = device_extensions(api, physical)?;
        let extension_pointers: Vec<*const std::ffi::c_char> =
            extensions.iter().map(|name| name.as_ptr()).collect();
        let timeline = timeline_features(api, physical, &properties);
        let mut create_info = VkDeviceCreateInfo {
            s_type: STRUCTURE_TYPE_DEVICE_CREATE_INFO,
            queue_create_info_count: 1,
            p_queue_create_infos: &queue_info,
            enabled_extension_count: u32::try_from(extension_pointers.len()).unwrap_or(0),
            pp_enabled_extension_names: extension_pointers.as_ptr(),
            ..Default::default()
        };
        if let Some(timeline) = &timeline {
            create_info.p_next =
                (timeline as *const VkPhysicalDeviceTimelineSemaphoreFeatures).cast();
        }
        #[cfg(windows)]
        let timeline_semaphore = timeline.is_some();
        let mut device: VkDevice = null_mut();
        // SAFETY: the create info references live locals and requests one
        // compute queue plus the external-memory extensions the physical
        // device advertises.
        check(unsafe { (api.create_device)(physical, &create_info, null(), &mut device) })?;

        let device_api = match DeviceApi::resolve(|name| {
            let name = c_name(name);
            // SAFETY: `device` is the device just created and `name` is a
            // NUL-terminated entry-point name supported by the loader.
            let pointer = unsafe { (api.get_device_proc_addr)(device, name.as_ptr()) };
            (!pointer.is_null()).then_some(pointer)
        }) {
            Ok(api) => api,
            Err(error) => {
                // SAFETY: the device was created above; the loader-exported
                // destroy hook releases it even though the table is partial.
                unsafe { (self.inner.destroy_device)(device, null()) };
                return Err(error.into());
            }
        };

        let mut queue: VkQueue = null_mut();
        // SAFETY: the device was created with one queue in `queue_family`,
        // index 0.
        unsafe { (device_api.get_device_queue)(device, queue_family, 0, &mut queue) };

        let pool_info = VkCommandPoolCreateInfo {
            s_type: STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
            flags: COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
            queue_family_index: queue_family,
            ..Default::default()
        };
        let mut command_pool: VkCommandPool = NULL_HANDLE;
        // SAFETY: `pool_info` is a live structure naming the device's queue
        // family and `command_pool` is a valid out-pointer.
        let created = unsafe {
            (device_api.create_command_pool)(device, &pool_info, null(), &mut command_pool)
        };
        if let Err(error) = check(created) {
            // SAFETY: the device was created above and still has no child
            // objects to destroy.
            unsafe { (device_api.destroy_device)(device, null()) };
            return Err(error);
        }

        let mut memory = VkPhysicalDeviceMemoryProperties::default();
        // SAFETY: `memory` is a live out-pointer for the call.
        unsafe { (api.get_physical_device_memory_properties)(physical, &mut memory) };

        Ok(VulkanDevice {
            inner: Rc::new(DeviceInner {
                _instance: Rc::clone(&self.inner),
                device,
                queue,
                queue_family,
                api: device_api,
                command_pool,
                memory,
                id,
                name,
                #[cfg(windows)]
                external_memory,
                #[cfg(windows)]
                external_semaphore,
                #[cfg(windows)]
                timeline_semaphore,
            }),
        })
    }
}

/// A device-level handle to one open Vulkan physical device.
///
/// Buffers and kernels hold this device open; the last drop waits for idle
/// and destroys the logical device.
pub struct VulkanDevice {
    inner: Rc<DeviceInner>,
}

struct DeviceInner {
    /// Keeps the instance (and thereby the loader) alive for the device.
    _instance: Rc<InstanceInner>,
    device: VkDevice,
    queue: VkQueue,
    queue_family: u32,
    api: DeviceApi,
    command_pool: VkCommandPool,
    memory: VkPhysicalDeviceMemoryProperties,
    id: DeviceId,
    name: String,
    /// Whether `VK_KHR_external_memory_win32` is enabled on the logical
    /// device; only the Windows NT-handle interop path reads it.
    #[cfg(windows)]
    external_memory: bool,
    /// Whether `VK_KHR_external_semaphore_win32` is enabled on the logical
    /// device; only the Windows NT-handle interop path reads it.
    #[cfg(windows)]
    external_semaphore: bool,
    /// Whether the logical device enabled the timeline-semaphore feature;
    /// only the Windows NT-handle interop path reads it.
    #[cfg(windows)]
    timeline_semaphore: bool,
}

impl Drop for DeviceInner {
    fn drop(&mut self) {
        // SAFETY: every buffer and kernel holds an `Rc` to this struct and is
        // dropped before it, so no child object survives the wait; the device
        // then destroys its remaining children (the command pool) and itself.
        unsafe {
            (self.api.device_wait_idle)(self.device);
            (self.api.destroy_command_pool)(self.device, self.command_pool, null());
            (self.api.destroy_device)(self.device, null());
        }
    }
}

impl fmt::Debug for VulkanDevice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VulkanDevice")
            .field("id", &self.id())
            .field("name", &self.name())
            .finish_non_exhaustive()
    }
}

impl DeviceInner {
    /// Index of a memory type that satisfies `required` within `type_bits`,
    /// preferring device-local types.
    fn memory_type(&self, type_bits: u32, required: u32) -> Option<u32> {
        let mut fallback = None;
        for index in 0..self.memory.memory_type_count as usize {
            let ty = self.memory.memory_types[index];
            if type_bits & (1 << index) == 0 || ty.property_flags & required != required {
                continue;
            }
            if ty.property_flags & MEMORY_PROPERTY_DEVICE_LOCAL != 0 {
                return Some(index as u32);
            }
            fallback.get_or_insert(index as u32);
        }
        fallback
    }

    /// Allocates `allocate` and binds it to `buffer`, which the caller
    /// created and which owns no memory yet.
    ///
    /// On failure the caller's objects are released before returning: the
    /// buffer is destroyed when the allocation fails, and both the memory and
    /// the buffer are released when the bind fails.
    ///
    /// # Safety
    ///
    /// `buffer` must be a live buffer of this device without a memory
    /// binding, and `allocate` a valid allocation info for it.
    unsafe fn allocate_and_bind(
        &self,
        allocate: &VkMemoryAllocateInfo,
        buffer: VkBuffer,
    ) -> Result<VkDeviceMemory, VkError> {
        let mut memory: VkDeviceMemory = NULL_HANDLE;
        // SAFETY: the caller guarantees `allocate` is valid and `memory` is a
        // live out-pointer.
        let allocated =
            unsafe { (self.api.allocate_memory)(self.device, allocate, null(), &mut memory) };
        if let Err(error) = check(allocated) {
            // SAFETY: the buffer was created by the caller and owns no memory.
            unsafe { (self.api.destroy_buffer)(self.device, buffer, null()) };
            return Err(error);
        }
        // SAFETY: both handles are live and the memory is unbound.
        let bound = unsafe { (self.api.bind_buffer_memory)(self.device, buffer, memory, 0) };
        if let Err(error) = check(bound) {
            // SAFETY: both objects were created above and nothing else
            // references them.
            unsafe {
                (self.api.free_memory)(self.device, memory, null());
                (self.api.destroy_buffer)(self.device, buffer, null());
            }
            return Err(error);
        }
        Ok(memory)
    }
}

impl VulkanDevice {
    /// Identifier of this device in the discovery order.
    pub fn id(&self) -> DeviceId {
        self.inner.id
    }

    /// Family of this device; always [`Family::Vulkan`].
    pub fn family(&self) -> Family {
        Family::Vulkan
    }

    /// Name the loader reported for the physical device.
    pub fn name(&self) -> &str {
        &self.inner.name
    }

    /// Raw `VkDevice` handle for `gpu::raw` interop.
    ///
    /// The device is owned by this handle: callers must not destroy it and
    /// must not use it after the last device clone is dropped.
    #[must_use]
    pub fn raw_device(&self) -> *mut std::ffi::c_void {
        self.inner.device
    }

    /// Raw `VkQueue` handle of the compute queue, for `gpu::raw` interop.
    #[must_use]
    pub fn raw_queue(&self) -> *mut std::ffi::c_void {
        self.inner.queue
    }

    /// Allocates a host-visible storage buffer of `len` bytes.
    ///
    /// # Errors
    ///
    /// Returns [`VkError::Invalid`] for a zero length or when no host-visible
    /// coherent memory type exists, and [`VkError::Status`] when the buffer
    /// cannot be created or bound.
    pub fn allocate(&self, len: usize) -> Result<VulkanBuffer, VkError> {
        if len == 0 {
            return Err(VkError::Invalid {
                detail: "cannot allocate a zero-length buffer".to_owned(),
            });
        }
        let inner = &*self.inner;
        let api = &inner.api;
        let size = u64::try_from(len).map_err(|_| VkError::Invalid {
            detail: "buffer length exceeds the Vulkan size domain".to_owned(),
        })?;
        let info = VkBufferCreateInfo {
            s_type: STRUCTURE_TYPE_BUFFER_CREATE_INFO,
            size,
            usage: BUFFER_USAGE_STORAGE_BUFFER
                | BUFFER_USAGE_TRANSFER_SRC
                | BUFFER_USAGE_TRANSFER_DST,
            sharing_mode: SHARING_MODE_EXCLUSIVE,
            ..Default::default()
        };
        let mut buffer: VkBuffer = NULL_HANDLE;
        // SAFETY: the create info is a live local; the out-pointer is valid.
        check(unsafe { (api.create_buffer)(inner.device, &info, null(), &mut buffer) })?;
        let mut requirements = VkMemoryRequirements::default();
        // SAFETY: `requirements` is a live out-pointer for the call.
        unsafe { (api.get_buffer_memory_requirements)(inner.device, buffer, &mut requirements) };
        let Some(memory_type) = inner.memory_type(
            requirements.memory_type_bits,
            MEMORY_PROPERTY_HOST_VISIBLE | MEMORY_PROPERTY_HOST_COHERENT,
        ) else {
            // SAFETY: the buffer was created above and owns no memory yet.
            unsafe { (api.destroy_buffer)(inner.device, buffer, null()) };
            return Err(VkError::Invalid {
                detail: "the device has no host-visible coherent memory type".to_owned(),
            });
        };
        let allocate = VkMemoryAllocateInfo {
            s_type: STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            allocation_size: requirements.size,
            memory_type_index: memory_type,
            ..Default::default()
        };
        // SAFETY: the buffer was created above and owns no memory yet, and
        // `allocate` is a valid allocation info for it.
        let memory = unsafe { inner.allocate_and_bind(&allocate, buffer) }?;
        Ok(VulkanBuffer {
            device: Rc::clone(&self.inner),
            buffer,
            memory,
            len,
        })
    }

    /// Imports a buffer exported by another family
    /// (`VK_KHR_external_memory_win32`).
    ///
    /// `external` carries the NT handle and the exported allocation size; the
    /// returned buffer covers its first `len` bytes. The import is dedicated,
    /// so the returned buffer owns the allocation; the NT handle itself stays
    /// owned by `external`, which duplicates it into the driver.
    ///
    /// # Errors
    ///
    /// Returns [`VkError::Unsupported`] when the device does not enable
    /// `VK_KHR_external_memory_win32`, [`VkError::Invalid`] when `len` does
    /// not fit the exported allocation, and [`VkError::Status`] when the
    /// buffer or its memory cannot be created or bound.
    #[cfg(windows)]
    pub fn import_external_buffer(
        &self,
        external: &ExternalBuffer,
        len: usize,
    ) -> Result<VulkanBuffer, VkError> {
        if !self.inner.external_memory {
            return Err(VkError::Unsupported {
                feature: "VK_KHR_external_memory_win32",
            });
        }
        if len == 0 || len > external.len() {
            return Err(VkError::Invalid {
                detail: format!(
                    "an import of {len} bytes does not fit a {}-byte allocation",
                    external.len()
                ),
            });
        }
        let inner = &*self.inner;
        let api = &inner.api;
        let size = u64::try_from(len).map_err(|_| VkError::Invalid {
            detail: "buffer length exceeds the Vulkan size domain".to_owned(),
        })?;
        let external_info = VkExternalMemoryBufferCreateInfo {
            s_type: STRUCTURE_TYPE_EXTERNAL_MEMORY_BUFFER_CREATE_INFO,
            p_next: null(),
            handle_types: EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_WIN32,
        };
        let info = VkBufferCreateInfo {
            s_type: STRUCTURE_TYPE_BUFFER_CREATE_INFO,
            p_next: (&external_info as *const VkExternalMemoryBufferCreateInfo).cast(),
            size,
            usage: BUFFER_USAGE_STORAGE_BUFFER
                | BUFFER_USAGE_TRANSFER_SRC
                | BUFFER_USAGE_TRANSFER_DST,
            sharing_mode: SHARING_MODE_EXCLUSIVE,
            ..Default::default()
        };
        let mut buffer: VkBuffer = NULL_HANDLE;
        // SAFETY: the create-info chain references live locals; the
        // out-pointer is valid.
        check(unsafe { (api.create_buffer)(inner.device, &info, null(), &mut buffer) })?;
        let mut requirements = VkMemoryRequirements::default();
        // SAFETY: `requirements` is a live out-pointer for the call.
        unsafe { (api.get_buffer_memory_requirements)(inner.device, buffer, &mut requirements) };
        let Some(memory_type) = inner.memory_type(requirements.memory_type_bits, 0) else {
            // SAFETY: the buffer was created above and owns no memory yet.
            unsafe { (api.destroy_buffer)(inner.device, buffer, null()) };
            return Err(VkError::Invalid {
                detail: "no memory type matches the imported buffer".to_owned(),
            });
        };
        let import = VkImportMemoryWin32HandleInfoKHR {
            s_type: STRUCTURE_TYPE_IMPORT_MEMORY_WIN32_HANDLE_INFO_KHR,
            p_next: null(),
            handle_type: EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_WIN32,
            handle: external.win32_handle() as usize as *mut std::ffi::c_void,
            name: std::ptr::null(),
        };
        let dedicated = VkMemoryDedicatedAllocateInfo {
            s_type: STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO,
            p_next: (&import as *const VkImportMemoryWin32HandleInfoKHR).cast(),
            image: 0,
            buffer,
        };
        let allocate = VkMemoryAllocateInfo {
            s_type: STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            p_next: (&dedicated as *const VkMemoryDedicatedAllocateInfo).cast(),
            allocation_size: external.len() as u64,
            memory_type_index: memory_type,
        };
        // SAFETY: the buffer was created above and owns no memory yet, and
        // `allocate` is a valid allocation info for it.
        let memory = unsafe { inner.allocate_and_bind(&allocate, buffer) }?;
        Ok(VulkanBuffer {
            device: Rc::clone(&self.inner),
            buffer,
            memory,
            len,
        })
    }

    /// Creates a timeline semaphore that other families can import
    /// (`VK_KHR_external_semaphore_win32`).
    ///
    /// The semaphore starts at value 0 and is exported as an NT handle by
    /// [`TimelineSemaphore::win32_handle`]. A launch issued through
    /// [`VulkanKernel::launch_waiting`] waits for a value signalled by the
    /// exporting family, so host-visible buffer contents written before that
    /// signal are visible to the waiting dispatch.
    ///
    /// # Errors
    ///
    /// Returns [`VkError::Unsupported`] when the device does not enable the
    /// Win32 external-semaphore extension and [`VkError::Status`] when the
    /// semaphore cannot be created.
    #[cfg(windows)]
    pub fn export_timeline_semaphore(&self) -> Result<TimelineSemaphore, VkError> {
        if !self.inner.external_semaphore || !self.inner.timeline_semaphore {
            return Err(VkError::Unsupported {
                feature: "VK_KHR_external_semaphore_win32 with timeline semaphores",
            });
        }
        let inner = &*self.inner;
        let export = VkExportSemaphoreCreateInfo {
            s_type: STRUCTURE_TYPE_EXPORT_SEMAPHORE_CREATE_INFO,
            p_next: null(),
            handle_types: EXTERNAL_SEMAPHORE_HANDLE_TYPE_OPAQUE_WIN32,
        };
        let timeline = VkSemaphoreTypeCreateInfo {
            s_type: STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
            p_next: (&export as *const VkExportSemaphoreCreateInfo).cast(),
            semaphore_type: SEMAPHORE_TYPE_TIMELINE,
            initial_value: 0,
        };
        let info = VkSemaphoreCreateInfo {
            s_type: STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
            p_next: (&timeline as *const VkSemaphoreTypeCreateInfo).cast(),
            flags: 0,
        };
        let mut semaphore: u64 = NULL_HANDLE;
        // SAFETY: the create-info chain references live locals; the
        // out-pointer is valid.
        check(unsafe {
            (inner.api.create_semaphore)(inner.device, &info, null(), &mut semaphore)
        })?;
        Ok(TimelineSemaphore {
            device: Rc::clone(&self.inner),
            semaphore,
        })
    }

    /// Whether this device enabled `VK_KHR_external_memory_win32`.
    #[cfg(windows)]
    pub fn supports_external_memory(&self) -> bool {
        self.inner.external_memory
    }

    /// Whether this device enabled `VK_KHR_external_semaphore_win32`.
    #[cfg(windows)]
    pub fn supports_external_semaphore(&self) -> bool {
        self.inner.external_semaphore
    }

    /// Whether this device enabled the timeline-semaphore feature.
    #[cfg(windows)]
    pub fn supports_timeline_semaphore(&self) -> bool {
        self.inner.timeline_semaphore
    }

    /// Builds a compute kernel from a SPIR-V image.
    ///
    /// `descriptor_count` storage-buffer bindings occupy descriptor set 0 in
    /// binding order (matching the kernel's device-slice parameters);
    /// `push_constant_bytes` declares the push-constant block for the scalar
    /// parameters (0 for none). `entry` is the mangled `_coral_*` entry-point
    /// name of the image.
    ///
    /// # Errors
    ///
    /// Returns [`VkError::Invalid`] for a malformed image, entry name or push
    /// size, and [`VkError::Status`] when Vulkan object creation fails.
    pub fn create_kernel(
        &self,
        spirv: &[u8],
        entry: &str,
        descriptor_count: u32,
        push_constant_bytes: u32,
    ) -> Result<VulkanKernel, VkError> {
        if spirv.is_empty() || !spirv.len().is_multiple_of(4) {
            return Err(VkError::Invalid {
                detail: format!(
                    "a SPIR-V image is a non-empty word stream, got {} bytes",
                    spirv.len()
                ),
            });
        }
        let entry = CString::new(entry).map_err(|_| VkError::Invalid {
            detail: "entry-point name contains a NUL byte".to_owned(),
        })?;
        let push_size = push_constant_bytes.next_multiple_of(4);
        if push_size > MAX_PUSH_CONSTANT_BYTES {
            return Err(VkError::Invalid {
                detail: format!(
                    "push constants of {push_constant_bytes} bytes exceed the guaranteed {MAX_PUSH_CONSTANT_BYTES}"
                ),
            });
        }
        let inner = &*self.inner;
        let api = &inner.api;
        let mut scratch = Scratch {
            api,
            device: inner.device,
            module: NULL_HANDLE,
            set_layout: NULL_HANDLE,
            layout: NULL_HANDLE,
            pipeline: NULL_HANDLE,
            pool: NULL_HANDLE,
            fence: NULL_HANDLE,
        };

        let words: Vec<u32> = spirv
            .chunks_exact(4)
            .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect();
        let module_info = VkShaderModuleCreateInfo {
            s_type: STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
            code_size: spirv.len(),
            p_code: words.as_ptr(),
            ..Default::default()
        };
        // SAFETY: `module_info` describes a live, 4-byte-aligned word buffer
        // of `code_size` bytes; the driver copies the code.
        check(unsafe {
            (api.create_shader_module)(inner.device, &module_info, null(), &mut scratch.module)
        })?;

        let bindings: Vec<VkDescriptorSetLayoutBinding> = (0..descriptor_count)
            .map(|binding| VkDescriptorSetLayoutBinding {
                binding,
                descriptor_type: DESCRIPTOR_TYPE_STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: SHADER_STAGE_COMPUTE_BIT,
                p_immutable_samplers: null(),
            })
            .collect();
        let set_layout_info = VkDescriptorSetLayoutCreateInfo {
            s_type: STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
            binding_count: descriptor_count,
            p_bindings: bindings.as_ptr(),
            ..Default::default()
        };
        // SAFETY: the binding array holds `binding_count` live entries.
        check(unsafe {
            (api.create_descriptor_set_layout)(
                inner.device,
                &set_layout_info,
                null(),
                &mut scratch.set_layout,
            )
        })?;

        let push_range = VkPushConstantRange {
            stage_flags: SHADER_STAGE_COMPUTE_BIT,
            offset: 0,
            size: push_size,
        };
        let pipeline_layout_info = VkPipelineLayoutCreateInfo {
            s_type: STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
            set_layout_count: 1,
            p_set_layouts: &scratch.set_layout,
            push_constant_range_count: u32::from(push_size > 0),
            p_push_constant_ranges: if push_size > 0 { &push_range } else { null() },
            ..Default::default()
        };
        // SAFETY: the layout info references live locals for the call.
        check(unsafe {
            (api.create_pipeline_layout)(
                inner.device,
                &pipeline_layout_info,
                null(),
                &mut scratch.layout,
            )
        })?;

        let stage = VkPipelineShaderStageCreateInfo {
            s_type: STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            stage: SHADER_STAGE_COMPUTE_BIT as i32,
            module: scratch.module,
            p_name: entry.as_ptr(),
            ..Default::default()
        };
        let pipeline_info = VkComputePipelineCreateInfo {
            s_type: STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
            stage,
            layout: scratch.layout,
            ..Default::default()
        };
        // SAFETY: `pipeline_info` references live locals; no pipeline cache or
        // parent pipeline is used.
        check(unsafe {
            (api.create_compute_pipelines)(
                inner.device,
                NULL_HANDLE,
                1,
                &pipeline_info,
                null(),
                &mut scratch.pipeline,
            )
        })?;
        // The pipeline copies what it needs from the module.
        // SAFETY: the module was created above and is not referenced after
        // pipeline creation.
        unsafe {
            (api.destroy_shader_module)(inner.device, scratch.module, null());
        }
        scratch.module = NULL_HANDLE;

        let pool_size = VkDescriptorPoolSize {
            ty: DESCRIPTOR_TYPE_STORAGE_BUFFER,
            descriptor_count,
        };
        let pool_info = VkDescriptorPoolCreateInfo {
            s_type: STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
            max_sets: 1,
            pool_size_count: u32::from(descriptor_count > 0),
            p_pool_sizes: if descriptor_count > 0 {
                &pool_size
            } else {
                null()
            },
            ..Default::default()
        };
        // SAFETY: the pool info references live locals for the call.
        check(unsafe {
            (api.create_descriptor_pool)(inner.device, &pool_info, null(), &mut scratch.pool)
        })?;
        let mut descriptor_set: VkDescriptorSet = null_mut();
        let allocate = VkDescriptorSetAllocateInfo {
            s_type: STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
            descriptor_pool: scratch.pool,
            descriptor_set_count: 1,
            p_set_layouts: &scratch.set_layout,
            ..Default::default()
        };
        // SAFETY: the pool and the set layout were created above.
        check(unsafe {
            (api.allocate_descriptor_sets)(inner.device, &allocate, &mut descriptor_set)
        })?;

        let fence_info = VkFenceCreateInfo {
            s_type: STRUCTURE_TYPE_FENCE_CREATE_INFO,
            ..Default::default()
        };
        // SAFETY: `fence_info` is a live local; the fence starts unsignalled.
        check(unsafe {
            (api.create_fence)(inner.device, &fence_info, null(), &mut scratch.fence)
        })?;

        let buffer_info = VkCommandBufferAllocateInfo {
            s_type: STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
            command_pool: inner.command_pool,
            level: COMMAND_BUFFER_LEVEL_PRIMARY,
            command_buffer_count: 1,
            ..Default::default()
        };
        let mut command_buffer: VkCommandBuffer = null_mut();
        // SAFETY: the command pool belongs to this device and the info
        // requests one primary buffer.
        check(unsafe {
            (api.allocate_command_buffers)(inner.device, &buffer_info, &mut command_buffer)
        })?;

        Ok(VulkanKernel {
            device: Rc::clone(&self.inner),
            pipeline: std::mem::replace(&mut scratch.pipeline, NULL_HANDLE),
            layout: std::mem::replace(&mut scratch.layout, NULL_HANDLE),
            set_layout: std::mem::replace(&mut scratch.set_layout, NULL_HANDLE),
            pool: std::mem::replace(&mut scratch.pool, NULL_HANDLE),
            fence: std::mem::replace(&mut scratch.fence, NULL_HANDLE),
            command_buffer,
            descriptor_set,
            descriptor_count,
            push_size,
            queue_family: inner.queue_family,
        })
    }
}

/// Partial kernel construction: destroys every object created so far when a
/// later step fails.
struct Scratch<'a> {
    api: &'a DeviceApi,
    device: VkDevice,
    module: VkShaderModule,
    set_layout: VkDescriptorSetLayout,
    layout: VkPipelineLayout,
    pipeline: VkPipeline,
    pool: VkDescriptorPool,
    fence: VkFence,
}

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        // SAFETY: every non-zero handle was created by the device above and
        // is not referenced elsewhere; destruction order follows section 2.5
        // (dependents before dependencies).
        unsafe {
            if self.fence != NULL_HANDLE {
                (self.api.destroy_fence)(self.device, self.fence, null());
            }
            if self.pool != NULL_HANDLE {
                (self.api.destroy_descriptor_pool)(self.device, self.pool, null());
            }
            if self.pipeline != NULL_HANDLE {
                (self.api.destroy_pipeline)(self.device, self.pipeline, null());
            }
            if self.layout != NULL_HANDLE {
                (self.api.destroy_pipeline_layout)(self.device, self.layout, null());
            }
            if self.set_layout != NULL_HANDLE {
                (self.api.destroy_descriptor_set_layout)(self.device, self.set_layout, null());
            }
            if self.module != NULL_HANDLE {
                (self.api.destroy_shader_module)(self.device, self.module, null());
            }
        }
    }
}

/// A host-visible storage buffer.
pub struct VulkanBuffer {
    device: Rc<DeviceInner>,
    buffer: VkBuffer,
    memory: VkDeviceMemory,
    len: usize,
}

impl VulkanBuffer {
    len_accessors!();

    /// Raw `VkBuffer` handle for `gpu::raw` interop (a non-dispatchable
    /// handle carried as `u64`).
    ///
    /// The buffer is destroyed by this value's owner; callers must not
    /// destroy it.
    #[must_use]
    pub fn raw_buffer(&self) -> u64 {
        self.buffer
    }

    /// Raw `VkDeviceMemory` handle backing the buffer.
    #[must_use]
    pub fn raw_memory(&self) -> u64 {
        self.memory
    }

    /// Copies host bytes to the start of the buffer.
    ///
    /// # Errors
    ///
    /// Returns [`VkError::BufferOverrun`] when `bytes` exceeds the capacity
    /// and [`VkError::Status`] when the mapping fails.
    pub fn upload(&self, bytes: &[u8]) -> Result<(), VkError> {
        if bytes.len() > self.len {
            return Err(VkError::BufferOverrun {
                requested: bytes.len(),
                available: self.len,
            });
        }
        let api = &self.device.api;
        let device = self.device.device;
        let mut mapped: *mut std::ffi::c_void = null_mut();
        // SAFETY: the memory was bound to this buffer at offset 0; mapping
        // the whole allocation is always in range.
        check(unsafe { (api.map_memory)(device, self.memory, 0, VK_WHOLE_SIZE, 0, &mut mapped) })?;
        if mapped.is_null() {
            return Err(VkError::Invalid {
                detail: "vkMapMemory returned a null pointer".to_owned(),
            });
        }
        // SAFETY: the mapped range covers `self.len >= bytes.len()` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped.cast::<u8>(), bytes.len());
            (api.unmap_memory)(device, self.memory);
        }
        Ok(())
    }

    /// Copies buffer contents into `out`.
    ///
    /// # Errors
    ///
    /// Returns [`VkError::BufferOverrun`] when `out` is larger than the
    /// buffer and [`VkError::Status`] when the mapping fails.
    pub fn readback(&self, out: &mut [u8]) -> Result<(), VkError> {
        if out.len() > self.len {
            return Err(VkError::BufferOverrun {
                requested: out.len(),
                available: self.len,
            });
        }
        let api = &self.device.api;
        let device = self.device.device;
        let mut mapped: *mut std::ffi::c_void = null_mut();
        // SAFETY: the memory was bound to this buffer at offset 0; mapping
        // the whole allocation is always in range.
        check(unsafe { (api.map_memory)(device, self.memory, 0, VK_WHOLE_SIZE, 0, &mut mapped) })?;
        if mapped.is_null() {
            return Err(VkError::Invalid {
                detail: "vkMapMemory returned a null pointer".to_owned(),
            });
        }
        // SAFETY: the mapped range covers `self.len >= out.len()` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(mapped.cast::<u8>(), out.as_mut_ptr(), out.len());
            (api.unmap_memory)(device, self.memory);
        }
        Ok(())
    }
}

impl fmt::Debug for VulkanBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VulkanBuffer")
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

impl Drop for VulkanBuffer {
    fn drop(&mut self) {
        // SAFETY: both handles were created by this device and are not
        // referenced elsewhere; the device itself is kept alive by `device`.
        unsafe {
            (self.device.api.destroy_buffer)(self.device.device, self.buffer, null());
            (self.device.api.free_memory)(self.device.device, self.memory, null());
        }
    }
}

/// One compiled compute pipeline with its descriptor set and command buffer.
pub struct VulkanKernel {
    device: Rc<DeviceInner>,
    pipeline: VkPipeline,
    layout: VkPipelineLayout,
    set_layout: VkDescriptorSetLayout,
    pool: VkDescriptorPool,
    fence: VkFence,
    command_buffer: VkCommandBuffer,
    descriptor_set: VkDescriptorSet,
    descriptor_count: u32,
    push_size: u32,
    queue_family: u32,
}

impl VulkanKernel {
    /// Number of storage-buffer bindings in descriptor set 0.
    pub fn descriptor_count(&self) -> u32 {
        self.descriptor_count
    }

    /// Declared push-constant block size in bytes.
    pub fn push_constant_bytes(&self) -> u32 {
        self.push_size
    }

    /// Raw `VkPipeline` handle for `gpu::raw` interop.
    ///
    /// The pipeline is destroyed by this kernel's owner; callers must not
    /// destroy it.
    #[must_use]
    pub fn raw_pipeline(&self) -> u64 {
        self.pipeline
    }

    /// Dispatch of a transient command buffer, synchronously waited.
    ///
    /// `groups` is the dispatch group count; `buffers` fills descriptor set 0
    /// in binding order; `push_constants` is copied into the declared block
    /// (padded with zero bytes to a 4-byte multiple).
    ///
    /// # Errors
    ///
    /// Returns [`VkError::Invalid`] when the argument counts or buffer
    /// ownership do not match the kernel, and [`VkError::Status`] when
    /// recording, submission or the wait fails.
    pub fn launch(
        &self,
        groups: [u32; 3],
        buffers: &[&VulkanBuffer],
        push_constants: &[u8],
    ) -> Result<(), VkError> {
        self.dispatch(groups, buffers, push_constants, None, u64::MAX)
    }

    /// Launches after the queue waits for `semaphore` to reach `value`.
    ///
    /// The wait blocks the queue until the exporting family signals, with a
    /// 30-second ceiling so a lost producer surfaces as a
    /// [`VkError::Status`] (`VK_TIMEOUT`) instead of hanging the caller.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`VulkanKernel::launch`], plus
    /// [`VkError::Invalid`] when `semaphore` belongs to another device.
    #[cfg(windows)]
    pub fn launch_waiting(
        &self,
        groups: [u32; 3],
        buffers: &[&VulkanBuffer],
        push_constants: &[u8],
        semaphore: &TimelineSemaphore,
        value: u64,
    ) -> Result<(), VkError> {
        if !Rc::ptr_eq(&self.device, &semaphore.device) {
            return Err(VkError::Invalid {
                detail: "the wait semaphore belongs to a different device".to_owned(),
            });
        }
        self.dispatch(
            groups,
            buffers,
            push_constants,
            Some((semaphore.semaphore, value)),
            30_000_000_000,
        )
    }

    fn dispatch(
        &self,
        groups: [u32; 3],
        buffers: &[&VulkanBuffer],
        push_constants: &[u8],
        wait: Option<(u64, u64)>,
        timeout: u64,
    ) -> Result<(), VkError> {
        if buffers.len() != self.descriptor_count as usize {
            return Err(VkError::Invalid {
                detail: format!(
                    "kernel declares {} storage buffers, launch passed {}",
                    self.descriptor_count,
                    buffers.len()
                ),
            });
        }
        for buffer in buffers {
            if !Rc::ptr_eq(&self.device, &buffer.device) {
                return Err(VkError::Invalid {
                    detail: "a launch buffer belongs to a different device".to_owned(),
                });
            }
        }
        if push_constants.len() > self.push_size as usize {
            return Err(VkError::Invalid {
                detail: format!(
                    "kernel declares a {} -byte push block, launch passed {}",
                    self.push_size,
                    push_constants.len()
                ),
            });
        }
        let padded;
        let push_bytes: &[u8] = if push_constants.len().is_multiple_of(4) {
            push_constants
        } else {
            padded = {
                let mut bytes = push_constants.to_vec();
                bytes.resize(push_constants.len().next_multiple_of(4), 0);
                bytes
            };
            &padded
        };

        let inner = &*self.device;
        let api = &inner.api;

        let infos: Vec<VkDescriptorBufferInfo> = buffers
            .iter()
            .map(|buffer| VkDescriptorBufferInfo {
                buffer: buffer.buffer,
                offset: 0,
                range: VK_WHOLE_SIZE,
            })
            .collect();
        let writes: Vec<VkWriteDescriptorSet> = infos
            .iter()
            .enumerate()
            .map(|(binding, info)| VkWriteDescriptorSet {
                s_type: STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
                dst_set: self.descriptor_set,
                dst_binding: u32::try_from(binding).unwrap_or(u32::MAX),
                descriptor_count: 1,
                descriptor_type: DESCRIPTOR_TYPE_STORAGE_BUFFER,
                p_buffer_info: info,
                ..Default::default()
            })
            .collect();
        if !writes.is_empty() {
            // SAFETY: the write array references live descriptor infos; no
            // copies are requested.
            unsafe {
                (api.update_descriptor_sets)(
                    inner.device,
                    u32::try_from(writes.len()).unwrap_or(u32::MAX),
                    writes.as_ptr(),
                    0,
                    null(),
                );
            }
        }

        // SAFETY: the command buffer was allocated from this device and is
        // re-recordable (pool flag); every recorded bind references objects
        // created on this device.
        unsafe {
            check((api.reset_command_buffer)(self.command_buffer, 0))?;
            let begin = VkCommandBufferBeginInfo {
                s_type: STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                flags: COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
                ..Default::default()
            };
            check((api.begin_command_buffer)(self.command_buffer, &begin))?;
            (api.cmd_bind_pipeline)(
                self.command_buffer,
                PIPELINE_BIND_POINT_COMPUTE,
                self.pipeline,
            );
            if !writes.is_empty() {
                (api.cmd_bind_descriptor_sets)(
                    self.command_buffer,
                    PIPELINE_BIND_POINT_COMPUTE,
                    self.layout,
                    0,
                    1,
                    &self.descriptor_set,
                    0,
                    null(),
                );
            }
            if !push_bytes.is_empty() {
                (api.cmd_push_constants)(
                    self.command_buffer,
                    self.layout,
                    SHADER_STAGE_COMPUTE_BIT,
                    0,
                    u32::try_from(push_bytes.len()).unwrap_or(0),
                    push_bytes.as_ptr().cast(),
                );
            }
            (api.cmd_dispatch)(self.command_buffer, groups[0], groups[1], groups[2]);
            check((api.end_command_buffer)(self.command_buffer))?;
        }

        let command_buffers = [self.command_buffer];
        let wait_semaphore = [wait.map_or(0, |(semaphore, _)| semaphore)];
        let wait_value = [wait.map_or(0, |(_, value)| value)];
        let wait_stage = [PIPELINE_STAGE_ALL_COMMANDS];
        let timeline_info = wait.is_some().then(|| VkTimelineSemaphoreSubmitInfo {
            s_type: STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            wait_semaphore_value_count: 1,
            p_wait_semaphore_values: wait_value.as_ptr(),
            ..Default::default()
        });
        let mut submit = VkSubmitInfo {
            s_type: STRUCTURE_TYPE_SUBMIT_INFO,
            command_buffer_count: 1,
            p_command_buffers: command_buffers.as_ptr(),
            ..Default::default()
        };
        if let Some(timeline) = &timeline_info {
            submit.wait_semaphore_count = 1;
            submit.p_wait_semaphores = wait_semaphore.as_ptr();
            submit.p_wait_dst_stage_mask = wait_stage.as_ptr();
            submit.p_next = (timeline as *const VkTimelineSemaphoreSubmitInfo).cast();
        }
        let fences = [self.fence];
        // SAFETY: the fence guards this command buffer's completion and any
        // semaphore wait references a semaphore created on this device. The
        // wait blocks until completion or the caller's timeout.
        unsafe {
            check((api.reset_fences)(inner.device, 1, fences.as_ptr()))?;
            check((api.queue_submit)(inner.queue, 1, &submit, self.fence))?;
            check((api.wait_for_fences)(
                inner.device,
                1,
                &self.fence,
                VK_TRUE,
                timeout,
            ))?;
        }
        Ok(())
    }

    /// Queue family of the underlying queue; recorded for diagnostics.
    pub fn queue_family(&self) -> u32 {
        self.queue_family
    }
}

impl fmt::Debug for VulkanKernel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VulkanKernel")
            .field("descriptor_count", &self.descriptor_count)
            .field("push_size", &self.push_size)
            .finish_non_exhaustive()
    }
}

impl Drop for VulkanKernel {
    fn drop(&mut self) {
        // SAFETY: every launch waits for completion, so the pipeline and its
        // set are idle; the device is kept alive by `device`.
        unsafe {
            (self.device.api.destroy_fence)(self.device.device, self.fence, null());
            (self.device.api.destroy_descriptor_pool)(self.device.device, self.pool, null());
            (self.device.api.destroy_pipeline)(self.device.device, self.pipeline, null());
            (self.device.api.destroy_pipeline_layout)(self.device.device, self.layout, null());
            (self.device.api.destroy_descriptor_set_layout)(
                self.device.device,
                self.set_layout,
                null(),
            );
        }
    }
}

/// A timeline semaphore another family imports as an external event.
///
/// Created by [`VulkanDevice::export_timeline_semaphore`]; dropping it
/// destroys the semaphore, so keep it alive until every waiting submit has
/// completed.
#[cfg(windows)]
pub struct TimelineSemaphore {
    device: Rc<DeviceInner>,
    semaphore: u64,
}

#[cfg(windows)]
impl TimelineSemaphore {
    /// Raw `VkSemaphore` handle (non-dispatchable) for `gpu::raw` interop.
    #[must_use]
    pub fn raw_semaphore(&self) -> u64 {
        self.semaphore
    }

    /// Exports the semaphore as an opaque Win32 NT handle.
    ///
    /// The caller owns the returned handle and closes it with `CloseHandle`
    /// once the other family imported it.
    ///
    /// # Errors
    ///
    /// Returns [`VkError::Unsupported`] when the entry point was not resolved
    /// and [`VkError::Status`] when the export fails.
    pub fn win32_handle(&self) -> Result<u64, VkError> {
        let api = &self.device.api;
        let Some(get_handle) = api.get_semaphore_win32_handle else {
            return Err(VkError::Unsupported {
                feature: "VK_KHR_external_semaphore_win32",
            });
        };
        let info = VkSemaphoreGetWin32HandleInfoKHR {
            s_type: STRUCTURE_TYPE_SEMAPHORE_GET_WIN32_HANDLE_INFO_KHR,
            p_next: null(),
            semaphore: self.semaphore,
            handle_type: EXTERNAL_SEMAPHORE_HANDLE_TYPE_OPAQUE_WIN32,
        };
        let mut handle: *mut std::ffi::c_void = null_mut();
        // SAFETY: `handle` is a valid out-pointer; the semaphore is live and
        // created with exportable handle types.
        check(unsafe { get_handle(self.device.device, &info, &mut handle) })?;
        Ok(handle as usize as u64)
    }
}

#[cfg(windows)]
impl fmt::Debug for TimelineSemaphore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TimelineSemaphore")
            .field("semaphore", &self.semaphore)
            .finish_non_exhaustive()
    }
}

#[cfg(windows)]
impl Drop for TimelineSemaphore {
    fn drop(&mut self) {
        // SAFETY: no launch can still wait on the semaphore once the caller
        // drops it (launches are synchronous); the device is kept alive by
        // `device`.
        unsafe { (self.device.api.destroy_semaphore)(self.device.device, self.semaphore, null()) };
    }
}

/// Device-level extensions this runtime enables when the physical device
/// advertises them. `VK_KHR_external_memory_win32` and
/// `VK_KHR_external_semaphore_win32` carry NT-handle imports and exports;
/// other platforms use the portable allocation path without them.
#[cfg(windows)]
const WANTED_EXTENSIONS: &[&CStr] = &[
    c"VK_KHR_external_memory_win32",
    c"VK_KHR_external_semaphore_win32",
];
#[cfg(unix)]
const WANTED_EXTENSIONS: &[&CStr] = &[];

/// Queries the physical device's extensions and returns the enabled subset
/// plus whether each external-memory extension is present.
fn device_extensions(
    api: &InstanceApi,
    physical: VkPhysicalDevice,
) -> Result<(Vec<&'static CStr>, bool, bool), VkError> {
    let mut count: u32 = 0;
    // SAFETY: a null property array asks for the count.
    check(unsafe {
        (api.enumerate_device_extension_properties)(physical, null(), &mut count, null_mut())
    })?;
    let mut properties = vec![VkExtensionProperties::default(); count as usize];
    if count > 0 {
        let mut written = count;
        // SAFETY: `properties` is sized for `written` entries.
        check(unsafe {
            (api.enumerate_device_extension_properties)(
                physical,
                null(),
                &mut written,
                properties.as_mut_ptr(),
            )
        })?;
        properties.truncate(written as usize);
    }
    let has = |name: &[u8]| {
        properties.iter().any(|property| {
            let end = property
                .name
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(property.name.len());
            &property.name[..end] == name
        })
    };
    let mut enabled = Vec::new();
    for name in WANTED_EXTENSIONS {
        if has(name.to_bytes()) {
            enabled.push(*name);
        }
    }
    let external_memory = enabled
        .iter()
        .any(|name| name.to_bytes() == b"VK_KHR_external_memory_win32");
    let external_semaphore = enabled
        .iter()
        .any(|name| name.to_bytes() == b"VK_KHR_external_semaphore_win32");
    Ok((enabled, external_memory, external_semaphore))
}

/// Probes the timeline-semaphore feature and returns the create-info struct
/// that enables it, or `None` when the loader or device cannot provide it.
///
/// Timeline semaphores entered core in Vulkan 1.2; without the enabled
/// feature a driver may silently create binary semaphores, whose NT handles
/// other families reject as timeline imports.
fn timeline_features(
    api: &InstanceApi,
    physical: VkPhysicalDevice,
    properties: &VkPhysicalDeviceProperties,
) -> Option<VkPhysicalDeviceTimelineSemaphoreFeatures> {
    let get_features = api.get_physical_device_features2?;
    if properties.api_version < API_VERSION_1_2 {
        return None;
    }
    let mut timeline = VkPhysicalDeviceTimelineSemaphoreFeatures {
        s_type: STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES,
        ..Default::default()
    };
    let mut features = VkPhysicalDeviceFeatures2 {
        s_type: STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        p_next: (&mut timeline as *mut VkPhysicalDeviceTimelineSemaphoreFeatures).cast(),
        ..Default::default()
    };
    // SAFETY: the `p_next` chain references the live `timeline` local.
    unsafe { get_features(physical, &mut features) };
    if timeline.timeline_semaphore == 0 {
        return None;
    }
    timeline.timeline_semaphore = 1;
    Some(timeline)
}

/// Instance-create info around one application description.
fn instance_info(app: &VkApplicationInfo) -> VkInstanceCreateInfo {
    VkInstanceCreateInfo {
        s_type: STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        p_application_info: app,
        ..Default::default()
    }
}

/// Extracts the NUL-terminated device name.
fn c_string(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}
