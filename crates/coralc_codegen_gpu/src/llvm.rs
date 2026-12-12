//! RAII ownership of an LLVM context, module, builder and NVPTX target machine.
//!
//! The C API hands out raw pointers with manual lifetimes; this module
//! confines those calls to one owner with a safe surface and documents the
//! invariants that keep the raw handles valid:
//!
//! - one [`Emitter`] owns its context, module, builder and target machine and
//!   drops them in the order LLVM requires (builder, module, machine, context);
//! - LLVM values are only used with the emitter that created them, and every
//!   wrapper method keeps that rule by construction.

use std::ffi::{CStr, CString, c_char};
use std::sync::Once;

use coralc_codegen::CodegenError;
use llvm_sys::core::{
    LLVMAddCase, LLVMAddFunction, LLVMAppendBasicBlockInContext, LLVMBuildAShr, LLVMBuildAdd,
    LLVMBuildAlloca, LLVMBuildAnd, LLVMBuildBr, LLVMBuildCall2, LLVMBuildFAdd, LLVMBuildFCmp,
    LLVMBuildFDiv, LLVMBuildFMul, LLVMBuildFNeg, LLVMBuildFPExt, LLVMBuildFPToSI, LLVMBuildFPToUI,
    LLVMBuildFPTrunc, LLVMBuildFSub, LLVMBuildGEP2, LLVMBuildICmp, LLVMBuildLShr, LLVMBuildLoad2,
    LLVMBuildMul, LLVMBuildNeg, LLVMBuildNot, LLVMBuildOr, LLVMBuildRet, LLVMBuildRetVoid,
    LLVMBuildSDiv, LLVMBuildSExt, LLVMBuildSIToFP, LLVMBuildSRem, LLVMBuildShl, LLVMBuildStore,
    LLVMBuildSub, LLVMBuildSwitch, LLVMBuildTrunc, LLVMBuildUDiv, LLVMBuildUIToFP, LLVMBuildURem,
    LLVMBuildUnreachable, LLVMBuildXor, LLVMBuildZExt, LLVMConstInt, LLVMConstReal,
    LLVMContextCreate, LLVMContextDispose, LLVMCreateBuilderInContext, LLVMDisposeBuilder,
    LLVMDisposeMemoryBuffer, LLVMDisposeMessage, LLVMDisposeModule, LLVMDoubleTypeInContext,
    LLVMFloatTypeInContext, LLVMFunctionType, LLVMGetBufferSize, LLVMGetBufferStart,
    LLVMGetInlineAsm, LLVMGetNamedFunction, LLVMGetParam, LLVMIntTypeInContext,
    LLVMModuleCreateWithNameInContext, LLVMPointerTypeInContext, LLVMPositionBuilderAtEnd,
    LLVMSetDataLayout, LLVMSetFunctionCallConv, LLVMSetLinkage, LLVMSetTarget, LLVMTypeOf,
    LLVMVoidTypeInContext,
};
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
    LLVMCreateTargetMachine, LLVMDisposeTargetMachine, LLVMGetTargetFromTriple, LLVMRelocMode,
    LLVMTargetMachineEmitToMemoryBuffer, LLVMTargetMachineRef, LLVMTargetRef,
};
use llvm_sys::{LLVMInlineAsmDialect, LLVMIntPredicate, LLVMLinkage, LLVMRealPredicate};

use coralc_codegen::CodegenError::Backend;

/// Backend name reported in every error this crate raises.
pub(crate) const BACKEND: &str = "nvptx";

/// Target triple of the CUDA family (64-bit PTX).
const TRIPLE: &str = "nvptx64-nvidia-cuda";

/// PTX kernel calling convention (`PTX_Kernel` in LLVM's `CallingConv.h`).
const PTX_KERNEL_CONV: u32 = 71;

/// PTX device-helper calling convention (`PTX_Device`).
const PTX_DEVICE_CONV: u32 = 72;

/// Initializes the LLVM target registry exactly once per process.
static INIT_TARGETS: Once = Once::new();

