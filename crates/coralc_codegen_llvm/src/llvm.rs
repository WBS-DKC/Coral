//! RAII ownership of an LLVM context, module, builder and target machine.
//!
//! Every `llvm-sys` entry point is `unsafe` and hands out raw pointers; this
//! module confines those calls to one place and documents the invariants that
//! make each call sound:
//!
//! - one [`Emitter`] owns its context, module, builder and target machine and
//!   disposes them exactly once on drop;
//! - IR values are only used with the emitter that created them (the lowering
//!   code threads a `&mut Emitter` through every helper);
//! - the LLVM target registry is initialized once per process before any other
//!   call.
//!
//! LLVM 21 uses opaque pointers, so pointer types carry no pointee; the
//! lowering remembers the pointee type next to every pointer value it builds.

use std::ffi::{CStr, CString, c_char, c_uint};
use std::sync::Once;

use coralc_codegen::Target;
use llvm_sys::core::{
    LLVMAddCase, LLVMAddFunction, LLVMAddGlobal, LLVMAppendBasicBlockInContext, LLVMArrayType2,
    LLVMBuildAShr, LLVMBuildAdd, LLVMBuildAlloca, LLVMBuildAnd, LLVMBuildBr, LLVMBuildCall2,
    LLVMBuildFAdd, LLVMBuildFCmp, LLVMBuildFDiv, LLVMBuildFMul, LLVMBuildFNeg, LLVMBuildFPExt,
    LLVMBuildFPToSI, LLVMBuildFPToUI, LLVMBuildFPTrunc, LLVMBuildFSub, LLVMBuildICmp,
    LLVMBuildLShr, LLVMBuildLoad2, LLVMBuildMul, LLVMBuildNeg, LLVMBuildNot, LLVMBuildOr,
    LLVMBuildRet, LLVMBuildRetVoid, LLVMBuildSDiv, LLVMBuildSExt, LLVMBuildSIToFP, LLVMBuildSRem,
    LLVMBuildShl, LLVMBuildStore, LLVMBuildSub, LLVMBuildSwitch, LLVMBuildTrunc, LLVMBuildUDiv,
    LLVMBuildUIToFP, LLVMBuildURem, LLVMBuildUnreachable, LLVMBuildXor, LLVMBuildZExt,
    LLVMConstInt, LLVMConstIntToPtr, LLVMConstReal, LLVMConstStringInContext2, LLVMContextCreate,
    LLVMContextDispose, LLVMCreateBuilderInContext, LLVMDisposeBuilder, LLVMDisposeMemoryBuffer,
    LLVMDisposeMessage, LLVMDisposeModule, LLVMDoubleTypeInContext, LLVMFloatTypeInContext,
    LLVMFunctionType, LLVMGetBufferSize, LLVMGetBufferStart, LLVMGetNamedFunction, LLVMGetParam,
    LLVMInt8TypeInContext, LLVMInt16TypeInContext, LLVMInt32TypeInContext, LLVMInt64TypeInContext,
    LLVMModuleCreateWithNameInContext, LLVMPointerTypeInContext, LLVMPositionBuilderAtEnd,
    LLVMSetDataLayout, LLVMSetGlobalConstant, LLVMSetInitializer, LLVMSetLinkage, LLVMSetTarget,
    LLVMTypeOf, LLVMVoidTypeInContext,
};
use llvm_sys::error::{LLVMDisposeErrorMessage, LLVMGetErrorMessage};
use llvm_sys::prelude::{
    LLVMBasicBlockRef, LLVMBuilderRef, LLVMContextRef, LLVMMemoryBufferRef, LLVMModuleRef,
    LLVMTypeRef, LLVMValueRef,
};
use llvm_sys::target::{
    LLVM_InitializeAllAsmPrinters, LLVM_InitializeAllTargetInfos, LLVM_InitializeAllTargetMCs,
    LLVM_InitializeAllTargets, LLVMCopyStringRepOfTargetData, LLVMDisposeTargetData,
};
use llvm_sys::target_machine::{
    LLVMCodeGenFileType, LLVMCodeGenOptLevel, LLVMCodeModel, LLVMCreateTargetDataLayout,
    LLVMCreateTargetMachine, LLVMDisposeTargetMachine, LLVMGetDefaultTargetTriple,
    LLVMGetHostCPUFeatures, LLVMGetHostCPUName, LLVMGetTargetFromTriple, LLVMRelocMode,
    LLVMTargetMachineEmitToMemoryBuffer, LLVMTargetMachineRef, LLVMTargetRef,
};
use llvm_sys::transforms::pass_builder::{
    LLVMCreatePassBuilderOptions, LLVMDisposePassBuilderOptions, LLVMRunPasses,
};
use llvm_sys::{LLVMIntPredicate, LLVMLinkage, LLVMRealPredicate};

