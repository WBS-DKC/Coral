//! Cranelift AOT backend for Coral (compiler design §11.4).
//!
//! The backend consumes MonoMIR instances, lowers each one to Cranelift IR and
//! emits a single object file per compilation with `cranelift-object`. Emission
//! is deterministic: instances are compiled in [`MonoOutput::instances`] order
//! and the symbol table follows the same order, so identical input yields byte
//! identical output (design §11.2).
//!
//! The current slice covers scalar callables — integers, floats, `bool`,
//! `char` and pointers — with straight-line code, `goto`/`switch` control flow,
//! direct calls and returns. Aggregates, address-taken places, drop glue,
//! `async` suspension points and tensor operations report
//! [`CodegenError`]; they land in the slices that
//! add runtime support.

mod constant;
mod isa;
mod jit;
mod lower;

use coralc_codegen::{Backend, CodegenError, MonoOutput, ObjectImage, Target};
use cranelift_codegen::isa::OwnedTargetIsa;

pub use coralc_codegen::symbols::{mangle, trampoline_alias};
pub use isa::host_target;
pub use jit::{
    HostSymbol, JitOptions, JitProgram, JitTier, compile_jit, compile_object_jit,
    compile_object_jit_selected,
};

/// Compiles a hybrid executable image (design §12.5): AOT instances plus one
/// stub per JIT instance, with the JIT image payload embedded for
/// `coralrt_jit::boot::coral_jit_boot` to bind at startup.
///
/// `jit_selection` holds the indices of the `#[jit]`/`#[hot_reload]`
/// instances in `output`; every other instance is compiled AOT.
///
/// # Errors
///
/// Returns [`CodegenError`] for the first instance that cannot be lowered or
/// when the object writer fails.
pub fn compile_hybrid(
    output: &MonoOutput,
    target: &Target,
    jit_selection: &[usize],
    payload: &[u8],
) -> Result<ObjectImage, CodegenError> {
    let isa = isa::isa_for(target)?;
    let aot_selection: Vec<usize> = (0..output.instances.len())
        .filter(|index| !jit_selection.contains(index))
        .collect();
    lower::compile_hybrid(
        isa,
        output,
        target,
        &aot_selection,
        jit_selection,
        payload,
        lower::LowerOptions::default(),
    )
}

/// Version of the Cranelift crates this backend links against. Part of the
/// JIT cache key (compiler design §12.7); keep in sync with `Cargo.toml`.
pub const CRANELIFT_VERSION: &str = "0.121.0";

/// Cranelift AOT backend.
pub struct CraneliftBackend {
    isa: OwnedTargetIsa,
}

impl CraneliftBackend {
    /// Creates a backend for a target.
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError::UnsupportedTarget`] when Cranelift has no
    /// instruction set for the triple.
    pub fn new(target: &Target) -> Result<Self, CodegenError> {
        Ok(Self {
            isa: isa::isa_for(target)?,
        })
    }
}

impl Backend for CraneliftBackend {
    fn name(&self) -> &'static str {
        "cranelift"
    }

    fn compile(
        &mut self,
        output: &MonoOutput,
        target: &Target,
    ) -> Result<ObjectImage, CodegenError> {
        lower::compile(self.isa.clone(), output, target)
    }

    fn compile_selected(
        &mut self,
        output: &MonoOutput,
        target: &Target,
        selection: &[usize],
    ) -> Result<ObjectImage, CodegenError> {
        lower::compile_selected(
            self.isa.clone(),
            output,
            target,
            selection,
            lower::LowerOptions::default(),
        )
    }
}
