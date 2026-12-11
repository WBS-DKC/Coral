//! Instruction set construction and host target detection.

use coralc_codegen::{CodegenError, Target};
use cranelift_codegen::isa::{self, CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};

/// Detects the host target through `cranelift-native`.
///
/// # Errors
///
/// Returns [`CodegenError::UnsupportedTarget`] when the host cannot be
/// described or its triple is outside the shared target table.
pub fn host_target() -> Result<Target, CodegenError> {
    let builder =
        cranelift_native::builder().map_err(|message| CodegenError::UnsupportedTarget {
            triple: message.to_owned(),
        })?;
    Target::new(builder.triple().to_string())
}

/// Builds the Cranelift instruction set for a target.
///
/// ELF and Mach-O objects are position independent, matching the LLVM
/// backend, so the default PIE link of `cc` needs no text relocations
/// (compiler design §11.8). COFF keeps the static layout the MSVC linker
/// expects.
pub(crate) fn isa_for(target: &Target) -> Result<OwnedTargetIsa, CodegenError> {
    let triple = triple_of(target)?;
    let mut flag_builder = settings::builder();
    if matches!(
        triple.binary_format,
        target_lexicon::BinaryFormat::Elf | target_lexicon::BinaryFormat::Macho
    ) {
        let _ = flag_builder.set("is_pic", "true");
    }
    let flags = settings::Flags::new(flag_builder);
    let builder = isa::lookup(triple).map_err(|error| CodegenError::UnsupportedTarget {
        triple: format!("{}: {error}", target.triple),
    })?;
    builder
        .finish(flags)
        .map_err(|error| CodegenError::UnsupportedTarget {
            triple: format!("{}: {error}", target.triple),
        })
}

/// Builds the Cranelift instruction set of the host for the JIT path.
///
/// The JIT always targets the machine it runs on (§12.3); the tier only
/// changes optimization flags.
///
/// # Errors
///
/// Returns [`CodegenError::UnsupportedTarget`] when `cranelift-native` cannot
/// describe the host.
pub(crate) fn host_isa(flags: &settings::Flags) -> Result<OwnedTargetIsa, CodegenError> {
    let builder =
        cranelift_native::builder().map_err(|message| CodegenError::UnsupportedTarget {
            triple: message.to_owned(),
        })?;
    builder
        .finish(flags.clone())
        .map_err(|error| CodegenError::UnsupportedTarget {
            triple: format!("host: {error}"),
        })
}

/// Calling convention Cranelift uses for a target.
pub(crate) fn call_conv(target: &Target) -> Result<CallConv, CodegenError> {
    Ok(CallConv::triple_default(&triple_of(target)?))
}

fn triple_of(target: &Target) -> Result<target_lexicon::Triple, CodegenError> {
    target
        .triple
        .parse()
        .map_err(|_| CodegenError::UnsupportedTarget {
            triple: target.triple.clone(),
        })
}
