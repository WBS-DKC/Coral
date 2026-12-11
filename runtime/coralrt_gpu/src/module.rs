//! PTX modules and kernel entry handles.

use std::rc::Rc;

use crate::device::Device;
use crate::error::GpuError;
use crate::sys::{CUfunction, CUmodule};

/// A loaded PTX module.
///
/// Cloning shares the loaded image; the driver module is unloaded when the
/// last clone — including the copies held by resolved [`Kernel`] handles — is
/// dropped.
#[derive(Clone)]
pub struct Module {
    inner: Rc<ModuleInner>,
}

struct ModuleInner {
    device: Device,
    handle: CUmodule,
}

impl Drop for ModuleInner {
    fn drop(&mut self) {
        // Best effort: unload the module; queued work must have completed
        // before the last handle (and with it the owning device) disappears.
        let _ = self.device.make_current();
        let driver = self.device.driver();
        // SAFETY: the handle is owned exclusively and unloaded once.
        unsafe {
            (driver.api.cu_module_unload)(self.handle);
        }
    }
}

impl Module {
    pub(crate) fn new(device: Device, handle: CUmodule) -> Self {
        Self {
            inner: Rc::new(ModuleInner { device, handle }),
        }
    }

    /// Resolves one kernel entry point by its mangled symbol name.
    ///
    /// # Errors
    ///
    /// Returns the driver error when the module exports no function `name`.
    pub fn kernel(&self, name: &str) -> Result<Kernel, GpuError> {
        self.inner.device.make_current()?;
        let mut bytes = Vec::with_capacity(name.len() + 1);
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(0);
        let mut function = std::ptr::null_mut();
        let driver = self.inner.device.driver();
        // SAFETY: the module handle is live, `bytes` is NUL-terminated, and
        // `function` is a valid out-pointer.
        driver.check(unsafe {
            (driver.api.cu_module_get_function)(
                &mut function,
                self.inner.handle,
                bytes.as_ptr().cast(),
            )
        })?;
        Ok(Kernel {
            module: self.clone(),
            function,
            name: name.to_owned(),
        })
    }

    pub(crate) fn device(&self) -> &Device {
        &self.inner.device
    }
}

/// One kernel entry point of a loaded module.
///
/// The handle keeps its [`Module`] loaded, so a kernel can outlive the
/// `Module` value it was resolved from without dangling.
pub struct Kernel {
    module: Module,
    function: CUfunction,
    name: String,
}

impl Kernel {
    /// Mangled symbol name of the entry point.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn device(&self) -> &Device {
        self.module.device()
    }

    pub(crate) fn handle(&self) -> CUfunction {
        self.function
    }
}
