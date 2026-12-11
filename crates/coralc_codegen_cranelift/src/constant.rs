//! Materialization of MonoMIR constant text as Cranelift values.
//!
//! Text decoding lives in [`coralc_codegen::literals`] so every backend accepts
//! the same literals; this module only turns the decoded value into an
//! instruction of the right type.

use coralc_codegen::abi::{LayoutKind, ScalarKind, layout_of};
use coralc_codegen::literals::{
    char_code, fits_signed, fits_unsigned, parse_float, parse_int, parse_uint,
};
use coralc_codegen::{CodegenError, Target};
use coralc_typeck::Ty;
use cranelift_codegen::ir::types::{I8, I32};
use cranelift_codegen::ir::{InstBuilder, Value};
use cranelift_frontend::FunctionBuilder;

use crate::lower::cranelift_type;

pub(crate) use coralc_codegen::literals::string_bytes;

use coralc_codegen::literals::invalid_constant;

/// Materializes one MIR constant of the given type.
///
/// # Errors
///
/// Returns [`CodegenError::InvalidConstant`] when the text is not a literal of
/// `ty`, and [`CodegenError::UnsupportedType`] when `ty` has no scalar layout.
pub(crate) fn constant(
    builder: &mut FunctionBuilder<'_>,
    text: &str,
    ty: &Ty,
    target: &Target,
    instance: &str,
) -> Result<Value, CodegenError> {
    let layout = layout_of(ty, target).map_err(|_| unsupported_type(ty))?;
    let Some(clif) = cranelift_type(&layout, target, instance)? else {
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
            Ok(builder.ins().iconst(I8, flag))
        }
        LayoutKind::Scalar(ScalarKind::Char) => {
            let code = char_code(text).ok_or_else(invalid)?;
            Ok(builder.ins().iconst(I32, i64::from(code)))
        }
        LayoutKind::Scalar(ScalarKind::Int { bits, signed }) => {
            let value = if *signed {
                let value = parse_int(text).ok_or_else(invalid)?;
                if !fits_signed(value, *bits) {
                    return Err(invalid());
                }
                value
            } else {
                let value = parse_uint(text).ok_or_else(invalid)?;
                if !fits_unsigned(value, *bits) {
                    return Err(invalid());
                }
                value as i64
            };
            Ok(builder.ins().iconst(clif, value))
        }
        LayoutKind::Scalar(ScalarKind::Float { bits }) => {
            let value = parse_float(text).ok_or_else(invalid)?;
            if *bits == 32 {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "the literal is re-read as the narrower float type it was written with"
                )]
                let narrow = value as f32;
                Ok(builder.ins().f32const(narrow))
            } else {
                Ok(builder.ins().f64const(value))
            }
        }
        LayoutKind::Pointer => {
            let value = parse_uint(text).ok_or_else(invalid)? as i64;
            Ok(builder.ins().iconst(clif, value))
        }
        LayoutKind::Unit | LayoutKind::Record(_) => Err(unsupported_type(ty)),
    }
}

fn unsupported_type(ty: &Ty) -> CodegenError {
    CodegenError::UnsupportedType {
        ty: format!("{ty:?}"),
    }
}
