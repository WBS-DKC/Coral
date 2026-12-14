//! GPU device code generation for Coral (compiler design §10.5).
//!
//! Two device backends share the same input — the monomorphized MIR the CPU
//! backends consume — and select instances marked `#[kernel]` or `#[device]`
//! whose family restriction (if any) admits the requested family. Host
//! instances never enter a device module.
//!
//! * [`PtxBackend`] emits **PTX** for the CUDA family through LLVM's NVPTX
//!   backend (strategy A). Its real lowering lives behind this crate's
//!   `llvm` feature, which enables the `llvm-sys` dependency and requires an
//!   LLVM 21.1 build with the NVPTX target (`LLVM_SYS_211_PREFIX`).
//! * [`SpirvBackend`] emits **SPIR-V 1.6** binaries for the Vulkan family
//!   with a self-contained pure-Rust emitter; it is available in every
//!   build, including hosts without an LLVM toolchain.
//!
//! # Build modes
//!
//! Without the `llvm` feature the PTX backend reports the missing feature,
//! so `cargo check --workspace` succeeds on hosts without an LLVM toolchain.
//!
//! # Coverage
//!
//! Both backends cover scalar device code — integers, floats and `bool` —
//! with locals, arithmetic, comparisons, casts, direct calls and
//! `goto`/`switch` control flow. Execution-model builtins (`thread::*`
//! indices, barriers and fences) lower on both paths; the SPIR-V backend
//! additionally reads and writes device-slice elements. Aggregates, tensor
//! operations and shared memory report [`CodegenError`].

// Driving the LLVM C API means raw-pointer calls; every wrapper in this crate
// confines them to a safe signature, so the workspace-wide denial is lifted
// here alone (engineering spec §5.2 registers this crate).
#![allow(unsafe_code)]

#[cfg(feature = "llvm")]
mod llvm;
#[cfg(feature = "llvm")]
mod nvptx;
mod spirv;

use coralc_codegen::{CodegenError, unsupported_mir};
use coralc_device::Family;
use coralc_mono::{Instance, MonoOutput};
use coralc_typeck::{CheckOutput, DeviceKind};

pub use spirv::{SpirvBackend, SpirvOptions};

/// Format of an emitted device image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceFormat {
    /// PTX virtual assembly for the CUDA family.
    Ptx,
    /// SPIR-V binary for the Vulkan family.
    Spirv,
}

/// One emitted device image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceImage {
    /// Image format.
    pub format: DeviceFormat,
    /// Image bytes; UTF-8 PTX assembly for [`DeviceFormat::Ptx`].
    pub bytes: Vec<u8>,
    /// Mangled kernel entry symbols, in emission order.
    pub kernels: Vec<String>,
    /// Mangled device helper symbols, in emission order.
    pub device_functions: Vec<String>,
}

/// Options of the PTX backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PtxOptions {
    /// Virtual GPU architecture the PTX targets, for example `sm_80`.
    pub cpu: String,
}

impl Default for PtxOptions {
    fn default() -> Self {
        Self {
            cpu: "sm_80".to_owned(),
        }
    }
}

/// NVPTX device backend.
pub struct PtxBackend {
    options: PtxOptions,
}

impl PtxBackend {
    /// Creates a backend with the given options.
    #[must_use]
    pub fn new(options: PtxOptions) -> Self {
        Self { options }
    }

