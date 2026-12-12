//! Lowering of device MonoMIR instances to an LLVM NVPTX module and PTX text.
//!
//! One LLVM function is produced per selected instance: kernels become PTX
//! entries through the `nvptx_kernel` attribute, helpers get internal linkage.
//! Every scalar local becomes an `alloca` slot in the entry block; reads load
//! and writes store, and the backend's optimizers promote the slots to SSA
//! registers before PTX emission. The structure mirrors the CPU LLVM backend
//! (design §11.2) so both lowerings of one MonoMIR stay comparable.
//!
//! Compile-time information that carries no machine meaning — `StorageLive`,
//! `StorageDead`, tag checks and `trust` claims — is dropped here because tag
//! analysis already proved the program correct (design §7.4).

use std::collections::BTreeSet;

use coralc_ast::expressions::{BinaryOpKind, UnaryOpKind};
use coralc_codegen::CodegenError;
use coralc_codegen::abi::bitwise_copyable;
use coralc_codegen::literals::{
    fits_signed, fits_unsigned, invalid_constant, parse_float, parse_int, parse_uint,
};
use coralc_codegen::symbols::mangle;
use coralc_device::Family;
use coralc_mir::{
    BlockId, Body, Callee, DropKind, Local, Operand, Place, Projection, Rvalue, Statement,
    StatementKind, Terminator, TerminatorKind,
};
use coralc_mono::{Instance, MonoOutput};
use coralc_typeck::{CheckOutput, FloatTy, GenericArgTy, IntTy, Ty, UintTy};
use llvm_sys::prelude::{LLVMBasicBlockRef, LLVMTypeRef, LLVMValueRef};
use llvm_sys::{LLVMIntPredicate, LLVMRealPredicate};

use crate::llvm::{Emitter, Opcode, backend_error};
use crate::{DeviceFormat, DeviceImage, PtxOptions, select};

/// Compiles the device instances into one PTX image.
///
/// # Errors
///
/// Returns [`CodegenError`] for the first instance that cannot be lowered or
/// when LLVM fails to emit the module.
pub(crate) fn compile(
    output: &MonoOutput,
    checked: &CheckOutput,
    options: &PtxOptions,
) -> Result<DeviceImage, CodegenError> {
    let selected = select(output, checked, Family::Cuda)?;
    let mut emitter = Emitter::new(&options.cpu)?;
    let mut kernels = Vec::new();
    let mut device_functions = Vec::new();
    let mut seen = BTreeSet::new();
    for (index, instance) in selected.instances.iter().enumerate() {
        let is_kernel = selected.kernels.contains(&index);
        let symbol = mangle(&instance.symbol);
        if !seen.insert(symbol.clone()) {
            return Err(backend_error(
                &instance.symbol,
                format!("mangled symbol `{symbol}` is not unique in the device module"),
            ));
        }
        lower_instance(&mut emitter, instance, &selected.instances, is_kernel)?;
        if is_kernel {
            kernels.push(symbol);
        } else {
            device_functions.push(symbol);
        }
    }
    let bytes = emitter.emit_ptx()?;
    Ok(DeviceImage {
        format: DeviceFormat::Ptx,
        bytes,
        kernels,
        device_functions,
    })
}

/// LLVM types of a lowered body: parameters in order and the return type
/// (`None` for unit).
struct Signature {
    params: Vec<(Local, ParamType)>,
    ret: Option<LLVMTypeRef>,
}

/// Machine type of one Coral parameter.
#[derive(Clone)]
enum ParamType {
    /// One scalar LLVM parameter.
    Scalar(LLVMTypeRef),
    /// `&gpu::DeviceSlice<T>`: two LLVM parameters, element pointer and
    /// element count (the host launcher passes one argument cell each).
    Slice {
        /// Element type of the slice.
        element: Ty,
    },
}

/// LLVM signature of a lowered body.
fn signature_of(emitter: &Emitter, body: &Body) -> Result<Signature, CodegenError> {
    let mut params = Vec::with_capacity(body.arg_count);
    for index in 1..=body.arg_count {
        let Some(local) = body.locals.get(index) else {
            continue;
        };
        if let Some(element) = device_slice_element(&local.ty) {
            params.push((index, ParamType::Slice { element }));
        } else if let Some(llvm) = scalar_llvm_type(emitter, &local.ty)? {
            params.push((index, ParamType::Scalar(llvm)));
        }
    }
    let ret = match body.locals.first() {
        Some(local) => scalar_llvm_type(emitter, &local.ty)?,
        None => None,
    };
    Ok(Signature { params, ret })
}

/// LLVM parameter types of a signature, with slice parameters expanded to
/// `(pointer, i64)` pairs.
fn param_llvm_types(
    emitter: &Emitter,
    signature: &Signature,
) -> Result<Vec<LLVMTypeRef>, CodegenError> {
    let mut types = Vec::with_capacity(signature.params.len());
    for (_, param) in &signature.params {
        match param {
            ParamType::Scalar(llvm) => types.push(*llvm),
            ParamType::Slice { .. } => {
                types.push(emitter.ptr_type());
                types.push(emitter.int_type(64)?);
            }
        }
    }
    Ok(types)
}

/// LLVM type of a scalar device local; `None` for unit.
fn scalar_llvm_type(emitter: &Emitter, ty: &Ty) -> Result<Option<LLVMTypeRef>, CodegenError> {
    let Some(shape) = shape_of(ty) else {
        return Err(unsupported_type(ty));
    };
    if matches!(shape, Shape::Unit) {
        return Ok(None);
    }
    llvm_of_shape(emitter, shape).map(Some)
}

/// LLVM type carrying one non-unit machine shape.
fn llvm_of_shape(emitter: &Emitter, shape: Shape) -> Result<LLVMTypeRef, CodegenError> {
    Ok(match shape {
        Shape::Unit => {
            return Err(CodegenError::UnsupportedType {
                ty: "()".to_owned(),
            });
        }
        Shape::Bool => emitter.int_type(8)?,
        Shape::Int { bits, .. } => emitter.int_type(bits)?,
        Shape::Float { bits } => emitter.float_type(bits)?,
    })
}