use crate::CodegenError;
use crate::debug::DebugBuilder;

/// Backend name reported in every error this crate raises.
pub(crate) const BACKEND: &str = "llvm";

/// Initializes the LLVM target registry exactly once per process.
static INIT_TARGETS: Once = Once::new();

/// Runs the LLVM target initialization on first use.
pub(crate) fn initialize_targets() {
    INIT_TARGETS.call_once(|| {
        // SAFETY: LLVM requires the registry to be initialized before any
        // target lookup; `Once` guarantees no concurrent initialization.
        unsafe {
            LLVM_InitializeAllTargetInfos();
            LLVM_InitializeAllTargets();
            LLVM_InitializeAllTargetMCs();
            LLVM_InitializeAllAsmPrinters();
        }
    });
}

/// Returns the host triple as LLVM spells it.
///
/// # Errors
///
/// Returns [`CodegenError::Backend`] when LLVM returns no triple.
pub(crate) fn default_triple() -> Result<String, CodegenError> {
    initialize_targets();
    // SAFETY: returns a malloc'ed string owned by us.
    unsafe {
        let raw = LLVMGetDefaultTargetTriple();
        if raw.is_null() {
            return Err(CodegenError::Backend {
                backend: BACKEND,
                instance: "<module>".to_owned(),
                detail: "LLVM returned no default target triple".to_owned(),
            });
        }
        let triple = CStr::from_ptr(raw).to_string_lossy().into_owned();
        LLVMDisposeMessage(raw);
        Ok(triple)
    }
}

/// Checks that the LLVM build has a backend registered for a triple.
///
/// # Errors
///
/// Returns [`CodegenError::UnsupportedTarget`] when LLVM rejects the triple.
pub(crate) fn validate_triple(triple: &str) -> Result<(), CodegenError> {
    initialize_targets();
    let triple_string = CString::new(triple).map_err(|_| CodegenError::Backend {
        backend: BACKEND,
        instance: "<module>".to_owned(),
        detail: "target triple contains a NUL byte".to_owned(),
    })?;
    // SAFETY: the triple string outlives the call; the error message is freed.
    unsafe {
        let mut target_ref: LLVMTargetRef = std::ptr::null_mut();
        let mut error: *mut c_char = std::ptr::null_mut();
        if LLVMGetTargetFromTriple(triple_string.as_ptr(), &mut target_ref, &mut error) != 0 {
            let detail = take_message(error, "unknown target triple");
            return Err(CodegenError::UnsupportedTarget {
                triple: format!("{triple} ({detail})"),
            });
        }
    }
    Ok(())
}

/// One LLVM compilation: context, module, builder and target machine.
pub(crate) struct Emitter {
    context: LLVMContextRef,
    module: LLVMModuleRef,
    builder: LLVMBuilderRef,
    machine: LLVMTargetMachineRef,
    debug: Option<DebugBuilder>,
    pointer_width: u32,
    /// Monotonic counter for private globals, keeping emitted names stable and
    /// unique within one compilation.
    globals: usize,
    /// Owns the triple string the target machine reads lazily.
    _triple: CString,
}

