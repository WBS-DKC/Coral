//! Materialization of MonoMIR constant text as LLVM constants.
//!
//! Text decoding lives in [`coralc_codegen::literals`] so this backend accepts
//! exactly the same literals as the Cranelift backend (design §11.2); this
//! module only maps decoded values onto LLVM constant expressions.

use coralc_codegen::abi::{LayoutKind, ScalarKind, layout_of};
use coralc_codegen::literals::{
    char_code, fits_signed, fits_unsigned, invalid_constant, parse_float, parse_int, parse_uint,
};
use coralc_codegen::{CodegenError, Target};
use coralc_typeck::Ty;
use llvm_sys::prelude::LLVMValueRef;

use crate::llvm::Emitter;
use crate::lower::llvm_type;

pub(crate) use coralc_codegen::literals::string_bytes;

/// Materializes one MIR constant of the given type.
///
/// # Errors
///
/// Returns [`CodegenError::InvalidConstant`] when the text is not a literal of
/// `ty`, and [`CodegenError::UnsupportedType`] when `ty` has no scalar layout.
pub(crate) fn constant(
    emitter: &Emitter,
    text: &str,
    ty: &Ty,
    target: &Target,
    instance: &str,
) -> Result<LLVMValueRef, CodegenError> {
    let layout = layout_of(ty, target).map_err(|_| unsupported_type(ty))?;
    let Some(llvm) = llvm_type(emitter, &layout, instance)? else {
        return Err(unsupported_type(ty));
    };
    let invalid = || invalid_constant(instance, text, ty);
    match &layout.kind {
        LayoutKind::Scalar(ScalarKind::Bool) => {
            let flag = match text.trim() {
                "true" => 1,
                "false" => 0,
                _ => return Err(invalid()),
            };
            Ok(emitter.const_int(llvm, flag, false))
        }
        LayoutKind::Scalar(ScalarKind::Char) => {
            let code = char_code(text).ok_or_else(invalid)?;
            Ok(emitter.const_int(llvm, u64::from(code), false))
        }
        LayoutKind::Scalar(ScalarKind::Int { bits, signed }) => {
            let value = if *signed {
                let value = parse_int(text).ok_or_else(invalid)?;
                if !fits_signed(value, *bits) {
                    return Err(invalid());
                }
                value.cast_unsigned()
            } else {
                let value = parse_uint(text).ok_or_else(invalid)?;
                if !fits_unsigned(value, *bits) {
                    return Err(invalid());
                }
                value
            };
            Ok(emitter.const_int(llvm, value, *signed))
        }
        LayoutKind::Scalar(ScalarKind::Float { bits }) => {
            let value = parse_float(text).ok_or_else(invalid)?;
            if *bits == 32 {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "the literal is re-read as the narrower float type it was written with"
                )]
                let narrow = value as f32;
                Ok(emitter.const_real(llvm, f64::from(narrow)))
            } else {
                Ok(emitter.const_real(llvm, value))
            }
        }
        LayoutKind::Pointer => {
            let value = parse_uint(text).ok_or_else(invalid)?;
            emitter.const_pointer(value)
        }
        LayoutKind::Unit | LayoutKind::Record(_) => Err(unsupported_type(ty)),
    }
}

fn unsupported_type(ty: &Ty) -> CodegenError {
    CodegenError::UnsupportedType {
        ty: format!("{ty:?}"),
    }
}
