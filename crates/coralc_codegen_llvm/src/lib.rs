//! LLVM AOT backend for Coral (compiler design §11.4).
//!
//! The backend consumes MonoMIR instances and compiles each one into an LLVM
//! function inside a single module, runs the `default<O2>` pipeline and hands
//! the target machine's object file back to the driver. It mirrors the
//! Cranelift backend operation for operation so the dual-backend differential
//! tests compare two independent lowerings of the same MonoMIR (design §11.2).
//!
//! # Build modes
//!
//! The real lowering lives behind this crate's `llvm` feature, which enables
//! the `llvm-sys` dependency. Without the feature — the default, because most
//! hosts have no LLVM 21.1 installation — the crate compiles a stub whose
//! backend reports the missing feature; `cargo check --workspace` therefore
//! succeeds on every host.
//!
//! # Coverage
//!
//! The current slice covers scalar callables — integers, floats, `bool`,
//! `char` and pointers — with straight-line code, `goto`/`switch` control
//! flow, direct calls and returns. Aggregates, address-taken places, drop
//! glue, `async` suspension points and tensor operations report
//! [`CodegenError`]; they land in the slices that add runtime support.
//!
//! # Linking strategy
//!
//! `llvm-sys` links the LLVM libraries **statically by default** (its
//! `prefer-static` feature): the compiler binary carries LLVM, and nothing
//! needs LLVM shared libraries at run time. The objects this backend emits
//! never depend on LLVM at all — they are plain COFF/ELF/Mach-O files like the
//! Cranelift backend's, which is what makes mixed-backend linking possible.
//! Pointing the build at an LLVM 21 installation happens through the
//! `LLVM_SYS_211_PREFIX` environment variable (or an `llvm-config` on `PATH`).
//!
//! # Debug information
//!
//! Every compilation carries the debug-information basis: one compile unit,
//! one placeholder file and one subprogram per emitted function. Statement
//! line tables follow in a later slice once MIR statements keep source spans.

// Driving the LLVM C API means raw-pointer calls; every wrapper in this crate
// confines them to a safe signature, so the workspace-wide denial is lifted
// here alone.
#![allow(unsafe_code)]

#[cfg(feature = "llvm")]
mod constant;
#[cfg(feature = "llvm")]
mod debug;
#[cfg(feature = "llvm")]
mod llvm;
#[cfg(feature = "llvm")]
mod lower;

use coralc_codegen::{Backend, CodegenError, MonoOutput, ObjectImage, Target};

pub use coralc_codegen::symbols::mangle;

/// Returns the target triple LLVM reports for the machine this compiler runs
/// on, mapped through the shared target table.
///
/// # Errors
///
/// Returns [`CodegenError::UnsupportedTarget`] when LLVM reports a triple the
/// shared table does not know.
#[cfg(feature = "llvm")]
pub fn host_target() -> Result<Target, CodegenError> {
    Target::new(llvm::default_triple()?)
}

/// Reports the missing feature in builds without the `llvm` feature.
///
/// # Errors
///
/// Always returns [`CodegenError::Backend`].
#[cfg(not(feature = "llvm"))]
pub fn host_target() -> Result<Target, CodegenError> {
    Err(missing_feature())
}

/// LLVM AOT backend.
pub struct LlvmBackend;

#[cfg(feature = "llvm")]
impl LlvmBackend {
    /// Creates a backend for a target.
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError::UnsupportedTarget`] when the LLVM build has no
    /// backend for the triple, and [`CodegenError::Backend`] for machine
    /// setup failures.
    pub fn new(target: &Target) -> Result<Self, CodegenError> {
        llvm::validate_triple(&target.triple)?;
        Ok(Self)
    }
}

#[cfg(not(feature = "llvm"))]
impl LlvmBackend {
    /// Reports the missing feature in builds without the `llvm` feature.
    ///
    /// # Errors
    ///
    /// Always returns [`CodegenError::Backend`].
    pub fn new(_target: &Target) -> Result<Self, CodegenError> {
        Err(missing_feature())
    }
}

impl Backend for LlvmBackend {
    fn name(&self) -> &'static str {
        "llvm"
    }

    fn compile(
        &mut self,
        output: &MonoOutput,
        target: &Target,
    ) -> Result<ObjectImage, CodegenError> {
        let all = (0..output.instances.len()).collect::<Vec<_>>();
        compile(output, target, &all)
    }

    fn compile_selected(
        &mut self,
        output: &MonoOutput,
        target: &Target,
        selection: &[usize],
    ) -> Result<ObjectImage, CodegenError> {
        compile(output, target, selection)
    }
}

/// Lowers MonoMIR through the real backend.
#[cfg(feature = "llvm")]
fn compile(
    output: &MonoOutput,
    target: &Target,
    selection: &[usize],
) -> Result<ObjectImage, CodegenError> {
    lower::compile(output, target, selection)
}

/// Reports the missing feature in builds without the `llvm` feature.
#[cfg(not(feature = "llvm"))]
fn compile(
    _output: &MonoOutput,
    _target: &Target,
    _selection: &[usize],
) -> Result<ObjectImage, CodegenError> {
    Err(missing_feature())
}

/// Error reported by builds that do not carry the `llvm` feature.
#[cfg(not(feature = "llvm"))]
fn missing_feature() -> CodegenError {
    CodegenError::Backend {
        backend: "llvm",
        instance: "<backend>".to_owned(),
        detail: "this build of `coralc_codegen_llvm` was compiled without the `llvm` feature"
            .to_owned(),
    }
}

#[cfg(all(test, not(feature = "llvm")))]
mod tests {
    use super::{LlvmBackend, Target};

    #[test]
    fn stub_reports_the_missing_feature() {
        let target = Target::new("x86_64-unknown-linux-gnu").expect("known triple");
        let error = LlvmBackend::new(&target)
            .err()
            .expect("the stub must reject targets");
        assert!(
            error.to_string().contains("`llvm` feature"),
            "unexpected error: {error}"
        );
    }
}
