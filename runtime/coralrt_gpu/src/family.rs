//! Multifamily device registry and explicit device selection.
//!
//! The GPU runtime traditionally exposed one loader per family — [`Gpu`] for
//! CUDA and [`Vulkan`] for Vulkan. [`DeviceSet`] discovers every supported
//! family in one pass, assigns each visible device a dense workspace-wide
//! [`DeviceId`] and keeps the family-local id for opening. Families whose
//! runtime is absent (driver library missing, or a driver installed without
//! devices) are skipped instead of failing discovery, so a single-vendor
//! host still gets a usable set; only genuine enumeration failures propagate
//! as [`DiscoverError`].
//!
//! Selection keeps families apart: [`DeviceSet::select`] returns the first
//! device satisfying a [`RequirementSet`], and [`DeviceSet::require_family`]
//! never falls back to another family. [`DeviceSet::open`] dispatches to the
//! owning loader and returns the typed [`OpenedDevice`].

use coralc_device::{
    DeviceId, DeviceInfo, DeviceRegistry, Family, NoSuitableDevice, RequirementSet,
};

use crate::device::Device;
use crate::driver::Gpu;
use crate::error::{GpuError, LoadError};
use crate::vulkan::{VkError, VkLoadError, Vulkan, VulkanDevice};

/// `CUDA_ERROR_NO_DEVICE`: the driver initialized but sees no GPU.
const CUDA_NO_DEVICE: i32 = 100;

/// Failure to enumerate a family whose runtime is present.
#[derive(Debug, thiserror::Error)]
pub enum DiscoverError {
    /// The CUDA driver loaded but enumeration failed.
    #[error("CUDA device enumeration failed: {0}")]
    Cuda(#[from] GpuError),
    /// The Vulkan loader loaded but enumeration failed.
    #[error("Vulkan device enumeration failed: {0}")]
    Vulkan(#[from] VkError),
}

/// Failure to open a device of a [`DeviceSet`].
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// The identifier was not assigned by this device set.
    #[error("device id {0} is not part of this device set")]
    Unknown(u32),
    /// The CUDA driver rejected the open.
    #[error(transparent)]
    Cuda(#[from] GpuError),
    /// The Vulkan loader rejected the open.
    #[error(transparent)]
    Vulkan(#[from] VkError),
}

/// One opened device, typed by its backend family.
pub enum OpenedDevice {
    /// A CUDA device with its retained primary context.
    Cuda(Device),
    /// A Vulkan logical device with its compute queue.
    Vulkan(VulkanDevice),
}

impl OpenedDevice {
    /// Family of the opened backend.
    pub fn family(&self) -> Family {
        match self {
            Self::Cuda(_) => Family::Cuda,
            Self::Vulkan(_) => Family::Vulkan,
        }
    }

    /// Device name as reported by the backend.
    pub fn name(&self) -> &str {
        match self {
            Self::Cuda(device) => device.info().name(),
            Self::Vulkan(device) => device.name(),
        }
    }
}

impl std::fmt::Debug for OpenedDevice {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OpenedDevice")
            .field("family", &self.family())
            .field("name", &self.name())
            .finish()
    }
}

/// Every device the host exposes, across all supported families.
pub struct DeviceSet {
    registry: DeviceRegistry,
    /// Family-local ids in registration order, aligned with the dense ids.
    origins: Vec<(Family, DeviceId)>,
    cuda: Option<Gpu>,
    vulkan: Option<Vulkan>,
}

impl DeviceSet {
    /// Probes every family and registers the visible devices.
    ///
    /// Families without a usable runtime are skipped; a host without any GPU
    /// yields an empty set. CUDA devices register first, then Vulkan devices.
    ///
    /// # Errors
    ///
    /// Returns [`DiscoverError`] when a present family's runtime fails to
    /// enumerate its devices.
    pub fn discover() -> Result<Self, DiscoverError> {
        let mut registry = DeviceRegistry::new();
        let mut origins = Vec::new();

        let cuda = match Gpu::load() {
            Ok(gpu) => Some(gpu),
            Err(LoadError::LibraryNotFound { .. }) => None,
            Err(LoadError::Init(error)) if error.code() == CUDA_NO_DEVICE => None,
            Err(error) => return Err(GpuError::from(error).into()),
        };
        if let Some(gpu) = &cuda {
            for info in gpu.devices().map_err(GpuError::from)? {
                register(&mut registry, &mut origins, &info);
            }
        }

        let vulkan = match Vulkan::load() {
            Ok(vulkan) => Some(vulkan),
            Err(VkError::Load(VkLoadError::LibraryNotFound { .. } | VkLoadError::NoDriver)) => None,
            Err(error) => return Err(error.into()),
        };
        let vulkan = match vulkan {
            Some(vulkan) => {
                let infos = vulkan.devices()?;
                for info in &infos {
                    register(&mut registry, &mut origins, info);
                }
                (!infos.is_empty()).then_some(vulkan)
            }
            None => None,
        };

        Ok(Self {
            registry,
            origins,
            cuda,
            vulkan,
        })
    }

    /// Registered devices in discovery order.
    pub fn devices(&self) -> &[DeviceInfo] {
        self.registry.devices()
    }

    /// Whether no family reported a device.
    pub fn is_empty(&self) -> bool {
        self.registry.devices().is_empty()
    }

    /// Description of one registered device.
    pub fn info(&self, id: DeviceId) -> Option<&DeviceInfo> {
        self.registry
            .devices()
            .iter()
            .find(|device| device.id() == id)
    }

    /// First registered device satisfying `requirement`.
    ///
    /// # Errors
    ///
    /// Returns [`NoSuitableDevice`] when no registered device satisfies it.
    pub fn select(&self, requirement: &RequirementSet) -> Result<DeviceId, NoSuitableDevice> {
        self.registry.select(requirement).map(DeviceInfo::id)
    }

    /// First registered device of `family`, never a device of another family.
    ///
    /// # Errors
    ///
    /// Returns [`NoSuitableDevice`] naming `family` when the family has no
    /// registered device.
    pub fn require_family(&self, family: Family) -> Result<DeviceId, NoSuitableDevice> {
        self.registry.require_family(family).map(DeviceInfo::id)
    }

    /// Opens a registered device through its owning loader.
    ///
    /// # Errors
    ///
    /// Returns [`OpenError::Unknown`] for identifiers this set did not
    /// assign, and the backend error when opening the device fails.
    pub fn open(&self, id: DeviceId) -> Result<OpenedDevice, OpenError> {
        let (family, local) = *self
            .origins
            .get(id.0 as usize)
            .ok_or(OpenError::Unknown(id.0))?;
        match family {
            Family::Cuda => {
                let gpu = self.cuda.as_ref().ok_or(OpenError::Unknown(id.0))?;
                Ok(OpenedDevice::Cuda(gpu.open(local)?))
            }
            Family::Vulkan => {
                let vulkan = self.vulkan.as_ref().ok_or(OpenError::Unknown(id.0))?;
                Ok(OpenedDevice::Vulkan(vulkan.open(local)?))
            }
            Family::Rocm | Family::Metal => Err(OpenError::Unknown(id.0)),
        }
    }
}

/// Re-registers one family-local device under the next dense id.
fn register(
    registry: &mut DeviceRegistry,
    origins: &mut Vec<(Family, DeviceId)>,
    info: &DeviceInfo,
) {
    let id = DeviceId(u32::try_from(origins.len()).expect("device count fits in `u32`"));
    registry.register(DeviceInfo::new(
        id,
        info.family(),
        info.name().to_owned(),
        info.capabilities().clone(),
    ));
    origins.push((info.family(), info.id()));
}
