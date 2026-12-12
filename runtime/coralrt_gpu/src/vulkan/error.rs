//! Errors of the Vulkan discovery and compute path.

use std::fmt;

/// Failure to load or resolve the Vulkan loader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VkLoadError {
    /// The dynamic loader could not be opened under any known name.
    LibraryNotFound {
        /// Candidate library names that were probed.
        tried: &'static str,
    },
    /// The loader was found but no driver (ICD) backs it.
    ///
    /// A loader installation without a registered ICD rejects every instance
    /// at the Vulkan 1.0 floor with `VK_ERROR_INCOMPATIBLE_DRIVER`, so the
    /// host has no usable Vulkan implementation.
    NoDriver,
    /// The loader was found but an entry point is missing.
    MissingSymbol {
        /// Name of the entry point.
        name: &'static str,
    },
}

impl fmt::Display for VkLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LibraryNotFound { tried } => {
                write!(f, "no Vulkan loader found (tried {tried})")
            }
            Self::NoDriver => {
                write!(
                    f,
                    "the Vulkan loader is installed but no driver (ICD) is registered"
                )
            }
            Self::MissingSymbol { name } => {
                write!(f, "the Vulkan loader does not export `{name}`")
            }
        }
    }
}

impl std::error::Error for VkLoadError {}

/// A non-success `VkResult` with its symbolic spelling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VkStatus {
    /// Raw result code.
    pub code: i32,
    /// Symbolic name of the code (`VK_ERROR_DEVICE_LOST`, …).
    pub name: &'static str,
}

impl VkStatus {
    /// Classifies a result code; `code` must not be [`crate::vulkan::sys`]'s
    /// success value (the caller checks that first).
    pub(crate) fn new(code: i32) -> Self {
        let name = match code {
            1 => "VK_NOT_READY",
            2 => "VK_TIMEOUT",
            3 => "VK_EVENT_SET",
            4 => "VK_EVENT_RESET",
            5 => "VK_INCOMPLETE",
            -1 => "VK_ERROR_OUT_OF_HOST_MEMORY",
            -2 => "VK_ERROR_OUT_OF_DEVICE_MEMORY",
            -3 => "VK_ERROR_INITIALIZATION_FAILED",
            -4 => "VK_ERROR_DEVICE_LOST",
            -5 => "VK_ERROR_MEMORY_MAP_FAILED",
            -6 => "VK_ERROR_LAYER_NOT_PRESENT",
            -7 => "VK_ERROR_EXTENSION_NOT_PRESENT",
            -8 => "VK_ERROR_FEATURE_NOT_PRESENT",
            -9 => "VK_ERROR_INCOMPATIBLE_DRIVER",
            -10 => "VK_ERROR_TOO_MANY_OBJECTS",
            -11 => "VK_ERROR_FORMAT_NOT_SUPPORTED",
            -12 => "VK_ERROR_FRAGMENTED_POOL",
            -13 => "VK_ERROR_UNKNOWN",
            -1_000_069_000 => "VK_ERROR_OUT_OF_POOL_MEMORY",
            -1_000_072_003 => "VK_ERROR_INVALID_EXTERNAL_HANDLE",
            _ => "VK_UNKNOWN_RESULT",
        };
        Self { code, name }
    }
}

impl fmt::Display for VkStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.name, self.code)
    }
}

/// Errors of the Vulkan runtime path.
#[derive(Debug)]
pub enum VkError {
    /// The loader or one of its entry points is unavailable.
    Load(VkLoadError),
    /// A Vulkan call returned a failure code.
    Status(VkStatus),
    /// A host transfer exceeds the destination buffer.
    BufferOverrun {
        /// Bytes requested by the caller.
        requested: usize,
        /// Capacity of the buffer.
        available: usize,
    },
    /// The caller passed an argument Vulkan cannot consume.
    Invalid {
        /// What is wrong.
        detail: String,
    },
    /// The device does not provide an optional extension the call needs.
    Unsupported {
        /// Extension or feature name.
        feature: &'static str,
    },
}

impl fmt::Display for VkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load(error) => error.fmt(f),
            Self::Status(status) => write!(f, "Vulkan call failed: {status}"),
            Self::BufferOverrun {
                requested,
                available,
            } => write!(
                f,
                "transfer of {requested} bytes exceeds the {available}-byte buffer"
            ),
            Self::Invalid { detail } => write!(f, "invalid Vulkan argument: {detail}"),
            Self::Unsupported { feature } => {
                write!(f, "the Vulkan device does not support `{feature}`")
            }
        }
    }
}

impl std::error::Error for VkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Load(error) => Some(error),
            _ => None,
        }
    }
}

impl From<VkLoadError> for VkError {
    fn from(error: VkLoadError) -> Self {
        Self::Load(error)
    }
}

impl From<VkStatus> for VkError {
    fn from(status: VkStatus) -> Self {
        Self::Status(status)
    }
}

/// Checks a `VkResult`, turning a failure into [`VkError::Status`].
pub(crate) fn check(result: i32) -> Result<(), VkError> {
    if result == crate::vulkan::sys::VK_SUCCESS {
        Ok(())
    } else {
        Err(VkStatus::new(result).into())
    }
}