/// Element type of a `&gpu::DeviceSlice<T>` parameter, if `ty` is one.
fn device_slice_element(ty: &Ty) -> Option<Ty> {
    let Ty::Ref { inner, .. } = ty else {
        return None;
    };
    let Ty::External { path, args } = inner.as_ref() else {
        return None;
    };
    if path.last().map(String::as_str) != Some("DeviceSlice") {
        return None;
    }
    match args.first() {
        Some(GenericArgTy::Type(element)) => Some(element.clone()),
        _ => None,
    }
}

/// Machine shape of a scalar Coral type.
#[derive(Clone, Copy)]
enum Shape {
    Unit,
    Bool,
    Int { bits: u32, signed: bool },
    Float { bits: u32 },
}

/// Shape of `ty`, or `None` when the device slice has no lowering for it.
fn shape_of(ty: &Ty) -> Option<Shape> {
    Some(match ty {
        Ty::Unit => Shape::Unit,
        Ty::Bool => Shape::Bool,
        Ty::Int(int) => Shape::Int {
            bits: match int {
                IntTy::I8 => 8,
                IntTy::I16 => 16,
                IntTy::I32 => 32,
                IntTy::I64 => 64,
                IntTy::I128 | IntTy::Isize => return None,
            },
            signed: true,
        },
        Ty::Uint(uint) => Shape::Int {
            bits: match uint {
                UintTy::U8 => 8,
                UintTy::U16 => 16,
                UintTy::U32 => 32,
                UintTy::U64 => 64,
                UintTy::U128 | UintTy::Usize => return None,
            },
            signed: false,
        },
        Ty::Float(float) => Shape::Float {
            bits: match float {
                FloatTy::F16 => return None,
                FloatTy::F32 => 32,
                FloatTy::F64 => 64,
            },
        },
        _ => return None,
    })
}

/// Width in bits and whether the shape is a float.
fn shape_bits(shape: Shape) -> (u32, bool) {
    match shape {
        Shape::Unit => (0, false),
        Shape::Bool => (8, false),
        Shape::Int { bits, .. } => (bits, false),
        Shape::Float { bits } => (bits, true),
    }
}

/// Builds the error for a type outside the device slice.
fn unsupported_type(ty: &Ty) -> CodegenError {
    CodegenError::UnsupportedType {
        ty: format!("{ty:?}"),
    }
}

/// Builds an unsupported-MIR error for `instance`.
fn unsupported(instance: &str, detail: impl Into<String>) -> CodegenError {
    CodegenError::UnsupportedMir {
        instance: instance.to_owned(),
        detail: detail.into(),
    }
}

/// PTX register-class constraint letter of one machine shape.
fn asm_constraint(shape: Shape) -> Option<char> {
    Some(match shape {
        Shape::Float { bits: 32 } => 'f',
        Shape::Float { bits: 64 } => 'd',
        Shape::Int { bits: 32, .. } => 'r',
        Shape::Int { bits: 64, .. } => 'l',
        _ => return None,
    })
}

/// Splits a slice-element projection list: an optional leading `Deref`
/// (written `(*s)[i]`) followed by exactly one `Index`.
fn split_slice_index(projections: &[Projection]) -> Option<(&Operand, &[Projection])> {
    let rest = match projections {
        [Projection::Deref, rest @ ..] => rest,
        _ => projections,
    };
    match rest {
        [Projection::Index(index), rest @ ..] => Some((index, rest)),
        _ => None,
    }
}

/// Decodes a lowercase hex byte string (MIR's intrinsic-immediate encoding).
fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for pair in hex.as_bytes().chunks_exact(2) {
        let text = std::str::from_utf8(pair).ok()?;
        bytes.push(u8::from_str_radix(text, 16).ok()?);
    }
    Some(bytes)
}

/// Lowering state of one instance.
struct Lower<'a> {
    emitter: &'a mut Emitter,
    body: &'a Body,
    locals: &'a Locals,
    instances: &'a [&'a Instance],
    blocks: &'a [LLVMBasicBlockRef],
    name: &'a str,
}

/// One alloca slot per lowered local.
struct Locals {
    slots: Vec<Option<(LLVMTypeRef, LLVMValueRef)>>,
    slices: Vec<Option<SliceSlot>>,
}

/// Storage of one `&gpu::DeviceSlice<T>` parameter local: the element
/// pointer and element count received as two expanded LLVM parameters.
struct SliceSlot {
    element: Ty,
    ptr_slot: LLVMValueRef,
    len_slot: LLVMValueRef,
}

impl Locals {
    fn slot(&self, local: Local) -> Option<(LLVMTypeRef, LLVMValueRef)> {
        self.slots.get(local).copied().flatten()
    }

    fn slice(&self, local: Local) -> Option<&SliceSlot> {
        self.slices.get(local).and_then(Option::as_ref)
    }
}