impl Emitter {
    /// Creates the compilation state for a target triple.
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError::UnsupportedTarget`] when LLVM has no backend
    /// for the triple, and [`CodegenError::Backend`] for machine setup
    /// failures.
    pub(crate) fn new(target: &Target) -> Result<Self, CodegenError> {
        initialize_targets();
        let triple = CString::new(target.triple.as_str()).map_err(|_| CodegenError::Backend {
            backend: BACKEND,
            instance: "<module>".to_owned(),
            detail: "target triple contains a NUL byte".to_owned(),
        })?;
        // SAFETY: every pointer is checked below; all recovered strings are
        // disposed with the matching LLVM free function.
        unsafe {
            let mut target_ref: LLVMTargetRef = std::ptr::null_mut();
            let mut error: *mut c_char = std::ptr::null_mut();
            if LLVMGetTargetFromTriple(triple.as_ptr(), &mut target_ref, &mut error) != 0 {
                let detail = take_message(error, "unknown target triple");
                return Err(CodegenError::UnsupportedTarget {
                    triple: format!("{} ({detail})", target.triple),
                });
            }
            let host = default_triple().unwrap_or_default();
            let (cpu, features) = if host == target.triple {
                (
                    owned_message(LLVMGetHostCPUName()),
                    owned_message(LLVMGetHostCPUFeatures()),
                )
            } else {
                (
                    CString::new("generic").unwrap_or_default(),
                    CString::new("").unwrap_or_default(),
                )
            };
            // Position-independent objects on every target. PIC matches the
            // default PIE link on Unix; on Windows the static relocation
            // model materials global addresses as 32-bit immediates
            // (`IMAGE_REL_AMD64_ADDR32`), which link.exe only accepts with
            // `/LARGEADDRESSAWARE:NO`, so data-referencing programs would
            // fail to link under the default image flags.
            let reloc = LLVMRelocMode::LLVMRelocPIC;
            let machine = LLVMCreateTargetMachine(
                target_ref,
                triple.as_ptr(),
                cpu.as_ptr(),
                features.as_ptr(),
                LLVMCodeGenOptLevel::LLVMCodeGenLevelDefault,
                reloc,
                LLVMCodeModel::LLVMCodeModelDefault,
            );
            if machine.is_null() {
                return Err(CodegenError::Backend {
                    backend: BACKEND,
                    instance: "<module>".to_owned(),
                    detail: format!("LLVM produced no target machine for `{}`", target.triple),
                });
            }
            let context = LLVMContextCreate();
            let module = LLVMModuleCreateWithNameInContext(c"coral".as_ptr(), context);
            LLVMSetTarget(module, triple.as_ptr());
            // Apply the machine's data layout so layout decisions match codegen.
            let layout = LLVMCreateTargetDataLayout(machine);
            let layout_text = LLVMCopyStringRepOfTargetData(layout);
            LLVMSetDataLayout(module, layout_text);
            LLVMDisposeMessage(layout_text);
            LLVMDisposeTargetData(layout);
            let builder = LLVMCreateBuilderInContext(context);
            let debug = DebugBuilder::new(context, module, target.pointer_width);
            Ok(Self {
                context,
                module,
                builder,
                machine,
                debug: Some(debug),
                pointer_width: target.pointer_width,
                globals: 0,
                _triple: triple,
            })
        }
    }

    /// Returns a deterministic unique name for one private string global.
    pub(crate) fn next_string_name(&mut self, base: &str) -> String {
        let sequence = self.globals;
        self.globals += 1;
        format!("{base}__str{sequence}")
    }

    /// Pointer width of the compilation target, in bits.
    pub(crate) fn pointer_width(&self) -> u32 {
        self.pointer_width
    }

    /// The `iN` integer type, for the widths Coral lowers.
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError::UnsupportedType`] for any width but 8/16/32/64.
    pub(crate) fn int_type(&self, bits: u32) -> Result<LLVMTypeRef, CodegenError> {
        // SAFETY: context types are immortal within the context.
        Ok(unsafe {
            match bits {
                8 => LLVMInt8TypeInContext(self.context),
                16 => LLVMInt16TypeInContext(self.context),
                32 => LLVMInt32TypeInContext(self.context),
                64 => LLVMInt64TypeInContext(self.context),
                other => {
                    return Err(CodegenError::UnsupportedType {
                        ty: format!("{other}-bit integer"),
                    });
                }
            }
        })
    }

    /// The `f32` or `f64` type.
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError::UnsupportedType`] for any other width.
    pub(crate) fn float_type(&self, bits: u32) -> Result<LLVMTypeRef, CodegenError> {
        // SAFETY: context types are immortal within the context.
        Ok(unsafe {
            match bits {
                32 => LLVMFloatTypeInContext(self.context),
                64 => LLVMDoubleTypeInContext(self.context),
                other => {
                    return Err(CodegenError::UnsupportedType {
                        ty: format!("{other}-bit float"),
                    });
                }
            }
        })
    }

    /// The opaque pointer type.
    pub(crate) fn pointer_type(&self) -> LLVMTypeRef {
        // SAFETY: context types are immortal within the context.
        unsafe { LLVMPointerTypeInContext(self.context, 0) }
    }

    /// The `void` type, used as the return type of unit functions.
    pub(crate) fn void_type(&self) -> LLVMTypeRef {
        // SAFETY: context types are immortal within the context.
        unsafe { LLVMVoidTypeInContext(self.context) }
    }

    /// Builds a function type.
    pub(crate) fn function_type(&self, ret: LLVMTypeRef, params: &[LLVMTypeRef]) -> LLVMTypeRef {
        let mut params = params.to_vec();
        // SAFETY: the parameter slice outlives the call.
        unsafe { LLVMFunctionType(ret, params.as_mut_ptr(), params.len() as c_uint, 0) }
    }

    /// Returns the function with this name, declaring it when absent.
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError::Backend`] when the name is not a valid C string.
    pub(crate) fn declare_function(
        &self,
        name: &str,
        ty: LLVMTypeRef,
    ) -> Result<LLVMValueRef, CodegenError> {
        let name = c_string(name, "function name")?;
        // SAFETY: module and type belong to this emitter.
        unsafe {
            let existing = LLVMGetNamedFunction(self.module, name.as_ptr());
            if !existing.is_null() {
                return Ok(existing);
            }
            let function = LLVMAddFunction(self.module, name.as_ptr(), ty);
            if function.is_null() {
                return Err(CodegenError::Backend {
                    backend: BACKEND,
                    instance: name.to_string_lossy().into_owned(),
                    detail: "LLVM rejected the function declaration".to_owned(),
                });
            }
            Ok(function)
        }
    }

    /// Appends one basic block to a function.
    pub(crate) fn append_block(&self, function: LLVMValueRef, name: &str) -> LLVMBasicBlockRef {
        let name = CString::new(name).unwrap_or_default();
        // SAFETY: the function belongs to this emitter's module.
        unsafe { LLVMAppendBasicBlockInContext(self.context, function, name.as_ptr()) }
    }

    /// Positions the builder at the end of a block.
    pub(crate) fn position_at_end(&self, block: LLVMBasicBlockRef) {
        // SAFETY: the block belongs to this emitter's module.
        unsafe { LLVMPositionBuilderAtEnd(self.builder, block) }
    }

    /// Emits a `ret void`.
    pub(crate) fn ret_void(&self) {
        // SAFETY: builder is positioned in a block.
        unsafe {
            LLVMBuildRetVoid(self.builder);
        }
    }

    /// Emits a `ret` of one value.
    pub(crate) fn ret(&self, value: LLVMValueRef) {
        // SAFETY: builder is positioned in a block.
        unsafe {
            LLVMBuildRet(self.builder, value);
        }
    }

    /// Emits an unconditional branch.
    pub(crate) fn branch(&self, target: LLVMBasicBlockRef) {
        // SAFETY: builder is positioned in a block.
        unsafe {
            LLVMBuildBr(self.builder, target);
        }
    }

    /// Starts a `switch` instruction and returns its handle for
    /// [`Emitter::switch_case`].
    pub(crate) fn switch(
        &self,
        value: LLVMValueRef,
        otherwise: LLVMBasicBlockRef,
        cases: usize,
    ) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block.
        unsafe { LLVMBuildSwitch(self.builder, value, otherwise, cases as c_uint) }
    }

    /// Adds one case to a switch started by [`Emitter::switch`].
    pub(crate) fn switch_case(
        &self,
        switch: LLVMValueRef,
        value: LLVMValueRef,
        target: LLVMBasicBlockRef,
    ) {
        // SAFETY: both values belong to this emitter's module.
        unsafe {
            LLVMAddCase(switch, value, target);
        }
    }

    /// Emits `unreachable`.
    pub(crate) fn unreachable(&self) {
        // SAFETY: builder is positioned in a block.
        unsafe {
            LLVMBuildUnreachable(self.builder);
        }
    }

    /// Emits a call and returns the instruction value.
    pub(crate) fn call(
        &self,
        function_ty: LLVMTypeRef,
        callee: LLVMValueRef,
        args: &[LLVMValueRef],
    ) -> LLVMValueRef {
        let mut args = args.to_vec();
        // SAFETY: all values belong to this emitter's module.
        unsafe {
            LLVMBuildCall2(
                self.builder,
                function_ty,
                callee,
                args.as_mut_ptr(),
                args.len() as c_uint,
                c"".as_ptr(),
            )
        }
    }

    /// Materializes an integer constant; `sign_extend` selects the two's
    /// complement interpretation of `value` for widths below 64.
    pub(crate) fn const_int(&self, ty: LLVMTypeRef, value: u64, sign_extend: bool) -> LLVMValueRef {
        // SAFETY: type belongs to this emitter's context.
        unsafe { LLVMConstInt(ty, value, i32::from(sign_extend)) }
    }

    /// Materializes a float constant; LLVM rounds the double to the constant
    /// type's precision.
    pub(crate) fn const_real(&self, ty: LLVMTypeRef, value: f64) -> LLVMValueRef {
        // SAFETY: type belongs to this emitter's context.
        unsafe { LLVMConstReal(ty, value) }
    }

    /// Materializes a pointer constant from a raw address.
    pub(crate) fn const_pointer(&self, value: u64) -> Result<LLVMValueRef, CodegenError> {
        let int_ty = self.int_type(self.pointer_width)?;
        // SAFETY: both types belong to this emitter's context.
        Ok(unsafe {
            let address = LLVMConstInt(int_ty, value, 0);
            LLVMConstIntToPtr(address, self.pointer_type())
        })
    }

    /// Emits `add`/`fadd` style binary operations by opcode.
    pub(crate) fn binary(
        &self,
        opcode: Opcode,
        lhs: LLVMValueRef,
        rhs: LLVMValueRef,
    ) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block; operands are floats or
        // integers of the same type, as the Coral lowering guarantees.
        unsafe {
            let b = self.builder;
            match opcode {
                Opcode::Add => LLVMBuildAdd(b, lhs, rhs, c"".as_ptr()),
                Opcode::Sub => LLVMBuildSub(b, lhs, rhs, c"".as_ptr()),
                Opcode::Mul => LLVMBuildMul(b, lhs, rhs, c"".as_ptr()),
                Opcode::SDiv => LLVMBuildSDiv(b, lhs, rhs, c"".as_ptr()),
                Opcode::UDiv => LLVMBuildUDiv(b, lhs, rhs, c"".as_ptr()),
                Opcode::SRem => LLVMBuildSRem(b, lhs, rhs, c"".as_ptr()),
                Opcode::URem => LLVMBuildURem(b, lhs, rhs, c"".as_ptr()),
                Opcode::Shl => LLVMBuildShl(b, lhs, rhs, c"".as_ptr()),
                Opcode::LShr => LLVMBuildLShr(b, lhs, rhs, c"".as_ptr()),
                Opcode::AShr => LLVMBuildAShr(b, lhs, rhs, c"".as_ptr()),
                Opcode::And => LLVMBuildAnd(b, lhs, rhs, c"".as_ptr()),
                Opcode::Or => LLVMBuildOr(b, lhs, rhs, c"".as_ptr()),
                Opcode::Xor => LLVMBuildXor(b, lhs, rhs, c"".as_ptr()),
                Opcode::FAdd => LLVMBuildFAdd(b, lhs, rhs, c"".as_ptr()),
                Opcode::FSub => LLVMBuildFSub(b, lhs, rhs, c"".as_ptr()),
                Opcode::FMul => LLVMBuildFMul(b, lhs, rhs, c"".as_ptr()),
                Opcode::FDiv => LLVMBuildFDiv(b, lhs, rhs, c"".as_ptr()),
            }
        }
    }

    /// Emits an integer negation.
    pub(crate) fn neg(&self, value: LLVMValueRef) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block.
        unsafe { LLVMBuildNeg(self.builder, value, c"".as_ptr()) }
    }

    /// Emits a floating-point negation.
    pub(crate) fn fneg(&self, value: LLVMValueRef) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block.
        unsafe { LLVMBuildFNeg(self.builder, value, c"".as_ptr()) }
    }

    /// Emits a bitwise complement.
    pub(crate) fn not(&self, value: LLVMValueRef) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block.
        unsafe { LLVMBuildNot(self.builder, value, c"".as_ptr()) }
    }

    /// Emits an integer comparison.
    pub(crate) fn icmp(
        &self,
        predicate: LLVMIntPredicate,
        lhs: LLVMValueRef,
        rhs: LLVMValueRef,
    ) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block; operands have equal types.
        unsafe { LLVMBuildICmp(self.builder, predicate, lhs, rhs, c"".as_ptr()) }
    }

    /// Emits a floating-point comparison.
    pub(crate) fn fcmp(
        &self,
        predicate: LLVMRealPredicate,
        lhs: LLVMValueRef,
        rhs: LLVMValueRef,
    ) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block; operands have equal types.
        unsafe { LLVMBuildFCmp(self.builder, predicate, lhs, rhs, c"".as_ptr()) }
    }

    /// Emits a sign extension.
    pub(crate) fn sext(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block; `to` is wider.
        unsafe { LLVMBuildSExt(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a zero extension.
    pub(crate) fn zext(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block; `to` is wider.
        unsafe { LLVMBuildZExt(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a truncation.
    pub(crate) fn trunc(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block; `to` is narrower.
        unsafe { LLVMBuildTrunc(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a signed integer to float conversion.
    pub(crate) fn si_to_fp(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block.
        unsafe { LLVMBuildSIToFP(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits an unsigned integer to float conversion.
    pub(crate) fn ui_to_fp(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block.
        unsafe { LLVMBuildUIToFP(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a float to signed integer conversion.
    pub(crate) fn fp_to_si(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block.
        unsafe { LLVMBuildFPToSI(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a float to unsigned integer conversion.
    pub(crate) fn fp_to_ui(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block.
        unsafe { LLVMBuildFPToUI(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a float widening.
    pub(crate) fn fp_ext(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block; `to` is wider.
        unsafe { LLVMBuildFPExt(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a float narrowing.
    pub(crate) fn fp_trunc(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: builder is positioned in a block; `to` is narrower.
        unsafe { LLVMBuildFPTrunc(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits an alloca in the current block and returns the slot pointer.
    pub(crate) fn alloca(&self, ty: LLVMTypeRef, name: &str) -> LLVMValueRef {
        let name = CString::new(name).unwrap_or_default();
        // SAFETY: builder is positioned in a block; type belongs to context.
        unsafe { LLVMBuildAlloca(self.builder, ty, name.as_ptr()) }
    }

    /// Emits a store.
    pub(crate) fn store(&self, value: LLVMValueRef, ptr: LLVMValueRef) {
        // SAFETY: `ptr` points to a slot of the value's type, as the lowering
        // maintains per local.
        unsafe {
            LLVMBuildStore(self.builder, value, ptr);
        }
    }

    /// Emits a typed load.
    pub(crate) fn load(&self, ty: LLVMTypeRef, ptr: LLVMValueRef) -> LLVMValueRef {
        // SAFETY: `ptr` points to a slot of type `ty`.
        unsafe { LLVMBuildLoad2(self.builder, ty, ptr, c"".as_ptr()) }
    }

    /// Returns the parameter at `index` of a function definition.
    pub(crate) fn param(&self, function: LLVMValueRef, index: usize) -> LLVMValueRef {
        // SAFETY: the index is below the function's parameter count, as the
        // lowering iterates the signature it built.
        unsafe { LLVMGetParam(function, index as c_uint) }
    }

    /// Adds a private, constant byte string global and returns it as a pointer
    /// operand.
    pub(crate) fn private_string(
        &self,
        name: &str,
        bytes: &[u8],
    ) -> Result<LLVMValueRef, CodegenError> {
        let name = c_string(name, "string symbol")?;
        // SAFETY: all handles belong to this emitter; the byte slice outlives
        // the constant constructor.
        unsafe {
            let array_ty = LLVMArrayType2(self.int_type(8)?, bytes.len() as u64);
            let data =
                LLVMConstStringInContext2(self.context, bytes.as_ptr().cast(), bytes.len(), 1);
            let global = LLVMAddGlobal(self.module, array_ty, name.as_ptr());
            LLVMSetInitializer(global, data);
            LLVMSetGlobalConstant(global, 1);
            LLVMSetLinkage(global, LLVMLinkage::LLVMPrivateLinkage);
            // Opaque pointers make the global itself the pointer operand.
            Ok(global)
        }
    }

    /// Attaches the module-level debug plumbing (compile unit, DWARF flags).
    pub(crate) fn attach_module_debug_info(&mut self) {
        if let Some(debug) = &self.debug {
            debug.attach_module_flags(self.module);
        }
    }

    /// Creates the subprogram of one function, when debug info is enabled.
    pub(crate) fn declare_debug_function(
        &mut self,
        function: LLVMValueRef,
        name: &str,
        linkage_name: &str,
        ret: Option<crate::debug::DiType>,
        params: &[crate::debug::DiType],
    ) {
        if let Some(debug) = &mut self.debug {
            debug.attach_function(function, name, linkage_name, ret, params);
        }
    }

    /// The LLVM type of a value produced by this emitter.
    pub(crate) fn value_type(&self, value: LLVMValueRef) -> LLVMTypeRef {
        // SAFETY: the value belongs to this emitter's module.
        unsafe { LLVMTypeOf(value) }
    }

    /// Finalizes the debug info builder.
    pub(crate) fn finalize_debug(&mut self) {
        if let Some(debug) = self.debug.take() {
            debug.finalize();
        }
    }

    /// Runs the default optimization pipeline over the module.
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError::Backend`] when a pass reports an error.
    pub(crate) fn optimize(&mut self) -> Result<(), CodegenError> {
        let passes = CString::new("default<O2>").unwrap_or_default();
        // SAFETY: module and machine belong to this emitter; the options
        // handle is disposed after use and the error handle is freed below.
        unsafe {
            let options = LLVMCreatePassBuilderOptions();
            let error = LLVMRunPasses(self.module, passes.as_ptr(), self.machine, options);
            LLVMDisposePassBuilderOptions(options);
            if error.is_null() {
                return Ok(());
            }
            let message = LLVMGetErrorMessage(error);
            let detail = if message.is_null() {
                "optimization pipeline failed".to_owned()
            } else {
                let text = CStr::from_ptr(message).to_string_lossy().into_owned();
                LLVMDisposeErrorMessage(message);
                text
            };
            Err(CodegenError::Backend {
                backend: BACKEND,
                instance: "<module>".to_owned(),
                detail,
            })
        }
    }

    /// Emits the module as an object file and returns its bytes.
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError::Backend`] when codegen or emission fails.
    pub(crate) fn emit_object(&mut self) -> Result<Vec<u8>, CodegenError> {
        // SAFETY: all handles belong to this emitter; recovered buffers and
        // messages are disposed on both paths.
        unsafe {
            let mut error: *mut c_char = std::ptr::null_mut();
            let mut buffer: LLVMMemoryBufferRef = std::ptr::null_mut();
            let failed = LLVMTargetMachineEmitToMemoryBuffer(
                self.machine,
                self.module,
                LLVMCodeGenFileType::LLVMObjectFile,
                &mut error,
                &mut buffer,
            );
            if failed != 0 {
                return Err(CodegenError::Backend {
                    backend: BACKEND,
                    instance: "<object>".to_owned(),
                    detail: take_message(error, "object emission failed"),
                });
            }
            if buffer.is_null() {
                return Err(CodegenError::Backend {
                    backend: BACKEND,
                    instance: "<object>".to_owned(),
                    detail: "LLVM returned an empty object buffer".to_owned(),
                });
            }
            let start = LLVMGetBufferStart(buffer).cast::<u8>();
            let size = LLVMGetBufferSize(buffer);
            let bytes = std::slice::from_raw_parts(start, size).to_vec();
            LLVMDisposeMemoryBuffer(buffer);
            Ok(bytes)
        }
    }
}

impl Drop for Emitter {
    fn drop(&mut self) {
        // SAFETY: every handle was created by the matching constructor and is
        // disposed exactly once, in reverse creation order.
        unsafe {
            LLVMDisposeBuilder(self.builder);
            LLVMDisposeModule(self.module);
            LLVMDisposeTargetMachine(self.machine);
            LLVMContextDispose(self.context);
        }
    }
}

/// Integer binary opcodes the lowering selects.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Opcode {
    /// `add`/`fadd`.
    Add,
    /// `sub`/`fsub`.
    Sub,
    /// `mul`/`fmul`.
    Mul,
    /// Signed division.
    SDiv,
    /// Unsigned division.
    UDiv,
    /// Signed remainder.
    SRem,
    /// Unsigned remainder.
    URem,
    /// Left shift.
    Shl,
    /// Logical right shift.
    LShr,
    /// Arithmetic right shift.
    AShr,
    /// Bitwise and.
    And,
    /// Bitwise or.
    Or,
    /// Bitwise xor.
    Xor,
    /// Float addition.
    FAdd,
    /// Float subtraction.
    FSub,
    /// Float multiplication.
    FMul,
    /// Float division.
    FDiv,
}

/// Converts a Rust string to a C string, naming the field in errors.
pub(crate) fn c_string(value: &str, what: &str) -> Result<CString, CodegenError> {
    CString::new(value).map_err(|_| CodegenError::Backend {
        backend: BACKEND,
        instance: "<module>".to_owned(),
        detail: format!("{what} contains a NUL byte"),
    })
}

/// Copies an LLVM-owned string into a Rust string and frees it.
fn owned_message(raw: *mut c_char) -> CString {
    // SAFETY: callers pass strings returned by LLVM's `LLVMGet*Name` family,
    // which transfer ownership to the caller.
    unsafe {
        if raw.is_null() {
            return CString::new("").unwrap_or_default();
        }
        let text = CStr::from_ptr(raw).to_bytes().to_vec();
        LLVMDisposeMessage(raw);
        CString::new(text).unwrap_or_default()
    }
}

/// Reads an optional LLVM error message and frees it.
fn take_message(raw: *mut c_char, fallback: &str) -> String {
    // SAFETY: `raw` either came from LLVM with transfer of ownership or is
    // null, which is checked.
    unsafe {
        if raw.is_null() {
            return fallback.to_owned();
        }
        let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
        LLVMDisposeMessage(raw);
        text
    }
}
