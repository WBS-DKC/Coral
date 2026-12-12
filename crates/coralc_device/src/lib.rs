//! Logical devices, capability requirements and deterministic device matching.
//!
//! Backend families are deployment details: portable Coral source never names
//! them, it asks for capabilities (design §10.5). This crate is the shared
//! vocabulary used by type checking, code generation and the GPU runtime to
//! describe what a kernel needs and to pick a device that satisfies all of it.
//! When nothing matches, selection reports [`NoSuitableDevice`] instead of
//! silently falling back to a weaker device.

use std::collections::BTreeSet;
use std::fmt;

/// Deployment backend family of a logical device.
///
/// The family is an implementation detail: portable source observes it only
/// through the explicit family-selection API (`gpu::require_family`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Family {
    /// CUDA family (PTX images).
    Cuda,
    /// ROCm family (AMDGPU images).
    Rocm,
    /// Vulkan family (SPIR-V images).
    Vulkan,
    /// Metal family (AIR images, macOS hosts only).
    Metal,
}

impl Family {
    /// Stable lowercase name used in diagnostics and deployment configuration.
    pub const fn name(self) -> &'static str {
        match self {
            Family::Cuda => "cuda",
            Family::Rocm => "rocm",
            Family::Vulkan => "vulkan",
            Family::Metal => "metal",
        }
    }

    /// Whether the family's capability table declares device-side inline
    /// assembly and a dialect for it (design §10.6): the CUDA family
    /// interprets `asm!` as PTX and the ROCm family as AMDGPU assembly; the
    /// remaining families declare no dialect, so `asm!` is a compile error
    /// there instead of being silently ignored.
    pub const fn declares_inline_asm(self) -> bool {
        matches!(self, Family::Cuda | Family::Rocm)
    }
}

impl fmt::Display for Family {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// A portable boolean capability shared by every backend family.
///
/// Numeric limits (workgroup size, shared memory) live in
/// [`DeviceCapabilities`]; everything here is a contract that device code may
/// rely on portably.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    /// Host and device share one address space.
    UnifiedMemory,
    /// Workgroup-shared memory (`&gpu::Shared<T>`).
    WorkgroupSharedMemory,
    /// Constant memory (`&gpu::Constant<T>`).
    ConstantMemory,
    /// 64-bit floating point.
    Float64,
    /// IEEE 754 binary16.
    Float16,
    /// bfloat16.
    BFloat16,
    /// 8-bit floating point formats.
    Float8,
    /// 4-bit floating point formats.
    Float4,
    /// Matrix multiply units (tensor cores and equivalents).
    MatrixMultiply,
    /// Atomics in device memory.
    Atomics,
    /// Asynchronous copies within a stream.
    AsyncCopy,
    /// Buffers can be exported to and imported from another family.
    ExternalMemory,
    /// Events can be exported as external signals for cross-family waits.
    ExternalEvents,
    /// Device-side inline assembly (`asm!`) in the family dialect.
    InlineAsm,
    /// Device-side kernel launches (reserved; not part of v1).
    DynamicParallelism,
}

impl Capability {
    /// Stable lowercase name used in diagnostics.
    pub const fn name(self) -> &'static str {
        match self {
            Capability::UnifiedMemory => "unified_memory",
            Capability::WorkgroupSharedMemory => "workgroup_shared_memory",
            Capability::ConstantMemory => "constant_memory",
            Capability::Float64 => "float64",
            Capability::Float16 => "float16",
            Capability::BFloat16 => "bfloat16",
            Capability::Float8 => "float8",
            Capability::Float4 => "float4",
            Capability::MatrixMultiply => "matrix_multiply",
            Capability::Atomics => "atomics",
            Capability::AsyncCopy => "async_copy",
            Capability::ExternalMemory => "external_memory",
            Capability::ExternalEvents => "external_events",
            Capability::InlineAsm => "inline_asm",
            Capability::DynamicParallelism => "dynamic_parallelism",
        }
    }
}

/// Boolean capabilities and numeric limits reported by one logical device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceCapabilities {
    capabilities: BTreeSet<Capability>,
    max_workgroup: [u32; 3],
    max_grid: [u32; 3],
    shared_memory_bytes: u32,
}

impl DeviceCapabilities {
    /// Creates an empty capability set with the given launch limits.
    pub fn new(max_workgroup: [u32; 3], max_grid: [u32; 3], shared_memory_bytes: u32) -> Self {
        Self {
            capabilities: BTreeSet::new(),
            max_workgroup,
            max_grid,
            shared_memory_bytes,
        }
    }

    /// Adds one capability.
    #[must_use]
    pub fn with(mut self, capability: Capability) -> Self {
        self.capabilities.insert(capability);
        self
    }

    /// Reports whether the device provides `capability`.
    pub fn contains(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }

    /// Iterates over the reported capabilities in deterministic order.
    pub fn iter(&self) -> impl Iterator<Item = Capability> + '_ {
        self.capabilities.iter().copied()
    }

    /// Maximum workgroup dimensions.
    pub fn max_workgroup(&self) -> [u32; 3] {
        self.max_workgroup
    }

    /// Maximum grid dimensions.
    pub fn max_grid(&self) -> [u32; 3] {
        self.max_grid
    }

    /// Workgroup-shared memory in bytes.
    pub fn shared_memory_bytes(&self) -> u32 {
        self.shared_memory_bytes
    }
}

/// Capabilities and launch limits required by one kernel instance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RequirementSet {
    capabilities: BTreeSet<Capability>,
    workgroup: Option<[u32; 3]>,
    grid: Option<[u32; 3]>,
}

impl RequirementSet {
    /// Creates an empty requirement set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Requires one capability.
    pub fn require(&mut self, capability: Capability) {
        self.capabilities.insert(capability);
    }