/// Lowers one monomorphized instance into an LLVM function.
fn lower_instance(
    emitter: &mut Emitter,
    instance: &Instance,
    instances: &[&Instance],
    is_kernel: bool,
) -> Result<(), CodegenError> {
    let body = &instance.body;
    let name = instance.symbol.as_str();
    if is_kernel && !matches!(body.locals.first().map(|local| &local.ty), Some(Ty::Unit)) {
        return Err(backend_error(
            name,
            "a kernel entry point must return `()` so PTX can spell it as `.entry`",
        ));
    }
    let signature = signature_of(emitter, body)?;
    let param_types = param_llvm_types(emitter, &signature)?;
    let ret_type = signature.ret.unwrap_or_else(|| emitter.void_type());
    let function_type = emitter.function_type(ret_type, &param_types);
    let function = emitter.declare_function(&mangle(name), function_type, is_kernel, is_kernel)?;

    let blocks: Vec<LLVMBasicBlockRef> = (0..body.blocks.len())
        .map(|index| emitter.append_block(function, &format!("bb{index}")))
        .collect();

    // Slots live in the entry block; every other block is dominated by it.
    let first = blocks
        .first()
        .copied()
        .ok_or_else(|| unsupported(name, "the body has no basic blocks"))?;
    emitter.position_at_end(first);
    let mut slots: Vec<Option<(LLVMTypeRef, LLVMValueRef)>> = Vec::with_capacity(body.locals.len());
    let mut slices: Vec<Option<SliceSlot>> = Vec::with_capacity(body.locals.len());
    for (index, local) in body.locals.iter().enumerate() {
        let slice_param = signature
            .params
            .iter()
            .find(|(param_local, _)| *param_local == index);
        if let Some((_, ParamType::Slice { element })) = slice_param {
            let ptr_slot = emitter.alloca(emitter.ptr_type(), &format!("local{index}.ptr"));
            let len_type = emitter.int_type(64)?;
            let len_slot = emitter.alloca(len_type, &format!("local{index}.len"));
            slots.push(None);
            slices.push(Some(SliceSlot {
                element: element.clone(),
                ptr_slot,
                len_slot,
            }));
            continue;
        }
        let Some(ty) = scalar_llvm_type(emitter, &local.ty)? else {
            slots.push(None);
            slices.push(None);
            continue;
        };
        let slot = emitter.alloca(ty, &format!("local{index}"));
        slots.push(Some((ty, slot)));
        slices.push(None);
    }
    let locals = Locals { slots, slices };
    let mut position = 0u32;
    for (local, param) in &signature.params {
        match param {
            ParamType::Scalar(ty) => {
                let value = emitter.param(function, position);
                if let Some((_, slot)) = locals.slot(*local) {
                    debug_assert_eq!(emitter.value_type(value), *ty);
                    emitter.store(value, slot);
                }
                position += 1;
            }
            ParamType::Slice { .. } => {
                let value = emitter.param(function, position);
                let length = emitter.param(function, position + 1);
                if let Some(slice) = locals.slice(*local) {
                    emitter.store(value, slice.ptr_slot);
                    emitter.store(length, slice.len_slot);
                }
                position += 2;
            }
        }
    }
    {
        let mut lower = Lower {
            emitter,
            body,
            locals: &locals,
            instances,
            blocks: &blocks,
            name,
        };
        for (index, block) in body.blocks.iter().enumerate() {
            lower.emitter.position_at_end(blocks[index]);
            for statement in &block.statements {
                lower.statement(statement)?;
            }
            let Some(terminator) = &block.terminator else {
                return Err(unsupported(
                    name,
                    format!("block {index} has no terminator"),
                ));
            };
            lower.terminator(terminator)?;
        }
    }
    Ok(())
}

