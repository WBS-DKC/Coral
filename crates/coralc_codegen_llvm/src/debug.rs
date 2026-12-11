//! Debug-information basis: one compile unit, a file, and one subprogram per
//! emitted function.
//!
//! This is the D7 foundation, not final source-level debugging: statements
//! carry no line locations yet, so every subprogram is attributed to line 0 of
//! a placeholder file. The compile unit uses the DWARF Rust language code
//! because Coral has no registered code of its own; the producer string names
//! `coralc` so tooling can tell the difference.
//!
//! On ELF and Mach-O targets LLVM turns this metadata into DWARF sections; on
//! COFF it produces CodeView records. Whether sections survive is what the
//! backend tests assert.

use std::collections::HashMap;
use std::ffi::c_uint;

use llvm_sys::LLVMModuleFlagBehavior;
use llvm_sys::core::{
    LLVMAddModuleFlag, LLVMAddNamedMetadataOperand, LLVMConstInt, LLVMInt32TypeInContext,
    LLVMMetadataAsValue, LLVMValueAsMetadata,
};
use llvm_sys::debuginfo::{
    LLVMCreateDIBuilder, LLVMDIBuilderCreateBasicType, LLVMDIBuilderCreateCompileUnit,
    LLVMDIBuilderCreateFile, LLVMDIBuilderCreateFunction, LLVMDIBuilderCreatePointerType,
    LLVMDIBuilderCreateSubroutineType, LLVMDIBuilderCreateUnspecifiedType, LLVMDIBuilderFinalize,
    LLVMDIFlagZero, LLVMDWARFEmissionKind, LLVMDWARFSourceLanguage, LLVMDisposeDIBuilder,
    LLVMSetSubprogram,
};
use llvm_sys::prelude::{
    LLVMContextRef, LLVMDIBuilderRef, LLVMMetadataRef, LLVMModuleRef, LLVMValueRef,
};

/// DWARF type encodings (`DW_ATE_*`) the basis uses.
const DW_ATE_BOOLEAN: c_uint = 0x02;
const DW_ATE_FLOAT: c_uint = 0x04;
const DW_ATE_SIGNED: c_uint = 0x05;
const DW_ATE_UNSIGNED: c_uint = 0x07;
const DW_ATE_UTF: c_uint = 0x10;

/// The DWARF version of the debug-info metadata format, not of DWARF itself.
const DEBUG_INFO_VERSION: u64 = 3;

/// Scalar type shape handed to the debug builder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DiType {
    /// `bool`, one byte.
    Bool,
    /// `char`, a 32-bit code point.
    Char,
    /// Integer of the given width and signedness.
    Int {
        /// Width in bits.
        bits: u32,
        /// Whether the value is signed.
        signed: bool,
    },
    /// IEEE 754 float of the given width.
    Float {
        /// Width in bits.
        bits: u32,
    },
    /// Opaque machine pointer.
    Pointer,
}

/// Owner of the DI builder, compile unit and file metadata.
pub(crate) struct DebugBuilder {
    builder: LLVMDIBuilderRef,
    context: LLVMContextRef,
    file: LLVMMetadataRef,
    compile_unit: LLVMMetadataRef,
    void_type: LLVMMetadataRef,
    pointer_width: u32,
    /// Cached basic types by shape.
    types: HashMap<DiType, LLVMMetadataRef>,
}

impl DebugBuilder {
    /// Creates the DI builder with the single compile unit of this module.
    pub(crate) fn new(context: LLVMContextRef, module: LLVMModuleRef, pointer_width: u32) -> Self {
        // SAFETY: the module outlives the builder, which the emitter
        // guarantees; all strings are static and lengths match.
        unsafe {
            let builder = LLVMCreateDIBuilder(module);
            let file = LLVMDIBuilderCreateFile(builder, c"coral".as_ptr(), 5, c"".as_ptr(), 0);
            let compile_unit = LLVMDIBuilderCreateCompileUnit(
                builder,
                LLVMDWARFSourceLanguage::LLVMDWARFSourceLanguageRust,
                file,
                c"coralc".as_ptr(),
                6,
                1,
                c"".as_ptr(),
                0,
                0,
                c"".as_ptr(),
                0,
                LLVMDWARFEmissionKind::LLVMDWARFEmissionKindFull,
                0,
                1,
                0,
                c"".as_ptr(),
                0,
                c"".as_ptr(),
                0,
            );
            let void_type = LLVMDIBuilderCreateUnspecifiedType(builder, c"void".as_ptr(), 4);
            Self {
                builder,
                context,
                file,
                compile_unit,
                void_type,
                pointer_width,
                types: HashMap::new(),
            }
        }
    }

