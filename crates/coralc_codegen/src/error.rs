//! Code generation failures.
//!
//! Unsupported input is an internal compiler error rather than a user-facing
//! language diagnostic: design constraint C11 keeps user-visible codes at
//! `E-TY-*`/`E-TAG-*`, so the driver renders these errors as ICE.

use thiserror::Error;

/// Failure of a backend or of the shared layout and ABI mapping.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum CodegenError {
    /// Target triple is outside the supported architecture set.
    #[error("unsupported target triple `{triple}`")]
    UnsupportedTarget {
        /// Triple as written by the user or reported by the host.
        triple: String,
    },
    /// Type has no layout in the current backend slice.
    #[error("unsupported type in code generation: {ty}")]
    UnsupportedType {
        /// Debug rendering of the rejected type.
        ty: String,
    },
    /// MIR shape has no lowering in the current backend slice.
    #[error("unsupported MIR in `{instance}`: {detail}")]
    UnsupportedMir {
        /// Instance symbol the failure occurred in.
        instance: String,
        /// Shape that cannot be lowered yet.
        detail: String,
    },
    /// Constant text does not parse as the type it is used at.
    #[error("invalid constant `{text}` for {ty} in `{instance}`")]
    InvalidConstant {
        /// Instance symbol the failure occurred in.
        instance: String,
        /// Constant as rendered by MIR.
        text: String,
        /// Debug rendering of the expected type.
        ty: String,
    },
    /// Backend reported a failure while compiling one instance.
    #[error("backend `{backend}` failed on `{instance}`: {detail}")]
    Backend {
        /// Backend identifier from [`Backend::name`](crate::Backend::name).
        backend: &'static str,
        /// Instance symbol the failure occurred in.
        instance: String,
        /// Backend message.
        detail: String,
    },
}

/// Builds the unsupported-MIR error for `instance`.
pub fn unsupported_mir(instance: &str, detail: impl Into<String>) -> CodegenError {
    CodegenError::UnsupportedMir {
        instance: instance.to_owned(),
        detail: detail.into(),
    }
}

/// Builds the unsupported-type error for `ty`.
pub fn unsupported_type(ty: &coralc_typeck::Ty) -> CodegenError {
    CodegenError::UnsupportedType {
        ty: format!("{ty:?}"),
    }
}