fn initialize_targets() {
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

/// One LLVM device compilation: context, module, builder and target machine.
pub(crate) struct Emitter {
    context: LLVMContextRef,
    module: LLVMModuleRef,
    builder: LLVMBuilderRef,
    machine: LLVMTargetMachineRef,
    // The machine reads these strings lazily, so they must outlive it.
    _triple: CString,
    _cpu: CString,
}

impl Emitter {
    /// Creates the device compilation state for a virtual architecture.
    ///
    /// # Errors
    ///
    /// Returns [`Backend`] for machine setup failures.
    pub(crate) fn new(cpu: &str) -> Result<Self, CodegenError> {
        initialize_targets();
        let triple = CString::new(TRIPLE).map_err(|_| backend_error("<module>", "triple"))?;
        let cpu =
            CString::new(cpu).map_err(|_| backend_error("<module>", "virtual architecture"))?;
        let features = CString::new("").unwrap_or_default();
        // SAFETY: every pointer is checked below; all recovered strings are
        // disposed with the matching LLVM free function.
        unsafe {
            let mut target_ref: LLVMTargetRef = std::ptr::null_mut();
            let mut error: *mut c_char = std::ptr::null_mut();
            if LLVMGetTargetFromTriple(triple.as_ptr(), &mut target_ref, &mut error) != 0 {
                let detail = take_message(error, "unknown target triple");
                return Err(backend_error(
                    "<module>",
                    format!("LLVM has no NVPTX backend for `{TRIPLE}` ({detail})"),
                ));
            }
            let machine = LLVMCreateTargetMachine(
                target_ref,
                triple.as_ptr(),
                cpu.as_ptr(),
                features.as_ptr(),
                LLVMCodeGenOptLevel::LLVMCodeGenLevelDefault,
                LLVMRelocMode::LLVMRelocStatic,
                LLVMCodeModel::LLVMCodeModelDefault,
            );
            if machine.is_null() {
                return Err(backend_error(
                    "<module>",
                    format!("LLVM produced no target machine for `{TRIPLE}`"),
                ));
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
            Ok(Self {
                context,
                module,
                builder,
                machine,
                _triple: triple,
                _cpu: cpu,
            })
        }
    }

    /// The `iN` integer type for the widths device lowering supports.
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError::UnsupportedType`] for any width but 8/16/32/64.
    pub(crate) fn int_type(&self, bits: u32) -> Result<LLVMTypeRef, CodegenError> {
        if !matches!(bits, 8 | 16 | 32 | 64) {
            return Err(CodegenError::UnsupportedType {
                ty: format!("i{bits}"),
            });
        }
        // SAFETY: context types are immortal within the context.
        Ok(unsafe { LLVMIntTypeInContext(self.context, bits) })
    }

    /// The `fN` floating-point type (`32` or `64`).
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError::UnsupportedType`] for any other width.
    pub(crate) fn float_type(&self, bits: u32) -> Result<LLVMTypeRef, CodegenError> {
        // SAFETY: context types are immortal within the context.
        unsafe {
            match bits {
                32 => Ok(LLVMFloatTypeInContext(self.context)),
                64 => Ok(LLVMDoubleTypeInContext(self.context)),
                _ => Err(CodegenError::UnsupportedType {
                    ty: format!("f{bits}"),
                }),
            }
        }
    }

    /// The `void` type.
    pub(crate) fn void_type(&self) -> LLVMTypeRef {
        // SAFETY: context types are immortal within the context.
        unsafe { LLVMVoidTypeInContext(self.context) }
    }

    /// The function type `ret (params...)`.
    pub(crate) fn function_type(&self, ret: LLVMTypeRef, params: &[LLVMTypeRef]) -> LLVMTypeRef {
        // SAFETY: all types belong to this emitter's context; the parameter
        // slice is only read during the call.
        unsafe { LLVMFunctionType(ret, params.as_ptr().cast_mut(), params.len() as u32, 0) }
    }

    /// Declares a function, or returns the existing declaration of the name.
    ///
    /// `external` selects export or internal linkage; `kernel` selects the
    /// PTX kernel calling convention that makes the function a `.entry`.
    ///
    /// # Errors
    ///
    /// Returns [`Backend`] when LLVM rejects the name or the kernel attribute.
    pub(crate) fn declare_function(
        &self,
        name: &str,
        ty: LLVMTypeRef,
        external: bool,
        kernel: bool,
    ) -> Result<LLVMValueRef, CodegenError> {
        let c_name =
            CString::new(name).map_err(|_| backend_error(name, "symbol contains a NUL"))?;
        // SAFETY: module, name and type belong to this emitter.
        unsafe {
            let existing = LLVMGetNamedFunction(self.module, c_name.as_ptr());
            let function = if existing.is_null() {
                LLVMAddFunction(self.module, c_name.as_ptr(), ty)
            } else {
                if kernel {
                    return Err(backend_error(
                        name,
                        "a kernel entry point was declared twice",
                    ));
                }
                existing
            };
            if function.is_null() {
                return Err(backend_error(name, "LLVM rejected the function"));
            }
            LLVMSetLinkage(
                function,
                if external {
                    LLVMLinkage::LLVMExternalLinkage
                } else {
                    LLVMLinkage::LLVMInternalLinkage
                },
            );
            // NVPTX spells kernels as `.entry` only under the PTX calling
            // conventions (LLVM `CallingConv.h`): 71 for entries, 72 for
            // device helpers.
            let convention = if kernel {
                PTX_KERNEL_CONV
            } else {
                PTX_DEVICE_CONV
            };
            LLVMSetFunctionCallConv(function, convention);
            Ok(function)
        }
    }

    /// Declares an LLVM intrinsic, or returns the existing declaration.
    ///
    /// Intrinsics take external linkage and the C calling convention; neither
    /// the PTX calling conventions nor kernel attributes apply to them.
    ///
    /// # Errors
    ///
    /// Returns [`Backend`] when LLVM rejects the name or the declaration.
    pub(crate) fn declare_intrinsic(
        &self,
        name: &str,
        ty: LLVMTypeRef,
    ) -> Result<LLVMValueRef, CodegenError> {
        let c_name =
            CString::new(name).map_err(|_| backend_error(name, "symbol contains a NUL"))?;
        // SAFETY: module, name and type belong to this emitter.
        unsafe {
            let existing = LLVMGetNamedFunction(self.module, c_name.as_ptr());
            if !existing.is_null() {
                return Ok(existing);
            }
            let function = LLVMAddFunction(self.module, c_name.as_ptr(), ty);
            if function.is_null() {
                return Err(backend_error(name, "LLVM rejected the intrinsic"));
            }
            Ok(function)
        }
    }

    /// Appends a basic block to a function.
    pub(crate) fn append_block(&self, function: LLVMValueRef, name: &str) -> LLVMBasicBlockRef {
        let c_name = CString::new(name).unwrap_or_default();
        // SAFETY: the function belongs to this emitter's module; the name is
        // copied by LLVM.
        unsafe { LLVMAppendBasicBlockInContext(self.context, function, c_name.as_ptr()) }
    }

    /// Positions the builder at the end of a block.
    pub(crate) fn position_at_end(&self, block: LLVMBasicBlockRef) {
        // SAFETY: the block belongs to this emitter's module.
        unsafe { LLVMPositionBuilderAtEnd(self.builder, block) }
    }

    /// The `index`-th parameter of a function.
    pub(crate) fn param(&self, function: LLVMValueRef, index: u32) -> LLVMValueRef {
        // SAFETY: the function belongs to this emitter's module; the index is
        // checked by the caller against the declared signature.
        unsafe { LLVMGetParam(function, index) }
    }

    /// Allocates one local slot in the current block.
    pub(crate) fn alloca(&self, ty: LLVMTypeRef, name: &str) -> LLVMValueRef {
        let c_name = CString::new(name).unwrap_or_default();
        // SAFETY: type and builder belong to this emitter.
        unsafe { LLVMBuildAlloca(self.builder, ty, c_name.as_ptr()) }
    }

    /// Stores a value into a slot.
    pub(crate) fn store(&self, value: LLVMValueRef, slot: LLVMValueRef) {
        // SAFETY: values belong to this emitter's module.
        unsafe { LLVMBuildStore(self.builder, value, slot) };
    }

    /// Loads a value of `ty` from a slot.
    pub(crate) fn load(&self, ty: LLVMTypeRef, slot: LLVMValueRef) -> LLVMValueRef {
        // SAFETY: values and type belong to this emitter.
        unsafe { LLVMBuildLoad2(self.builder, ty, slot, c"".as_ptr()) }
    }

    /// Emits `ret void`.
    pub(crate) fn ret_void(&self) {
        // SAFETY: the builder is positioned at the end of a block.
        unsafe { LLVMBuildRetVoid(self.builder) };
    }

    /// Emits `ret value`.
    pub(crate) fn ret(&self, value: LLVMValueRef) {
        // SAFETY: value and builder belong to this emitter.
        unsafe { LLVMBuildRet(self.builder, value) };
    }

    /// Emits an unconditional branch.
    pub(crate) fn branch(&self, target: LLVMBasicBlockRef) {
        // SAFETY: the block belongs to this emitter's module.
        unsafe { LLVMBuildBr(self.builder, target) };
    }

    /// Emits `unreachable`.
    pub(crate) fn unreachable(&self) {
        // SAFETY: the builder is positioned at the end of a block.
        unsafe { LLVMBuildUnreachable(self.builder) };
    }

    /// Starts a `switch` instruction.
    pub(crate) fn switch(
        &self,
        value: LLVMValueRef,
        default: LLVMBasicBlockRef,
        cases: usize,
    ) -> LLVMValueRef {
        // SAFETY: all handles belong to this emitter.
        unsafe { LLVMBuildSwitch(self.builder, value, default, cases as u32) }
    }

    /// Adds one case to a `switch` instruction.
    pub(crate) fn switch_case(
        &self,
        switch: LLVMValueRef,
        value: LLVMValueRef,
        target: LLVMBasicBlockRef,
    ) {
        // SAFETY: both values belong to this emitter's module.
        unsafe { LLVMAddCase(switch, value, target) };
    }

    /// Emits a direct call.
    pub(crate) fn call(
        &self,
        ty: LLVMTypeRef,
        callee: LLVMValueRef,
        args: &[LLVMValueRef],
    ) -> LLVMValueRef {
        // SAFETY: all values belong to this emitter's module.
        unsafe {
            LLVMBuildCall2(
                self.builder,
                ty,
                callee,
                args.as_ptr().cast_mut(),
                args.len() as u32,
                c"".as_ptr(),
            )
        }
    }

    /// An integer constant; `sign_extend` selects sign extension of `value`.
    pub(crate) fn const_int(&self, ty: LLVMTypeRef, value: u64, sign_extend: bool) -> LLVMValueRef {
        // SAFETY: type belongs to this emitter's context.
        unsafe { LLVMConstInt(ty, value, i32::from(sign_extend)) }
    }

    /// The opaque pointer type of the module's default address space.
    pub(crate) fn ptr_type(&self) -> LLVMTypeRef {
        // SAFETY: the context belongs to this emitter.
        unsafe { LLVMPointerTypeInContext(self.context, 0) }
    }

    /// Address of an indexed element of `pointee` pointed to by `ptr`.
    pub(crate) fn gep(
        &self,
        pointee: LLVMTypeRef,
        ptr: LLVMValueRef,
        indices: &[LLVMValueRef],
    ) -> LLVMValueRef {
        // SAFETY: pointer and indices belong to this emitter's module.
        unsafe {
            LLVMBuildGEP2(
                self.builder,
                pointee,
                ptr,
                indices.as_ptr().cast_mut(),
                indices.len() as u32,
                c"".as_ptr(),
            )
        }
    }

    /// Creates an inline-assembly callable with ATT-style template syntax.
    ///
    /// The returned value is called like a function whose type is
    /// `function_type`; constraint letters are rendered from the operand
    /// types by the caller. Side effects always stay on: the template may
    /// touch device state LLVM cannot see.
    pub(crate) fn inline_asm(
        &self,
        function_type: LLVMTypeRef,
        template: &str,
        constraints: &str,
    ) -> LLVMValueRef {
        // SAFETY: the type belongs to this context.
        unsafe {
            LLVMGetInlineAsm(
                function_type,
                template.as_ptr().cast(),
                template.len(),
                constraints.as_ptr().cast(),
                constraints.len(),
                1,
                0,
                LLVMInlineAsmDialect::LLVMInlineAsmDialectATT,
                0,
            )
        }
    }

    /// A floating-point constant.
    pub(crate) fn const_real(&self, ty: LLVMTypeRef, value: f64) -> LLVMValueRef {
        // SAFETY: type belongs to this emitter's context.
        unsafe { LLVMConstReal(ty, value) }
    }

    /// The LLVM type of a value produced by this emitter.
    pub(crate) fn value_type(&self, value: LLVMValueRef) -> LLVMTypeRef {
        // SAFETY: the value belongs to this emitter's module.
        unsafe { LLVMTypeOf(value) }
    }

    /// Emits a binary operation.
    pub(crate) fn binary(
        &self,
        opcode: Opcode,
        lhs: LLVMValueRef,
        rhs: LLVMValueRef,
    ) -> LLVMValueRef {
        // SAFETY: all values belong to this emitter's module.
        unsafe {
            match opcode {
                Opcode::Add => LLVMBuildAdd(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::Sub => LLVMBuildSub(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::Mul => LLVMBuildMul(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::SDiv => LLVMBuildSDiv(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::UDiv => LLVMBuildUDiv(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::SRem => LLVMBuildSRem(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::URem => LLVMBuildURem(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::And => LLVMBuildAnd(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::Or => LLVMBuildOr(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::Xor => LLVMBuildXor(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::Shl => LLVMBuildShl(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::LShr => LLVMBuildLShr(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::AShr => LLVMBuildAShr(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::FAdd => LLVMBuildFAdd(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::FSub => LLVMBuildFSub(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::FMul => LLVMBuildFMul(self.builder, lhs, rhs, c"".as_ptr()),
                Opcode::FDiv => LLVMBuildFDiv(self.builder, lhs, rhs, c"".as_ptr()),
            }
        }
    }

    /// Emits arithmetic negation.
    pub(crate) fn neg(&self, value: LLVMValueRef) -> LLVMValueRef {
        // SAFETY: the value belongs to this emitter's module.
        unsafe { LLVMBuildNeg(self.builder, value, c"".as_ptr()) }
    }

    /// Emits floating-point negation.
    pub(crate) fn fneg(&self, value: LLVMValueRef) -> LLVMValueRef {
        // SAFETY: the value belongs to this emitter's module.
        unsafe { LLVMBuildFNeg(self.builder, value, c"".as_ptr()) }
    }

    /// Emits bitwise negation.
    pub(crate) fn not(&self, value: LLVMValueRef) -> LLVMValueRef {
        // SAFETY: the value belongs to this emitter's module.
        unsafe { LLVMBuildNot(self.builder, value, c"".as_ptr()) }
    }

    /// Emits an integer comparison.
    pub(crate) fn icmp(
        &self,
        predicate: LLVMIntPredicate,
        lhs: LLVMValueRef,
        rhs: LLVMValueRef,
    ) -> LLVMValueRef {
        // SAFETY: all values belong to this emitter's module.
        unsafe { LLVMBuildICmp(self.builder, predicate, lhs, rhs, c"".as_ptr()) }
    }

    /// Emits a floating-point comparison.
    pub(crate) fn fcmp(
        &self,
        predicate: LLVMRealPredicate,
        lhs: LLVMValueRef,
        rhs: LLVMValueRef,
    ) -> LLVMValueRef {
        // SAFETY: all values belong to this emitter's module.
        unsafe { LLVMBuildFCmp(self.builder, predicate, lhs, rhs, c"".as_ptr()) }
    }

    /// Emits a sign extension.
    pub(crate) fn sext(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: value and type belong to this emitter.
        unsafe { LLVMBuildSExt(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a zero extension.
    pub(crate) fn zext(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: value and type belong to this emitter.
        unsafe { LLVMBuildZExt(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a truncation.
    pub(crate) fn trunc(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: value and type belong to this emitter.
        unsafe { LLVMBuildTrunc(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a signed integer to floating-point conversion.
    pub(crate) fn si_to_fp(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: value and type belong to this emitter.
        unsafe { LLVMBuildSIToFP(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits an unsigned integer to floating-point conversion.
    pub(crate) fn ui_to_fp(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: value and type belong to this emitter.
        unsafe { LLVMBuildUIToFP(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a floating-point to signed integer conversion.
    pub(crate) fn fp_to_si(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: value and type belong to this emitter.
        unsafe { LLVMBuildFPToSI(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a floating-point to unsigned integer conversion.
    pub(crate) fn fp_to_ui(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: value and type belong to this emitter.
        unsafe { LLVMBuildFPToUI(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a floating-point extension.
    pub(crate) fn fp_ext(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: value and type belong to this emitter.
        unsafe { LLVMBuildFPExt(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits a floating-point truncation.
    pub(crate) fn fp_trunc(&self, value: LLVMValueRef, to: LLVMTypeRef) -> LLVMValueRef {
        // SAFETY: value and type belong to this emitter.
        unsafe { LLVMBuildFPTrunc(self.builder, value, to, c"".as_ptr()) }
    }

    /// Emits the module as PTX assembly and returns its bytes.
    ///
    /// # Errors
    ///
    /// Returns [`Backend`] when codegen or emission fails.
    pub(crate) fn emit_ptx(&self) -> Result<Vec<u8>, CodegenError> {
        // SAFETY: all handles belong to this emitter; recovered buffers and
        // messages are disposed on both paths.
        unsafe {
            let mut error: *mut c_char = std::ptr::null_mut();
            let mut buffer: LLVMMemoryBufferRef = std::ptr::null_mut();
            let failed = LLVMTargetMachineEmitToMemoryBuffer(
                self.machine,
                self.module,
                LLVMCodeGenFileType::LLVMAssemblyFile,
                &mut error,
                &mut buffer,
            );
            if failed != 0 {
                return Err(backend_error(
                    "<module>",
                    take_message(error, "PTX emission failed"),
                ));
            }
            if buffer.is_null() {
                return Err(backend_error(
                    "<module>",
                    "LLVM returned an empty PTX buffer",
                ));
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
        // SAFETY: the handles are owned by this emitter and dropped once, in
        // the order LLVM expects (builder, module, machine, context).
        unsafe {
            LLVMDisposeBuilder(self.builder);
            LLVMDisposeModule(self.module);
            LLVMDisposeTargetMachine(self.machine);
            LLVMContextDispose(self.context);
        }
    }
}

/// Binary operation selectors supported by the device lowering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opcode {
    /// Integer addition.
    Add,
    /// Integer subtraction.
    Sub,
    /// Integer multiplication.
    Mul,
    /// Signed integer division.
    SDiv,
    /// Unsigned integer division.
    UDiv,
    /// Signed integer remainder.
    SRem,
    /// Unsigned integer remainder.
    URem,
    /// Bitwise and.
    And,
    /// Bitwise or.
    Or,
    /// Bitwise xor.
    Xor,
    /// Shift left.
    Shl,
    /// Logical shift right.
    LShr,
    /// Arithmetic shift right.
    AShr,
    /// Floating-point addition.
    FAdd,
    /// Floating-point subtraction.
    FSub,
    /// Floating-point multiplication.
    FMul,
    /// Floating-point division.
    FDiv,
}

/// Builds a backend error for one instance.
pub(crate) fn backend_error(instance: &str, detail: impl Into<String>) -> CodegenError {
    Backend {
        backend: BACKEND,
        instance: instance.to_owned(),
        detail: detail.into(),
    }
}

/// Takes ownership of an LLVM error message and frees it.
///
/// # Safety
///
/// `error` must be null or a message returned by an LLVM API that transfers
/// ownership to the caller; it is freed exactly once here.
unsafe fn take_message(error: *mut c_char, fallback: &str) -> String {
    if error.is_null() {
        return fallback.to_owned();
    }
    // SAFETY: guaranteed by the caller per this function's contract.
    let text = unsafe { CStr::from_ptr(error) }
        .to_string_lossy()
        .into_owned();
    // SAFETY: the message came from LLVM and is owned by us.
    unsafe { LLVMDisposeMessage(error) };
    text
}

#[cfg(test)]
mod tests {
    use super::Emitter;

    #[test]
    fn ptx_emission_carries_the_requested_architecture() {
        let emitter = Emitter::new("sm_80").expect("NVPTX target machine");
        let void = emitter.void_type();
        let function_type = emitter.function_type(void, &[]);
        let function = emitter
            .declare_function("probe", function_type, true, true)
            .expect("kernel function");
        let block = emitter.append_block(function, "entry");
        emitter.position_at_end(block);
        emitter.ret_void();
        let ptx =
            String::from_utf8(emitter.emit_ptx().expect("PTX emission")).expect("PTX is UTF-8");
        assert!(ptx.contains(".version"), "missing .version: {ptx}");
        assert!(ptx.contains(".target sm_80"), "missing .target: {ptx}");
        assert!(
            ptx.contains(".visible .entry probe"),
            "missing kernel entry: {ptx}"
        );
    }
}