    /// Attaches the compile unit and the debug-info format flag to a module.
    pub(crate) fn attach_module_flags(&self, module: LLVMModuleRef) {
        // SAFETY: module and metadata belong to the same context.
        unsafe {
            LLVMAddNamedMetadataOperand(
                module,
                c"llvm.dbg.cu".as_ptr(),
                LLVMMetadataAsValue(self.context, self.compile_unit),
            );
            let value = LLVMConstInt(LLVMInt32TypeInContext(self.context), DEBUG_INFO_VERSION, 0);
            LLVMAddModuleFlag(
                module,
                LLVMModuleFlagBehavior::LLVMModuleFlagBehaviorWarning,
                c"Debug Info Version".as_ptr(),
                18,
                LLVMValueAsMetadata(value),
            );
        }
    }

    /// Creates the subprogram of one function and binds it to the metadata.
    pub(crate) fn attach_function(
        &mut self,
        function: LLVMValueRef,
        name: &str,
        linkage_name: &str,
        ret: Option<DiType>,
        params: &[DiType],
    ) {
        let mut parts = Vec::with_capacity(params.len() + 1);
        parts.push(match ret {
            Some(ty) => self.di_type(ty),
            None => self.void_type,
        });
        for param in params {
            parts.push(self.di_type(*param));
        }
        // SAFETY: every metadata handle belongs to this builder's context and
        // the strings stay alive across the calls.
        unsafe {
            let signature = LLVMDIBuilderCreateSubroutineType(
                self.builder,
                self.file,
                parts.as_mut_ptr(),
                parts.len() as c_uint,
                LLVMDIFlagZero,
            );
            let subprogram = LLVMDIBuilderCreateFunction(
                self.builder,
                self.compile_unit,
                name.as_ptr().cast(),
                name.len(),
                linkage_name.as_ptr().cast(),
                linkage_name.len(),
                self.file,
                0,
                signature,
                0,
                1,
                0,
                LLVMDIFlagZero,
                1,
            );
            LLVMSetSubprogram(function, subprogram);
        }
    }

    /// Finishes the metadata and releases the builder.
    pub(crate) fn finalize(self) {
        // SAFETY: the builder is consumed by value, so it is finalized and
        // disposed exactly once.
        unsafe {
            LLVMDIBuilderFinalize(self.builder);
            LLVMDisposeDIBuilder(self.builder);
        }
    }

    /// Returns the cached DI type of one scalar shape.
    fn di_type(&mut self, ty: DiType) -> LLVMMetadataRef {
        if let Some(cached) = self.types.get(&ty) {
            return *cached;
        }
        let created = self.create_di_type(ty);
        self.types.insert(ty, created);
        created
    }

    fn create_di_type(&mut self, ty: DiType) -> LLVMMetadataRef {
        // SAFETY: every metadata node is created through this builder's
        // context; the strings are `'static` and lengths match.
        unsafe {
            match ty {
                DiType::Bool => LLVMDIBuilderCreateBasicType(
                    self.builder,
                    c"bool".as_ptr(),
                    4,
                    8,
                    DW_ATE_BOOLEAN,
                    0,
                ),
                DiType::Char => LLVMDIBuilderCreateBasicType(
                    self.builder,
                    c"char".as_ptr(),
                    4,
                    32,
                    DW_ATE_UTF,
                    0,
                ),
                DiType::Int { bits, signed } => {
                    let (name, encoding) = match (bits, signed) {
                        (8, true) => (c"i8", DW_ATE_SIGNED),
                        (16, true) => (c"i16", DW_ATE_SIGNED),
                        (32, true) => (c"i32", DW_ATE_SIGNED),
                        (64, true) => (c"i64", DW_ATE_SIGNED),
                        (8, false) => (c"u8", DW_ATE_UNSIGNED),
                        (16, false) => (c"u16", DW_ATE_UNSIGNED),
                        (32, false) => (c"u32", DW_ATE_UNSIGNED),
                        _ => (c"u64", DW_ATE_UNSIGNED),
                    };
                    let name = name.to_bytes();
                    LLVMDIBuilderCreateBasicType(
                        self.builder,
                        name.as_ptr().cast(),
                        name.len(),
                        u64::from(bits),
                        encoding,
                        0,
                    )
                }
                DiType::Float { bits } => {
                    let (name, size) = if bits == 32 {
                        (c"f32".to_bytes(), 32)
                    } else {
                        (c"f64".to_bytes(), 64)
                    };
                    LLVMDIBuilderCreateBasicType(
                        self.builder,
                        name.as_ptr().cast(),
                        name.len(),
                        size,
                        DW_ATE_FLOAT,
                        0,
                    )
                }
                DiType::Pointer => {
                    let target = LLVMDIBuilderCreateBasicType(
                        self.builder,
                        c"u8".as_ptr(),
                        2,
                        8,
                        DW_ATE_UNSIGNED,
                        0,
                    );
                    LLVMDIBuilderCreatePointerType(
                        self.builder,
                        target,
                        u64::from(self.pointer_width),
                        self.pointer_width,
                        0,
                        c"ptr".as_ptr(),
                        3,
                    )
                }
            }
        }
    }
}