impl Lower<'_> {
    fn statement(&mut self, statement: &Statement) -> Result<(), CodegenError> {
        match &statement.kind {
            StatementKind::StorageLive(_)
            | StatementKind::StorageDead(_)
            | StatementKind::Nop
            | StatementKind::TagCheck { .. }
            | StatementKind::Trust { .. } => Ok(()),
            StatementKind::SetDropFlag(flag, _) => {
                if self.needs_drop_glue() {
                    return Err(unsupported(self.name, format!("drop flag {flag}")));
                }
                // Every device local is bitwise-copyable, so the flag can never
                // enable a destructor and its update has no machine meaning.
                Ok(())
            }
            StatementKind::Await(state) => {
                Err(unsupported(self.name, format!("suspension point {state}")))
            }
            StatementKind::Assign(place, rvalue) => self.assign(place, rvalue),
        }
    }

    fn assign(&mut self, place: &Place, rvalue: &Rvalue) -> Result<(), CodegenError> {
        if self.locals.slice(place.local).is_some() {
            return self.assign_slice_element(place, rvalue);
        }
        self.reject_projections(place, "assignment")?;
        let hint = self.local_type(place.local);
        let value = self.rvalue(rvalue, hint.as_ref())?;
        let (Some((_, slot)), Some(value)) = (self.locals.slot(place.local), value) else {
            return Ok(());
        };
        self.emitter.store(value, slot);
        Ok(())
    }

    /// Stores into one element of a `&gpu::DeviceSlice<T>` parameter.
    fn assign_slice_element(&mut self, place: &Place, rvalue: &Rvalue) -> Result<(), CodegenError> {
        let Some(slice) = self.locals.slice(place.local) else {
            return Err(unsupported(self.name, "missing slice storage"));
        };
        let Some((index, rest)) = split_slice_index(&place.projections) else {
            return Err(unsupported(
                self.name,
                format!("assignment to slice local {} without an index", place.local),
            ));
        };
        if !rest.is_empty() {
            return Err(unsupported(self.name, "assignment with nested projections"));
        }
        let element = slice.element.clone();
        let element_type = llvm_of_shape(
            self.emitter,
            shape_of(&element).ok_or_else(|| unsupported_type(&element))?,
        )?;
        let index = self.slice_index(index)?;
        let ptr_slot = slice.ptr_slot;
        let value = self.rvalue(rvalue, Some(&element))?;
        let Some(value) = value else {
            return Ok(());
        };
        let ptr_type = self.emitter.ptr_type();
        let base = self.emitter.load(ptr_type, ptr_slot);
        let address = self.emitter.gep(element_type, base, &[index]);
        self.emitter.store(value, address);
        Ok(())
    }

    fn terminator(&mut self, terminator: &Terminator) -> Result<(), CodegenError> {
        match &terminator.kind {
            TerminatorKind::Goto(target) => {
                let block = self.block(*target)?;
                self.emitter.branch(block);
                Ok(())
            }
            TerminatorKind::SwitchInt {
                operand,
                targets,
                otherwise,
            } => self.switch(operand, targets, *otherwise),
            TerminatorKind::Call {
                callee,
                args,
                dest,
                target,
                unwind,
            } => self.call(callee, args, dest, *target, unwind),
            TerminatorKind::Drop { place, target } => {
                if !self.drop_is_noop(place.local) {
                    return Err(unsupported(
                        self.name,
                        format!("drop of local {} needs drop glue", place.local),
                    ));
                }
                let block = self.block(*target)?;
                self.emitter.branch(block);
                Ok(())
            }
            TerminatorKind::Return => {
                let Some((_, slot)) = self.locals.slot(self.body.return_local) else {
                    self.emitter.ret_void();
                    return Ok(());
                };
                let value = self.emitter.load(self.local_llvm_type()?, slot);
                self.emitter.ret(value);
                Ok(())
            }
            TerminatorKind::Unreachable => {
                self.emitter.unreachable();
                Ok(())
            }
        }
    }

    /// LLVM return type of the body, resolved through the return local.
    fn local_llvm_type(&self) -> Result<LLVMTypeRef, CodegenError> {
        let Some(local) = self.body.locals.first() else {
            return Err(unsupported(self.name, "the body has no return local"));
        };
        scalar_llvm_type(self.emitter, &local.ty)?
            .ok_or_else(|| unsupported(self.name, "the return local has no storage"))
    }

    fn switch(
        &mut self,
        operand: &Operand,
        targets: &[(i128, BlockId)],
        otherwise: BlockId,
    ) -> Result<(), CodegenError> {
        let hint = self.operand_type(operand);
        let scrutinee = self.operand(operand, hint.as_ref())?;
        let scrutinee_type = self.emitter.value_type(scrutinee);
        let default = self.block(otherwise)?;
        let switch = self.emitter.switch(scrutinee, default, targets.len());
        for (value, target) in targets {
            let expected = i64::try_from(*value).map_err(|_| {
                unsupported(self.name, format!("switch arm {value} exceeds 64 bits"))
            })?;
            let constant = self
                .emitter
                .const_int(scrutinee_type, expected.cast_unsigned(), true);
            let block = self.block(*target)?;
            self.emitter.switch_case(switch, constant, block);
        }
        Ok(())
    }

    fn call(
        &mut self,
        callee: &Callee,
        args: &[Operand],
        dest: &Place,
        next: BlockId,
        unwind: &Option<BlockId>,
    ) -> Result<(), CodegenError> {
        if unwind.is_some() {
            return Err(unsupported(self.name, "unwind edges"));
        }
        self.reject_projections(dest, "call destination")?;
        if let Callee::Intrinsic(name) = callee {
            return self.intrinsic(name, args, dest, next);
        }
        let instance = match callee {
            Callee::Function { .. } => self.resolve(callee)?,
            _ => {
                return Err(unsupported(
                    self.name,
                    "device code may only call `#[device]` functions",
                ));
            }
        };
        let Some(instance) = instance else {
            return Err(unsupported(
                self.name,
                "call target has no device instance in this build",
            ));
        };
        let signature = signature_of(self.emitter, &instance.body)?;
        let symbol = mangle(&instance.symbol);
        let param_types = param_llvm_types(self.emitter, &signature)?;
        let ret_type = signature.ret.unwrap_or_else(|| self.emitter.void_type());
        let function_type = self.emitter.function_type(ret_type, &param_types);
        let function = self
            .emitter
            .declare_function(&symbol, function_type, false, false)?;
        let hints = parameter_types(&instance.body);
        let mut values = Vec::with_capacity(args.len());
        for (position, arg) in args.iter().enumerate() {
            let hint = hints.get(position).and_then(|hint| hint.as_ref());
            if let Operand::Copy(place) | Operand::Move(place) = arg
                && place.projections.is_empty()
                && let Some(slice) = self.locals.slice(place.local)
            {
                let ptr_type = self.emitter.ptr_type();
                values.push(self.emitter.load(ptr_type, slice.ptr_slot));
                let len_type = self.emitter.int_type(64)?;
                values.push(self.emitter.load(len_type, slice.len_slot));
                continue;
            }
            values.push(self.operand(arg, hint)?);
        }
        let call = self.emitter.call(function_type, function, &values);
        if let (Some((_, slot)), true) = (self.locals.slot(dest.local), signature.ret.is_some()) {
            self.emitter.store(call, slot);
        }
        let block = self.block(next)?;
        self.emitter.branch(block);
        Ok(())
    }

    /// Finds the device instance a `Callee::Function` refers to.
    fn resolve(&self, callee: &Callee) -> Result<Option<&Instance>, CodegenError> {
        let Callee::Function {
            module,
            name,
            type_args,
            ..
        } = callee
        else {
            return Err(unsupported(self.name, "callee is not a function item"));
        };
        Ok(self.instances.iter().copied().find(|instance| {
            &instance.body.module == module
                && &instance.body.name == name
                && (type_args.is_empty() || instance.key.types == *type_args)
        }))
    }

    /// Lowers an intrinsic encoded by MIR: execution-model builtins as
    /// `thread::<name>[:<immediate>...]` (draft §10.1) and device inline
    /// assembly as `asm::<out|none>::<hex(template literal text)>` (§10.6).
    ///
    /// Axis and fence immediates were validated by the type checker, so an
    /// unrecognized encoding here is an internal error. Fence memory orders
    /// all lower to a full fence of the requested scope: PTX `membar` takes
    /// no order operand, and the stronger fence satisfies weaker orders.
    fn intrinsic(
        &mut self,
        name: &str,
        args: &[Operand],
        dest: &Place,
        next: BlockId,
    ) -> Result<(), CodegenError> {
        if let Some(encoded) = name.strip_prefix("asm::") {
            return self.inline_asm(encoded, args, dest, next);
        }
        let rest = name
            .strip_prefix("thread::")
            .ok_or_else(|| unsupported(self.name, format!("unknown intrinsic `{name}`")))?;
        let mut parts = rest.split(':');
        let builtin = parts.next().unwrap_or_default();
        match builtin {
            "sync" => {
                // LLVM 21 dropped `llvm.nvvm.barrier0`; the documented
                // replacement is an all-thread aligned CTA barrier with a
                // zero count. `bar.sync 0` is the PTX form.
                let void = self.emitter.void_type();
                let count = self.emitter.int_type(32)?;
                let function_type = self.emitter.function_type(void, &[count]);
                let function = self
                    .emitter
                    .declare_intrinsic("llvm.nvvm.barrier.cta.sync.aligned.all", function_type)?;
                let zero = self.emitter.const_int(count, 0, false);
                self.emitter.call(function_type, function, &[zero]);
            }
            "fence" => {
                let scope = parts.next().unwrap_or_default();
                let intrinsic = match scope {
                    "Workgroup" => "llvm.nvvm.membar.cta",
                    "Device" => "llvm.nvvm.membar.gl",
                    "System" => "llvm.nvvm.membar.sys",
                    other => {
                        return Err(unsupported(
                            self.name,
                            format!("fence scope `{other}` has no device lowering"),
                        ));
                    }
                };
                let void = self.emitter.void_type();
                self.intrinsic_call(intrinsic, void)?;
            }
            "global_id" | "local_id" | "block_id" | "block_dim" | "grid_dim" => {
                let axis = parts
                    .next()
                    .and_then(|axis| axis.parse::<usize>().ok())
                    .filter(|axis| *axis < 3)
                    .ok_or_else(|| {
                        unsupported(self.name, format!("intrinsic `{name}` has no valid axis"))
                    })?;
                let suffix = ["x", "y", "z"][axis];
                let value = match builtin {
                    "local_id" => self.read_sreg(&format!("tid.{suffix}"))?,
                    "block_dim" => self.read_sreg(&format!("ntid.{suffix}"))?,
                    "block_id" => self.read_sreg(&format!("ctaid.{suffix}"))?,
                    "grid_dim" => self.read_sreg(&format!("nctaid.{suffix}"))?,
                    _ => {
                        let tid = self.read_sreg(&format!("tid.{suffix}"))?;
                        let block_dim = self.read_sreg(&format!("ntid.{suffix}"))?;
                        let block_id = self.read_sreg(&format!("ctaid.{suffix}"))?;
                        let base = self.emitter.binary(Opcode::Mul, block_id, block_dim);
                        self.emitter.binary(Opcode::Add, base, tid)
                    }
                };
                if let Some((_, slot)) = self.locals.slot(dest.local) {
                    self.emitter.store(value, slot);
                }
            }
            other => {
                return Err(unsupported(
                    self.name,
                    format!("unknown device intrinsic `thread::{other}`"),
                ));
            }
        }
        let block = self.block(next)?;
        self.emitter.branch(block);
        Ok(())
    }

    /// Lowers one device `asm!` call (draft §10.6).
    ///
    /// The template is the source literal text unescaped with the ordinary
    /// string rules, handed to LLVM verbatim. The output operand, when
    /// present, becomes `$0` and inputs follow in source order, matching the
    /// constraint string. The type checker restricted classes to `reg`.
    fn inline_asm(
        &mut self,
        encoded: &str,
        args: &[Operand],
        dest: &Place,
        next: BlockId,
    ) -> Result<(), CodegenError> {
        let (kind, hex) = encoded.split_once("::").ok_or_else(|| {
            unsupported(
                self.name,
                format!("malformed inline-asm intrinsic `asm::{encoded}`"),
            )
        })?;
        let has_out = match kind {
            "out" => true,
            "none" => false,
            other => {
                return Err(unsupported(
                    self.name,
                    format!("unknown inline-asm result kind `{other}`"),
                ));
            }
        };
        let bytes = hex_decode(hex)
            .ok_or_else(|| unsupported(self.name, "inline-asm template is not valid hex"))?;
        let literal = String::from_utf8(bytes)
            .map_err(|_| unsupported(self.name, "inline-asm template literal is not UTF-8"))?;
        let template_bytes = coralc_codegen::literals::string_bytes(self.name, &literal)?;
        let template = String::from_utf8(template_bytes)
            .map_err(|_| unsupported(self.name, "inline-asm template escapes are not UTF-8"))?;
        let mut constraints = String::new();
        let mut input_types = Vec::with_capacity(args.len());
        let mut values = Vec::with_capacity(args.len());
        for (position, arg) in args.iter().enumerate() {
            let ty = self.operand_type(arg).ok_or_else(|| {
                unsupported(self.name, format!("inline-asm input {position} is untyped"))
            })?;
            let shape = shape_of(&ty).ok_or_else(|| unsupported_type(&ty))?;
            let letter = asm_constraint(shape).ok_or_else(|| {
                unsupported(
                    self.name,
                    format!("inline-asm operand type `{ty:?}` has no register class"),
                )
            })?;
            if !constraints.is_empty() || has_out {
                constraints.push(',');
            }
            constraints.push(letter);
            input_types.push(llvm_of_shape(self.emitter, shape)?);
            values.push(self.operand(arg, Some(&ty))?);
        }
        let ret_type = if has_out {
            let ty = self
                .local_type(dest.local)
                .ok_or_else(|| unsupported(self.name, "inline-asm output has no destination"))?;
            let shape = shape_of(&ty).ok_or_else(|| unsupported_type(&ty))?;
            let letter = asm_constraint(shape).ok_or_else(|| {
                unsupported(
                    self.name,
                    format!("inline-asm output type `{ty:?}` has no register class"),
                )
            })?;
            constraints.insert(0, letter);
            constraints.insert(0, '=');
            llvm_of_shape(self.emitter, shape)?
        } else {
            self.emitter.void_type()
        };
        let function_type = self.emitter.function_type(ret_type, &input_types);
        let assembly = self
            .emitter
            .inline_asm(function_type, &template, &constraints);
        let result = self.emitter.call(function_type, assembly, &values);
        if has_out && let Some((_, slot)) = self.locals.slot(dest.local) {
            self.emitter.store(result, slot);
        }
        let block = self.block(next)?;
        self.emitter.branch(block);
        Ok(())
    }

    /// Calls a no-argument LLVM intrinsic.
    fn intrinsic_call(
        &mut self,
        name: &str,
        ret: LLVMTypeRef,
    ) -> Result<LLVMValueRef, CodegenError> {
        let function_type = self.emitter.function_type(ret, &[]);
        let function = self.emitter.declare_intrinsic(name, function_type)?;
        Ok(self.emitter.call(function_type, function, &[]))
    }

    /// Reads one NVVM special register (`llvm.nvvm.read.ptx.sreg.<name>`).
    fn read_sreg(&mut self, register: &str) -> Result<LLVMValueRef, CodegenError> {
        let value_type = self.emitter.int_type(32)?;
        self.intrinsic_call(&format!("llvm.nvvm.read.ptx.sreg.{register}"), value_type)
    }

    fn block(&self, index: BlockId) -> Result<LLVMBasicBlockRef, CodegenError> {
        self.blocks
            .get(index)
            .copied()
            .ok_or_else(|| unsupported(self.name, format!("missing block {index}")))
    }

    fn rvalue(
        &mut self,
        rvalue: &Rvalue,
        hint: Option<&Ty>,
    ) -> Result<Option<LLVMValueRef>, CodegenError> {
        match rvalue {
            Rvalue::Use(operand) => self.operand(operand, hint).map(Some),
            Rvalue::Copy(place) | Rvalue::Move(place) => self.place(place).map(Some),
            Rvalue::BinaryOp(op, lhs, rhs) => {
                let ty = self
                    .operand_type(lhs)
                    .or_else(|| self.operand_type(rhs))
                    .or_else(|| hint.cloned())
                    .ok_or_else(|| unsupported(self.name, format!("untyped binary {op:?}")))?;
                let left = self.operand(lhs, Some(&ty))?;
                let right = self.operand(rhs, Some(&ty))?;
                self.binary(*op, left, right, &ty).map(Some)
            }
            Rvalue::UnaryOp(op, operand) => {
                let ty = self
                    .operand_type(operand)
                    .or_else(|| hint.cloned())
                    .ok_or_else(|| unsupported(self.name, format!("untyped unary {op:?}")))?;
                let value = self.operand(operand, Some(&ty))?;
                self.unary(*op, value, &ty).map(Some)
            }
            Rvalue::Cast(operand, ty) => {
                let source = self.operand_type(operand).unwrap_or_else(|| ty.clone());
                let value = self.operand(operand, Some(&source))?;
                self.cast(value, &source, ty).map(Some)
            }
            Rvalue::Ref(_, mutability) => Err(unsupported(
                self.name,
                format!("{mutability:?} borrow of a place"),
            )),
            Rvalue::Aggregate(kind, _) => {
                Err(unsupported(self.name, format!("aggregate {kind:?}")))
            }
            Rvalue::Len(place) => {
                let Some(slice) = place
                    .projections
                    .is_empty()
                    .then(|| self.locals.slice(place.local))
                    .flatten()
                else {
                    return Err(unsupported(
                        self.name,
                        format!("length of local {}", place.local),
                    ));
                };
                let len_type = self.emitter.int_type(64)?;
                let len = self.emitter.load(len_type, slice.len_slot);
                if let Some(hint) = hint {
                    let dest_type = llvm_of_shape(
                        self.emitter,
                        shape_of(hint).ok_or_else(|| unsupported_type(hint))?,
                    )?;
                    if dest_type != len_type {
                        return Ok(Some(self.emitter.trunc(len, dest_type)));
                    }
                }
                Ok(Some(len))
            }
            Rvalue::Discriminant(place) => Err(unsupported(
                self.name,
                format!("discriminant of local {}", place.local),
            )),
            Rvalue::DropFlag(flag) => {
                if self.needs_drop_glue() {
                    return Err(unsupported(self.name, format!("drop flag {flag} read")));
                }
                Ok(Some(self.emitter.const_int(
                    self.emitter.int_type(8)?,
                    0,
                    false,
                )))
            }
            Rvalue::Repeat(_, count) => {
                Err(unsupported(self.name, format!("array repeat of {count}")))
            }
            Rvalue::TensorOp(kind, _) => {
                Err(unsupported(self.name, format!("tensor operation {kind:?}")))
            }
        }
    }

    fn operand(
        &mut self,
        operand: &Operand,
        hint: Option<&Ty>,
    ) -> Result<LLVMValueRef, CodegenError> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => self.place(place),
            Operand::Constant(text) => {
                let Some(ty) = hint else {
                    return Err(CodegenError::InvalidConstant {
                        instance: self.name.to_owned(),
                        text: text.clone(),
                        ty: "unknown".to_owned(),
                    });
                };
                constant(self.emitter, text, ty, self.name)
            }
            Operand::FnRef(name) => Err(unsupported(
                self.name,
                format!("function item `{name}` used as a value"),
            )),
        }
    }

    fn place(&mut self, place: &Place) -> Result<LLVMValueRef, CodegenError> {
        if let Some(slice) = self.locals.slice(place.local) {
            let Some((index, rest)) = split_slice_index(&place.projections) else {
                return Err(unsupported(
                    self.name,
                    format!("borrow of slice local {} without an index", place.local),
                ));
            };
            if !rest.is_empty() {
                return Err(unsupported(
                    self.name,
                    "slice element with nested projections",
                ));
            }
            let element = slice.element.clone();
            let element_type = llvm_of_shape(
                self.emitter,
                shape_of(&element).ok_or_else(|| unsupported_type(&element))?,
            )?;
            let index = self.slice_index(index)?;
            let ptr_slot = slice.ptr_slot;
            let ptr_type = self.emitter.ptr_type();
            let base = self.emitter.load(ptr_type, ptr_slot);
            let address = self.emitter.gep(element_type, base, &[index]);
            return Ok(self.emitter.load(element_type, address));
        }
        self.reject_projections(place, "operand")?;
        let Some((ty, slot)) = self.locals.slot(place.local) else {
            return Err(unsupported(
                self.name,
                format!("local {} has no register storage", place.local),
            ));
        };
        Ok(self.emitter.load(ty, slot))
    }

    /// Loads a slice index operand and widens it to the i64 GEP index.
    fn slice_index(&mut self, operand: &Operand) -> Result<LLVMValueRef, CodegenError> {
        let hint = self.operand_type(operand).unwrap_or(Ty::Uint(UintTy::U32));
        let value = self.operand(operand, Some(&hint))?;
        let index_type = self.emitter.int_type(64)?;
        if self.emitter.value_type(value) == index_type {
            return Ok(value);
        }
        Ok(if matches!(hint, Ty::Int(_)) {
            self.emitter.sext(value, index_type)
        } else {
            self.emitter.zext(value, index_type)
        })
    }

    fn reject_projections(&self, place: &Place, what: &str) -> Result<(), CodegenError> {
        if place.projections.is_empty() {
            Ok(())
        } else {
            Err(unsupported(self.name, format!("{what} with projections")))
        }
    }

    fn operand_type(&self, operand: &Operand) -> Option<Ty> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) if place.projections.is_empty() => {
                self.local_type(place.local)
            }
            _ => None,
        }
    }

    fn local_type(&self, local: Local) -> Option<Ty> {
        self.body.locals.get(local).map(|local| local.ty.clone())
    }

    /// Whether any device local of this body needs a destructor.
    fn needs_drop_glue(&self) -> bool {
        self.body
            .locals
            .iter()
            .any(|local| local.drop_kind == DropKind::Drop && !bitwise_copyable(&local.ty))
    }

    /// Whether dropping `local` is a no-op.
    fn drop_is_noop(&self, local: Local) -> bool {
        self.body
            .locals
            .get(local)
            .is_none_or(|local| local.drop_kind == DropKind::Copy || !self.needs_drop_glue())
    }

    fn binary(
        &mut self,
        op: BinaryOpKind,
        lhs: LLVMValueRef,
        rhs: LLVMValueRef,
        ty: &Ty,
    ) -> Result<LLVMValueRef, CodegenError> {
        let Some(shape) = shape_of(ty) else {
            return Err(unsupported_type(ty));
        };
        let lhs_type = self.emitter.value_type(lhs);
        let rhs_type = self.emitter.value_type(rhs);
        let rhs = if rhs_type == lhs_type {
            rhs
        } else {
            self.coerce(rhs, rhs_type, lhs_type, shape, shape)?
        };
        match shape {
            Shape::Float { .. } => self.binary_float(op, lhs, rhs),
            Shape::Bool => self.binary_bool(op, lhs, rhs),
            Shape::Int { signed, .. } => self.binary_int(op, lhs, rhs, signed),
            Shape::Unit => Err(unsupported(self.name, format!("binary {op:?} on unit"))),
        }
    }

    fn binary_int(
        &mut self,
        op: BinaryOpKind,
        lhs: LLVMValueRef,
        rhs: LLVMValueRef,
        signed: bool,
    ) -> Result<LLVMValueRef, CodegenError> {
        if op.is_comparison() {
            let Some(predicate) = int_predicate(op, signed) else {
                return Err(unsupported(self.name, format!("comparison {op:?}")));
            };
            let flag = self.emitter.icmp(predicate, lhs, rhs);
            return Ok(self.bool_result(flag));
        }
        let opcode = match op {
            BinaryOpKind::Add => Opcode::Add,
            BinaryOpKind::Sub => Opcode::Sub,
            BinaryOpKind::Mul => Opcode::Mul,
            BinaryOpKind::Div if signed => Opcode::SDiv,
            BinaryOpKind::Div => Opcode::UDiv,
            BinaryOpKind::Rem if signed => Opcode::SRem,
            BinaryOpKind::Rem => Opcode::URem,
            BinaryOpKind::Shl => Opcode::Shl,
            BinaryOpKind::Shr if signed => Opcode::AShr,
            BinaryOpKind::Shr => Opcode::LShr,
            BinaryOpKind::BitAnd | BinaryOpKind::And => Opcode::And,
            BinaryOpKind::BitOr | BinaryOpKind::Or => Opcode::Or,
            BinaryOpKind::BitXor => Opcode::Xor,
            BinaryOpKind::Pow => {
                return Err(unsupported(self.name, "`**` needs a runtime helper"));
            }
            BinaryOpKind::MatMul => {
                return Err(unsupported(self.name, "`@` needs the tensor runtime"));
            }
            other => {
                return Err(unsupported(self.name, format!("integer binary {other:?}")));
            }
        };
        Ok(self.emitter.binary(opcode, lhs, rhs))
    }

    fn binary_float(
        &mut self,
        op: BinaryOpKind,
        lhs: LLVMValueRef,
        rhs: LLVMValueRef,
    ) -> Result<LLVMValueRef, CodegenError> {
        if op.is_comparison() {
            let Some(predicate) = float_predicate(op) else {
                return Err(unsupported(self.name, format!("comparison {op:?}")));
            };
            let flag = self.emitter.fcmp(predicate, lhs, rhs);
            return Ok(self.bool_result(flag));
        }
        let opcode = match op {
            BinaryOpKind::Add => Opcode::FAdd,
            BinaryOpKind::Sub => Opcode::FSub,
            BinaryOpKind::Mul => Opcode::FMul,
            BinaryOpKind::Div => Opcode::FDiv,
            other => {
                return Err(unsupported(self.name, format!("float binary {other:?}")));
            }
        };
        Ok(self.emitter.binary(opcode, lhs, rhs))
    }

    fn binary_bool(
        &mut self,
        op: BinaryOpKind,
        lhs: LLVMValueRef,
        rhs: LLVMValueRef,
    ) -> Result<LLVMValueRef, CodegenError> {
        let value = match op {
            BinaryOpKind::And => self.emitter.binary(Opcode::And, lhs, rhs),
            BinaryOpKind::Or => self.emitter.binary(Opcode::Or, lhs, rhs),
            BinaryOpKind::Eq => {
                let flag = self.emitter.icmp(LLVMIntPredicate::LLVMIntEQ, lhs, rhs);
                return Ok(self.bool_result(flag));
            }
            BinaryOpKind::Ne => {
                let flag = self.emitter.icmp(LLVMIntPredicate::LLVMIntNE, lhs, rhs);
                return Ok(self.bool_result(flag));
            }
            other => {
                return Err(unsupported(self.name, format!("bool binary {other:?}")));
            }
        };
        Ok(value)
    }

    fn unary(
        &mut self,
        op: UnaryOpKind,
        value: LLVMValueRef,
        ty: &Ty,
    ) -> Result<LLVMValueRef, CodegenError> {
        let Some(shape) = shape_of(ty) else {
            return Err(unsupported_type(ty));
        };
        match op {
            UnaryOpKind::Neg => match shape {
                Shape::Float { .. } => Ok(self.emitter.fneg(value)),
                Shape::Int { .. } => Ok(self.emitter.neg(value)),
                Shape::Unit | Shape::Bool => {
                    Err(unsupported(self.name, format!("negation of {ty:?}")))
                }
            },
            UnaryOpKind::Not => match shape {
                Shape::Bool => {
                    let one = self.emitter.const_int(self.emitter.int_type(8)?, 1, false);
                    Ok(self.emitter.binary(Opcode::Xor, value, one))
                }
                Shape::Int { .. } => Ok(self.emitter.not(value)),
                Shape::Unit | Shape::Float { .. } => {
                    Err(unsupported(self.name, format!("bitwise not of {ty:?}")))
                }
            },
            UnaryOpKind::Deref => Err(unsupported(self.name, "dereference")),
            UnaryOpKind::Ref { mutable } => Err(unsupported(
                self.name,
                format!("address-of with mutability {mutable}"),
            )),
            UnaryOpKind::Move => Err(unsupported(self.name, "move prefix")),
        }
    }

    fn cast(
        &mut self,
        value: LLVMValueRef,
        source_ty: &Ty,
        ty: &Ty,
    ) -> Result<LLVMValueRef, CodegenError> {
        let Some(target_shape) = shape_of(ty) else {
            return Err(unsupported_type(ty));
        };
        let Some(target) = scalar_llvm_type(self.emitter, ty)? else {
            return Err(unsupported_type(ty));
        };
        let Some(source_shape) = shape_of(source_ty) else {
            return Err(unsupported_type(source_ty));
        };
        let source = self.emitter.value_type(value);
        self.coerce(value, source, target, source_shape, target_shape)
    }

    /// Widens, narrows or converts between two LLVM scalar types.
    ///
    /// Widening and int→float conversions follow the source signedness
    /// (spec §3.5: sign extension, two's complement); float→int conversions
    /// follow the target signedness.
    fn coerce(
        &mut self,
        value: LLVMValueRef,
        from: LLVMTypeRef,
        to: LLVMTypeRef,
        source: Shape,
        target: Shape,
    ) -> Result<LLVMValueRef, CodegenError> {
        if from == to {
            return Ok(value);
        }
        let signed_from = matches!(source, Shape::Int { signed: true, .. });
        let signed_to = matches!(target, Shape::Int { signed: true, .. });
        let (from_bits, from_float) = shape_bits(source);
        let (to_bits, to_float) = shape_bits(target);
        if from_bits == 0 || to_bits == 0 {
            return Err(unsupported(self.name, "cast between non-scalar shapes"));
        }
        Ok(match (from_float, to_float) {
            (false, false) if to_bits > from_bits => {
                if signed_from {
                    self.emitter.sext(value, to)
                } else {
                    self.emitter.zext(value, to)
                }
            }
            (false, false) => self.emitter.trunc(value, to),
            (false, true) => {
                if signed_from {
                    self.emitter.si_to_fp(value, to)
                } else {
                    self.emitter.ui_to_fp(value, to)
                }
            }
            (true, false) => {
                if signed_to {
                    self.emitter.fp_to_si(value, to)
                } else {
                    self.emitter.fp_to_ui(value, to)
                }
            }
            (true, true) if to_bits > from_bits => self.emitter.fp_ext(value, to),
            (true, true) => self.emitter.fp_trunc(value, to),
        })
    }

    fn bool_result(&mut self, flag: LLVMValueRef) -> LLVMValueRef {
        let flag_type = self.emitter.value_type(flag);
        let bool_type = self.emitter.int_type(8).unwrap_or(flag_type);
        if flag_type == bool_type {
            return flag;
        }
        self.emitter.zext(flag, bool_type)
    }
}

