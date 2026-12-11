//! Driver initialization, device enumeration and the error-slot-free launch
//! entry points of the CUDA family.

use std::ffi::{CStr, c_char};
use std::rc::Rc;

use coralc_device::{DeviceId, DeviceInfo};

use crate::device::{self, Device};
use crate::error::{CudaError, GpuError, LoadError};
use crate::loader::Library;
use crate::sys::{Api, CUDA_SUCCESS, CUdevice, CUresult};

/// One initialized CUDA driver instance.
///
/// Construction resolves every entry point this crate uses and calls
/// `cuInit(0)`; a host without the driver library or without a usable driver
/// initialization reports a structured [`LoadError`].
pub(crate) struct Driver {
    /// Keeps the library mapped; entry points in `api` stay valid while this
    /// field is alive.
    _library: Library,
    pub(crate) api: Api,
}

impl Driver {
    /// Loads the driver library, resolves the API and initializes the driver.
    ///
    /// # Errors
    ///
    /// Returns [`LoadError::LibraryNotFound`] when no candidate library is
    /// present, [`LoadError::MissingSymbol`] when the library lacks a required
    /// entry point, and [`LoadError::Init`] when `cuInit` fails (`cuInit`
    /// reports `CUDA_ERROR_NO_DEVICE` on hosts without a usable GPU).
    pub(crate) fn load() -> Result<Self, LoadError> {
        let library = Library::open()?;
        let api = Api::resolve(&library)?;
        // SAFETY: `cuInit(0)` is the documented entry point; the table was
        // resolved from this library.
        let status = unsafe { (api.cu_init)(0) };
        if status != CUDA_SUCCESS {
            let (name, description) = describe(&api, status);
            return Err(LoadError::Init(CudaError::new(status, name, description)));
        }
        Ok(Self {
            _library: library,
            api,
        })
    }

    /// Converts a driver status into an error carrying symbolic text.
    pub(crate) fn error(&self, status: CUresult) -> CudaError {
        let (name, description) = describe(&self.api, status);
        CudaError::new(status, name, description)
    }

    /// Turns `status` into a result: `Ok(())` on `CUDA_SUCCESS`.
    pub(crate) fn check(&self, status: CUresult) -> Result<(), CudaError> {
        if status == CUDA_SUCCESS {
            return Ok(());
        }
        Err(self.error(status))
    }

    /// Number of devices the driver reports.
    pub(crate) fn device_count(&self) -> Result<u32, CudaError> {
        let mut count: i32 = 0;
        // SAFETY: `count` is a valid out-pointer for the call.
        self.check(unsafe { (self.api.cu_device_get_count)(&mut count) })?;
        Ok(u32::try_from(count).unwrap_or(0))
    }

    /// Marketing name of one device ordinal.
    pub(crate) fn device_name(&self, ordinal: CUdevice) -> Result<String, CudaError> {
        let mut buffer = [0 as c_char; 256];
        // SAFETY: the buffer is valid for `buffer.len()` bytes and the ordinal
        // is validated by the driver.
        self.check(unsafe {
            (self.api.cu_device_get_name)(buffer.as_mut_ptr(), buffer.len() as i32, ordinal)
        })?;
        // SAFETY: on success the driver wrote a NUL-terminated name.
        let name = unsafe { CStr::from_ptr(buffer.as_ptr()) };
        Ok(name.to_string_lossy().into_owned())
    }

    /// One integer device attribute (cuda.h `CUdevice_attribute` values).
    pub(crate) fn attribute(&self, ordinal: CUdevice, attribute: i32) -> Result<i32, CudaError> {
        let mut value: i32 = 0;
        // SAFETY: `value` is a valid out-pointer for the call.
        self.check(unsafe { (self.api.cu_device_get_attribute)(&mut value, attribute, ordinal) })?;
        Ok(value)
    }
}

/// Driver plus the portable device-table facade used by launchers.
pub struct Gpu {
    driver: Rc<Driver>,
}

impl Gpu {
    /// Loads the driver library and initializes it.
    ///
    /// # Errors
    ///
    /// Returns a structured [`LoadError`] when no driver library exists on the
    /// host, an entry point is missing, or initialization fails.
    pub fn load() -> Result<Self, LoadError> {
        Ok(Self {
            driver: Rc::new(Driver::load()?),
        })
    }

    /// Portable descriptions of every visible device, in driver order.
    ///
    /// Identifiers are the device ordinals, so the first device is
    /// `DeviceId(0)`; registration into a [`coralc_device::DeviceRegistry`]
    /// keeps this order and therefore deterministic selection.
    ///
    /// # Errors
    ///
    /// Returns the driver's [`CudaError`] when enumeration fails.
    pub fn devices(&self) -> Result<Vec<DeviceInfo>, CudaError> {
        let count = self.driver.device_count()?;
        let mut devices = Vec::new();
        for ordinal in 0..count {
            devices.push(device::info(&self.driver, ordinal)?);
        }
        Ok(devices)
    }

    /// Opens a device and retains its primary context.
    ///
    /// # Errors
    ///
    /// Returns a driver [`CudaError`] when the identifier does not name a
    /// visible device or the context cannot be retained.
    pub fn open(&self, id: DeviceId) -> Result<Device, GpuError> {
        Device::open(Rc::clone(&self.driver), id)
    }
}

/// Asks the driver for the symbolic name and description of one status.
fn describe(api: &Api, status: CUresult) -> (String, String) {
    let mut name = std::ptr::null();
    let mut description = std::ptr::null();
    // SAFETY: both out-pointers refer to live locals; on `CUDA_SUCCESS` the
    // driver returns static strings for the lifetime of the library.
    let name_ok =
        unsafe { (api.cu_get_error_name)(status, &mut name) } == CUDA_SUCCESS && !name.is_null();
    // SAFETY: same contract as above.
    let description_ok = unsafe { (api.cu_get_error_string)(status, &mut description) }
        == CUDA_SUCCESS
        && !description.is_null();
    let name = if name_ok {
        // SAFETY: non-null and driver-owned static text.
        unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned()
    } else {
        format!("CUDA_ERROR_{status}")
    };
    let description = if description_ok {
        // SAFETY: non-null and driver-owned static text.
        unsafe { CStr::from_ptr(description) }
            .to_string_lossy()
            .into_owned()
    } else {
        format!("status code {status}")
    };
    (name, description)
}