    /// Compiles the device instances of a monomorphized crate into one PTX
    /// image for the CUDA family (compiler design §10.5).
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError::Backend`] when the build lacks the `llvm`
    /// feature, when no kernel is present for the family, or when LLVM fails;
    /// and type/shape errors for instances outside the scalar slice.
    pub fn compile(
        &self,
        output: &MonoOutput,
        checked: &CheckOutput,
    ) -> Result<DeviceImage, CodegenError> {
        self.compile_for_family(output, checked, Family::Cuda)
    }

    /// Compiles the device instances admitted by `family`.
    ///
    /// Only PTX (the CUDA family) is implemented in this slice; other families
    /// report [`CodegenError::Backend`] until their backends land.
    ///
    /// # Errors
    ///
    /// See [`PtxBackend::compile`].
    pub fn compile_for_family(
        &self,
        output: &MonoOutput,
        checked: &CheckOutput,
        family: Family,
    ) -> Result<DeviceImage, CodegenError> {
        compiled(self, output, checked, family)
    }
}

/// Device instances admitted into one image, in emission order.
pub(crate) struct Selected<'a> {
    /// Kernels and device helpers together, preserving `MonoOutput` order.
    pub(crate) instances: Vec<&'a Instance>,
    /// Indices into [`Selected::instances`] that are kernel entry points.
    pub(crate) kernels: Vec<usize>,
}

/// Selects the device instances admitted by `family`.
pub(crate) fn select<'a>(
    output: &'a MonoOutput,
    checked: &CheckOutput,
    family: Family,
) -> Result<Selected<'a>, CodegenError> {
    let mut instances = Vec::new();
    let mut kernels = Vec::new();
    for instance in &output.instances {
        let Some(attr) = checked.device.get(&instance.key.signature) else {
            continue;
        };
        if attr.family.is_some_and(|restriction| restriction != family) {
            continue;
        }
        if attr.kind == DeviceKind::Kernel {
            kernels.push(instances.len());
        }
        instances.push(instance);
    }
    if kernels.is_empty() {
        return Err(CodegenError::Backend {
            backend: "nvptx",
            instance: "<module>".to_owned(),
            detail: format!(
                "no `#[kernel]` function admits the `{}` family",
                family.name()
            ),
        });
    }
    Ok(Selected { instances, kernels })
}

/// Parses and range-checks the axis immediate of a `thread::*` builtin.
pub(crate) fn parse_axis<'a>(
    parts: &mut impl Iterator<Item = &'a str>,
    intrinsic: &str,
    instance: &str,
) -> Result<usize, CodegenError> {
    parts
        .next()
        .and_then(|axis| axis.parse::<usize>().ok())
        .filter(|axis| *axis < 3)
        .ok_or_else(|| {
            unsupported_mir(
                instance,
                format!("intrinsic `{intrinsic}` has no valid axis"),
            )
        })
}

#[cfg(feature = "llvm")]
fn compiled(
    backend: &PtxBackend,
    output: &MonoOutput,
    checked: &CheckOutput,
    family: Family,
) -> Result<DeviceImage, CodegenError> {
    if family != Family::Cuda {
        return Err(CodegenError::Backend {
            backend: "nvptx",
            instance: "<module>".to_owned(),
            detail: format!(
                "the PTX backend emits the `cuda` family only, not `{}`",
                family.name()
            ),
        });
    }
    nvptx::compile(output, checked, &backend.options)
}

#[cfg(not(feature = "llvm"))]
fn compiled(
    backend: &PtxBackend,
    _output: &MonoOutput,
    _checked: &CheckOutput,
    _family: Family,
) -> Result<DeviceImage, CodegenError> {
    let _ = &backend.options;
    Err(CodegenError::Backend {
        backend: "nvptx",
        instance: "<module>".to_owned(),
        detail: "this build of `coralc_codegen_gpu` was compiled without the `llvm` feature"
            .to_owned(),
    })
}

#[cfg(all(test, not(feature = "llvm")))]
mod tests {
    use super::{DeviceFormat, MonoOutput, PtxBackend, PtxOptions};
    use coralc_typeck::CheckOutput;

    #[test]
    fn stub_reports_the_missing_feature() {
        let backend = PtxBackend::new(PtxOptions::default());
        let error = backend
            .compile(&MonoOutput::default(), &CheckOutput::default())
            .expect_err("the stub must reject compilation");
        assert!(
            error.to_string().contains("`llvm` feature"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn default_options_target_sm_80() {
        assert_eq!(PtxOptions::default().cpu, "sm_80");
        let _ = DeviceFormat::Ptx;
    }
}