/// Types of a body's parameters, indexed by argument position.
fn parameter_types(body: &Body) -> Vec<Option<Ty>> {
    body.locals
        .iter()
        .skip(1)
        .take(body.arg_count)
        .map(|local| Some(local.ty.clone()))
        .collect()
}

/// Materializes one MIR constant of a scalar device type.
fn constant(
    emitter: &Emitter,
    text: &str,
    ty: &Ty,
    instance: &str,
) -> Result<LLVMValueRef, CodegenError> {
    let Some(shape) = shape_of(ty) else {
        return Err(unsupported_type(ty));
    };
    let Some(llvm) = scalar_llvm_type(emitter, ty)? else {
        return Err(unsupported_type(ty));
    };
    let invalid = || invalid_constant(instance, text, ty);
    match shape {
        Shape::Bool => {
            let flag = match text.trim() {
                "true" => 1,
                "false" => 0,
                _ => return Err(invalid()),
            };
            Ok(emitter.const_int(llvm, flag, false))
        }
        Shape::Int { bits, signed } => {
            let value = if signed {
                let value = parse_int(text).ok_or_else(invalid)?;
                if !fits_signed(value, bits) {
                    return Err(invalid());
                }
                value.cast_unsigned()
            } else {
                let value = parse_uint(text).ok_or_else(invalid)?;
                if !fits_unsigned(value, bits) {
                    return Err(invalid());
                }
                value
            };
            Ok(emitter.const_int(llvm, value, signed))
        }
        Shape::Float { bits } => {
            let value = parse_float(text).ok_or_else(invalid)?;
            if bits == 32 {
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
        Shape::Unit => Err(unsupported_type(ty)),
    }
}

fn int_predicate(op: BinaryOpKind, signed: bool) -> Option<LLVMIntPredicate> {
    Some(match (op, signed) {
        (BinaryOpKind::Eq, _) => LLVMIntPredicate::LLVMIntEQ,
        (BinaryOpKind::Ne, _) => LLVMIntPredicate::LLVMIntNE,
        (BinaryOpKind::Lt, true) => LLVMIntPredicate::LLVMIntSLT,
        (BinaryOpKind::Lt, false) => LLVMIntPredicate::LLVMIntULT,
        (BinaryOpKind::Le, true) => LLVMIntPredicate::LLVMIntSLE,
        (BinaryOpKind::Le, false) => LLVMIntPredicate::LLVMIntULE,
        (BinaryOpKind::Gt, true) => LLVMIntPredicate::LLVMIntSGT,
        (BinaryOpKind::Gt, false) => LLVMIntPredicate::LLVMIntUGT,
        (BinaryOpKind::Ge, true) => LLVMIntPredicate::LLVMIntSGE,
        (BinaryOpKind::Ge, false) => LLVMIntPredicate::LLVMIntUGE,
        _ => return None,
    })
}

fn float_predicate(op: BinaryOpKind) -> Option<LLVMRealPredicate> {
    Some(match op {
        BinaryOpKind::Eq => LLVMRealPredicate::LLVMRealOEQ,
        // Unordered: NaN compares not-equal, as with Cranelift's `NotEqual`.
        BinaryOpKind::Ne => LLVMRealPredicate::LLVMRealUNE,
        BinaryOpKind::Lt => LLVMRealPredicate::LLVMRealOLT,
        BinaryOpKind::Le => LLVMRealPredicate::LLVMRealOLE,
        BinaryOpKind::Gt => LLVMRealPredicate::LLVMRealOGT,
        BinaryOpKind::Ge => LLVMRealPredicate::LLVMRealOGE,
        _ => return None,
    })
}