    /// Records the statically known workgroup dimensions.
    pub fn set_workgroup(&mut self, dimensions: [u32; 3]) {
        self.workgroup = Some(dimensions);
    }

    /// Records the statically known grid dimensions.
    pub fn set_grid(&mut self, dimensions: [u32; 3]) {
        self.grid = Some(dimensions);
    }

    /// Iterates over the required capabilities in deterministic order.
    pub fn capabilities(&self) -> impl Iterator<Item = Capability> + '_ {
        self.capabilities.iter().copied()
    }

    /// Statically known workgroup dimensions, if any.
    pub fn workgroup(&self) -> Option<[u32; 3]> {
        self.workgroup
    }

    /// Statically known grid dimensions, if any.
    pub fn grid(&self) -> Option<[u32; 3]> {
        self.grid
    }

    /// Reports whether `device` satisfies every capability and every recorded
    /// launch limit. Dynamic launch dimensions are checked at launch time
    /// instead of here.
    pub fn is_satisfied_by(&self, device: &DeviceInfo) -> bool {
        let capabilities = device.capabilities();
        if !self
            .capabilities
            .iter()
            .all(|capability| capabilities.contains(*capability))
        {
            return false;
        }
        if let Some(workgroup) = self.workgroup
            && !fits(workgroup, capabilities.max_workgroup())
        {
            return false;
        }
        if let Some(grid) = self.grid
            && !fits(grid, capabilities.max_grid())
        {
            return false;
        }
        true
    }
}

fn fits(dimensions: [u32; 3], maximum: [u32; 3]) -> bool {
    dimensions
        .iter()
        .zip(maximum)
        .all(|(requested, available)| *requested <= available)
}

/// Stable identifier assigned by the registry at discovery time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceId(pub u32);

/// One logical device: identifier, deployment family, name and capabilities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    id: DeviceId,
    family: Family,
    name: String,
    capabilities: DeviceCapabilities,
}

impl DeviceInfo {
    /// Creates a device description. Discovery assigns the identifiers.
    pub fn new(
        id: DeviceId,
        family: Family,
        name: impl Into<String>,
        capabilities: DeviceCapabilities,
    ) -> Self {
        Self {
            id,
            family,
            name: name.into(),
            capabilities,
        }
    }

    /// Identifier used to refer to the device inside the runtime.
    pub fn id(&self) -> DeviceId {
        self.id
    }

    /// Deployment family of the device.
    pub fn family(&self) -> Family {
        self.family
    }

    /// Human-readable device name reported by the backend runtime.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Capabilities reported by the device.
    pub fn capabilities(&self) -> &DeviceCapabilities {
        &self.capabilities
    }
}

/// No registered device satisfies a requirement set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoSuitableDevice {
    requirement: RequirementSet,
    family: Option<Family>,
}

impl NoSuitableDevice {
    /// Creates the error for a requirement set that no device satisfied.
    ///
    /// Runtimes construct this when a launch configuration exceeds the
    /// selected device's limits, mirroring discovery-time selection failures.
    pub fn new(requirement: RequirementSet, family: Option<Family>) -> Self {
        Self {
            requirement,
            family,
        }
    }

    /// The requirements that could not be satisfied.
    pub fn requirement(&self) -> &RequirementSet {
        &self.requirement
    }

    /// The explicitly requested family, if the selection was family-bound.
    pub fn family(&self) -> Option<Family> {
        self.family
    }
}

impl fmt::Display for NoSuitableDevice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.family {
            Some(family) => write!(
                formatter,
                "no {family} device satisfies the kernel requirements"
            ),
            None => formatter.write_str("no device satisfies the kernel requirements"),
        }
    }
}

impl std::error::Error for NoSuitableDevice {}

/// Deterministic device registry.
///
/// Selection scans devices in registration order and returns the first match,
/// so discovery must register devices in a stable order. Explicit family
/// selection never falls back to another family.
#[derive(Clone, Debug, Default)]
pub struct DeviceRegistry {
    devices: Vec<DeviceInfo>,
}

impl DeviceRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers one discovered device.
    ///
    /// # Panics
    ///
    /// Panics when `device` reuses an identifier already present in the
    /// registry; identifiers are assigned by the caller and must be unique.
    pub fn register(&mut self, device: DeviceInfo) {
        assert!(
            self.devices.iter().all(|known| known.id() != device.id()),
            "device identifier {} is already registered",
            device.id().0
        );
        self.devices.push(device);
    }

    /// All registered devices in registration order.
    pub fn devices(&self) -> &[DeviceInfo] {
        &self.devices
    }

    /// Returns the first registered device that satisfies `requirement`.
    pub fn select(&self, requirement: &RequirementSet) -> Result<&DeviceInfo, NoSuitableDevice> {
        self.devices
            .iter()
            .find(|device| requirement.is_satisfied_by(device))
            .ok_or_else(|| NoSuitableDevice {
                requirement: requirement.clone(),
                family: None,
            })
    }

    /// Returns the first registered device of `family`, without falling back
    /// to any other family.
    pub fn require_family(&self, family: Family) -> Result<&DeviceInfo, NoSuitableDevice> {
        self.select_in_family(family, &RequirementSet::new())
    }

    /// Returns the first registered device of `family` that satisfies
    /// `requirement`, without falling back to any other family.
    pub fn select_in_family(
        &self,
        family: Family,
        requirement: &RequirementSet,
    ) -> Result<&DeviceInfo, NoSuitableDevice> {
        self.devices
            .iter()
            .filter(|device| device.family() == family)
            .find(|device| requirement.is_satisfied_by(device))
            .ok_or_else(|| NoSuitableDevice {
                requirement: requirement.clone(),
                family: Some(family),
            })
    }
}
