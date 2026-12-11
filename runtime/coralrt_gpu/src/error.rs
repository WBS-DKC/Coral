//! Driver loading and CUDA driver error types.

use std::fmt;

use coralc_device::NoSuitableDevice;

use crate::sys::CUresult;

/// Failure to load or initialize the CUDA driver library.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    /// No candidate library name resolved on this host.
    #[error("no CUDA driver library found (tried {tried})")]
    LibraryNotFound {
        /// Candidate library names in probe order.
        tried: &'static str,
    },
    /// The library is present but does not export a required entry point.
    #[error("the CUDA driver lacks the `{name}` entry point")]
    MissingSymbol {
        /// Name of the first missing entry point.
        name: &'static str,
    },
    /// The library loaded but `cuInit` failed.
    #[error("initializing the CUDA driver failed: {0}")]
    Init(CudaError),
}

/// One `CUresult` status returned by the CUDA driver.
///
/// The driver translates status codes into symbolic names and descriptions;
/// statuses it cannot describe fall back to a numeric spelling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CudaError {
    code: CUresult,
    name: String,
    description: String,
}

impl CudaError {
    pub(crate) fn new(code: CUresult, name: String, description: String) -> Self {
        Self {
            code,
            name,
            description,
        }
    }

    /// Raw driver status code.
    #[must_use]
    pub fn code(&self) -> CUresult {
        self.code
    }

    /// Symbolic driver name, for example `CUDA_ERROR_INVALID_VALUE`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Human-readable description reported by the driver.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }
}

impl fmt::Display for CudaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} (status {}): {}",
            self.name, self.code, self.description
        )
    }
}

impl std::error::Error for CudaError {}

/// Runtime failure of one GPU operation.
#[derive(Debug, thiserror::Error)]
pub enum GpuError {
    /// The driver library could not be loaded or initialized.
    #[error(transparent)]
    Load(#[from] LoadError),
    /// The driver rejected one call.
    #[error("{0}")]
    Driver(#[from] CudaError),
    /// A launch configuration exceeds the selected device's limits.
    #[error("{0}")]
    NoSuitable(#[from] NoSuitableDevice),
    /// A resource belongs to a different device than the operation target.
    #[error("expected a device-{expected} resource, found a device-{found} one")]
    DeviceMismatch {
        /// Device the operation runs on.
        expected: u32,
        /// Device the resource was created on.
        found: u32,
    },
    /// A host-side copy does not fit the buffer.
    #[error("copy of {requested} bytes exceeds the {available}-byte buffer")]
    BufferOverrun {
        /// Bytes the caller asked to transfer.
        requested: usize,
        /// Bytes the buffer holds.
        available: usize,
    },
}
