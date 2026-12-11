//! Lowering of MonoMIR instances to LLVM IR and object emission.
//!
//! One LLVM function is produced per [`Instance`]. Every MIR local with a
//! scalar layout becomes an `alloca` slot in the entry block; reads load and
//! writes store, and the `default<O2>` pipeline promotes the slots to SSA
//! registers. The structure mirrors the Cranelift backend one-to-one so the
//! dual-backend differential tests can compare them (design §11.2).
//!
//! Compile-time information that carries no machine meaning — `StorageLive`,
//! `StorageDead`, tag checks and `trust` claims — is dropped here because tag
//! analysis already proved the program correct (design §7.4).

use std::collections::BTreeSet;

use coralc_ast::expressions::{BinaryOpKind, UnaryOpKind};
use coralc_codegen::abi::{LayoutKind, ScalarKind, TypeLayout, bitwise_copyable, layout_of};
use coralc_codegen::literals::constant_text;
use coralc_codegen::symbols::{ENTRY_SYMBOL, external_symbol, mangle};
use coralc_codegen::{
    CodegenError, Linkage, MonoOutput, ObjectFormat, ObjectImage, Symbol, SymbolKind, Target,
};
use coralc_mir::{
    BlockId, Body, Callee, DropKind, Local, Operand, Place, Rvalue, Statement, StatementKind,
    Terminator, TerminatorKind,
};
use coralc_mono::Instance;
use coralc_typeck::Ty;
use llvm_sys::prelude::{LLVMBasicBlockRef, LLVMTypeRef, LLVMValueRef};
use llvm_sys::{LLVMIntPredicate, LLVMRealPredicate};

use crate::constant;
use crate::debug::DiType;
use crate::llvm::{BACKEND, Emitter, Opcode};

/// Compiles all instances into one object image.
///
/// # Errors
///
/// Returns [`CodegenError`] for the first instance that cannot be lowered or
/// when LLVM fails to emit the object.
pub(crate) fn compile(output: &MonoOutput, target: &Target) -> Result<ObjectImage, CodegenError> {
    let mut emitter = Emitter::new(target)?;
    emitter.attach_module_debug_info();
    let mut symbols = Vec::with_capacity(output.instances.len());
    let mut seen = BTreeSet::new();
    for instance in &output.instances {
        let symbol = mangle(&instance.symbol);
        if !seen.insert(symbol.clone()) {
            return Err(backend_error(
                &instance.symbol,
                format!("mangled symbol `{symbol}` is not unique"),
            ));
        }
        lower_instance(&mut emitter, instance, &output.instances, target)?;
        symbols.push(Symbol {
            name: symbol,
            kind: SymbolKind::Function,
            linkage: Linkage::Export,
        });
    }
    if let Some(main) = output
        .instances
        .iter()
        .find(|instance| is_program_entry(instance))
    {
        emit_entry_wrapper(&mut emitter, main, target)?;
        symbols.push(Symbol {
            name: ENTRY_SYMBOL.to_owned(),
            kind: SymbolKind::Function,
            linkage: Linkage::Export,
        });
    }
    emitter.finalize_debug();
    emitter.optimize()?;
    let bytes = emitter.emit_object()?;
    Ok(ObjectImage {
        format: object_format(target),
        bytes,
        symbols,
    })
}

/// Whether an instance is the program entry point.
fn is_program_entry(instance: &Instance) -> bool {
    instance.body.module.is_empty() && instance.body.name == "main"
}

/// The LLVM types of a lowered body: parameters in order and the return type
/// (`None` for unit).
struct Signature {
    params: Vec<(Local, LLVMTypeRef)>,
    ret: Option<LLVMTypeRef>,
}

/// LLVM signature of a lowered body.
fn signature_of(
    emitter: &Emitter,
    body: &Body,
    target: &Target,
    name: &str,
) -> Result<Signature, CodegenError> {
    let mut params = Vec::with_capacity(body.arg_count);
    for index in 1..=body.arg_count {
        let Some(local) = body.locals.get(index) else {
            continue;
        };
        let layout = layout_of(&local.ty, target).map_err(|_| unsupported_type(&local.ty))?;
        let Some(llvm) = llvm_type(emitter, &layout, name)? else {
            continue;
        };
        params.push((index, llvm));
    }
    let ret = match body.locals.first() {
        Some(local) => {
            let layout = layout_of(&local.ty, target).map_err(|_| unsupported_type(&local.ty))?;
            llvm_type(emitter, &layout, name)?
        }
        None => None,
    };
    Ok(Signature { params, ret })
}

/// LLVM type of a layout, or `None` when the value occupies no register.
///
/// # Errors
///
/// Returns [`CodegenError::UnsupportedType`] or a backend error when the
/// layout has no LLVM type.
pub(crate) fn llvm_type(
    emitter: &Emitter,
    layout: &TypeLayout,
    name: &str,
) -> Result<Option<LLVMTypeRef>, CodegenError> {
    match &layout.kind {
        LayoutKind::Unit => Ok(None),
        LayoutKind::Scalar(ScalarKind::Bool) => Ok(Some(emitter.int_type(8)?)),
        LayoutKind::Scalar(ScalarKind::Char) => Ok(Some(emitter.int_type(32)?)),
        LayoutKind::Scalar(ScalarKind::Int { bits, .. }) => Ok(Some(emitter.int_type(*bits)?)),
        LayoutKind::Scalar(ScalarKind::Float { bits }) => Ok(Some(emitter.float_type(*bits)?)),
        LayoutKind::Pointer => Ok(Some(emitter.pointer_type())),
        LayoutKind::Record(_) => Err(unsupported(name, "aggregate values are not lowered yet")),
    }
}

/// Maps a scalar layout onto the debug-info type shape.
fn di_type(layout: &TypeLayout) -> Option<DiType> {
    match &layout.kind {
        LayoutKind::Unit => None,
        LayoutKind::Scalar(ScalarKind::Bool) => Some(DiType::Bool),
        LayoutKind::Scalar(ScalarKind::Char) => Some(DiType::Char),
        LayoutKind::Scalar(ScalarKind::Int { bits, signed }) => Some(DiType::Int {
            bits: *bits,
            signed: *signed,
        }),
        LayoutKind::Scalar(ScalarKind::Float { bits }) => Some(DiType::Float { bits: *bits }),
        LayoutKind::Pointer => Some(DiType::Pointer),
        LayoutKind::Record(_) => None,
    }
}

fn object_format(target: &Target) -> ObjectFormat {
    target.object_format()
}

fn backend_error(instance: &str, detail: impl std::fmt::Display) -> CodegenError {
    CodegenError::Backend {
        backend: BACKEND,
        instance: instance.to_owned(),
        detail: detail.to_string(),
    }
}

fn unsupported(instance: &str, detail: impl Into<String>) -> CodegenError {
    CodegenError::UnsupportedMir {
        instance: instance.to_owned(),
        detail: detail.into(),
    }
}

fn unsupported_type(ty: &Ty) -> CodegenError {
    CodegenError::UnsupportedType {
        ty: format!("{ty:?}"),
    }
}

/// Lowering state of one instance.
struct Lower<'a> {
    emitter: &'a mut Emitter,
    body: &'a Body,
    locals: &'a Locals,
    instances: &'a [Instance],
    target: &'a Target,
    blocks: &'a [LLVMBasicBlockRef],
    name: &'a str,
}

/// One alloca slot per lowered local.
struct Locals {
    slots: Vec<Option<(LLVMTypeRef, LLVMValueRef)>>,
}

impl Locals {
    fn slot(&self, local: Local) -> Option<(LLVMTypeRef, LLVMValueRef)> {
        self.slots.get(local).copied().flatten()
    }
}

/// Lowers one monomorphized instance into an LLVM function.
fn lower_instance(
    emitter: &mut Emitter,
    instance: &Instance,
    instances: &[Instance],
    target: &Target,
) -> Result<(), CodegenError> {
    let body = &instance.body;
    let name = instance.symbol.as_str();
    let signature = signature_of(emitter, body, target, name)?;
    let param_types: Vec<LLVMTypeRef> = signature.params.iter().map(|(_, ty)| *ty).collect();
    let ret_type = signature.ret.unwrap_or_else(|| emitter.void_type());
    let function_type = emitter.function_type(ret_type, &param_types);
    let function = emitter.declare_function(&mangle(name), function_type)?;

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
    for (index, local) in body.locals.iter().enumerate() {
        let layout = layout_of(&local.ty, target).map_err(|_| unsupported_type(&local.ty))?;
        let Some(ty) = llvm_type(emitter, &layout, name)? else {
            slots.push(None);
            continue;
        };
        let slot = emitter.alloca(ty, &format!("local{index}"));
        slots.push(Some((ty, slot)));
    }
    let locals = Locals { slots };
    for (position, (local, ty)) in signature.params.iter().enumerate() {
        if let Some((_, slot)) = locals.slot(*local) {
            let value = emitter.param(function, position);
            debug_assert_eq!(emitter.value_type(value), *ty);
            emitter.store(value, slot);
        }
    }
    {
        let mut lower = Lower {
            emitter,
            body,
            locals: &locals,
            instances,
            target,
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
    let di_ret = signature.ret.and_then(|_| {
        body.locals
            .first()
            .and_then(|local| layout_of(&local.ty, target).ok())
            .as_ref()
            .and_then(di_type)
    });
    let di_params: Vec<DiType> = signature
        .params
        .iter()
        .filter_map(|(local, _)| {
            body.locals
                .get(*local)
                .and_then(|entry| layout_of(&entry.ty, target).ok())
                .as_ref()
                .and_then(di_type)
        })
        .collect();
    emitter.declare_debug_function(function, name, &mangle(name), di_ret, &di_params);
    Ok(())
}

/// Emits the `coral_main` wrapper the runtime calls.
///
/// The wrapper calls the mangled `main` instance and normalizes its result to
/// a 32-bit exit code; a `main` that returns unit yields `0`.
fn emit_entry_wrapper(
    emitter: &mut Emitter,
    main: &Instance,
    target: &Target,
) -> Result<(), CodegenError> {
    if main.body.arg_count != 0 {
        return Err(unsupported(&main.symbol, "the entry point takes arguments"));
    }
    let signature = signature_of(emitter, &main.body, target, &main.symbol)?;
    let callee_type_params: Vec<LLVMTypeRef> = signature.params.iter().map(|(_, ty)| *ty).collect();
    let callee_ret = signature.ret.unwrap_or_else(|| emitter.void_type());
    let callee_type = emitter.function_type(callee_ret, &callee_type_params);
    let callee = emitter.declare_function(&mangle(&main.symbol), callee_type)?;

    let i32_type = emitter.int_type(32)?;
    let wrapper_type = emitter.function_type(i32_type, &[]);
    let wrapper = emitter.declare_function(ENTRY_SYMBOL, wrapper_type)?;
    let block = emitter.append_block(wrapper, "entry");
    emitter.position_at_end(block);
    let call = emitter.call(callee_type, callee, &[]);
    let code = match signature.ret {
        None => emitter.const_int(i32_type, 0, false),
        Some(ret_type) => {
            let direct = call;
            let bits = int_width(emitter, ret_type);
            match bits {
                Some(32) => direct,
                Some(width) if width < 32 => emitter.zext(direct, i32_type),
                Some(_) => emitter.trunc(direct, i32_type),
                None => {
                    return Err(unsupported(
                        &main.symbol,
                        "the entry point returns a non-integer value",
                    ));
                }
            }
        }
    };
    emitter.ret(code);
    Ok(())
}

/// Width in bits when `ty` is one of the integer types the backend uses.
fn int_width(emitter: &Emitter, ty: LLVMTypeRef) -> Option<u32> {
    [8u32, 16, 32, 64]
        .into_iter()
        .find(|bits| emitter.int_type(*bits).is_ok_and(|probe| probe == ty))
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
                // Every local is bitwise-copyable, so the flag can never enable
                // a destructor and its update has no machine meaning.
                Ok(())
            }
            StatementKind::Await(state) => {
                Err(unsupported(self.name, format!("suspension point {state}")))
            }
            StatementKind::Assign(place, rvalue) => self.assign(place, rvalue),
        }
    }

    fn assign(&mut self, place: &Place, rvalue: &Rvalue) -> Result<(), CodegenError> {
        self.reject_projections(place, "assignment")?;
        let hint = self.local_type(place.local);
        let value = self.rvalue(rvalue, hint.as_ref())?;
        let (Some((_, slot)), Some(value)) = (self.locals.slot(place.local), value) else {
            return Ok(());
        };
        self.emitter.store(value, slot);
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
        let layout = layout_of(&local.ty, self.target).map_err(|_| unsupported_type(&local.ty))?;
        llvm_type(self.emitter, &layout, self.name)?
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
        if let Callee::Intrinsic(intrinsic) = callee {
            return self.intrinsic(intrinsic, args, dest, next);
        }
        let resolved = match callee {
            Callee::Function { .. } => self.resolve(callee)?,
            _ => None,
        };
        let (symbol, signature, hints) = match resolved {
            Some(instance) => {
                let signature =
                    signature_of(self.emitter, &instance.body, self.target, &instance.symbol)?;
                let hints = parameter_types(&instance.body);
                (mangle(&instance.symbol), signature, hints)
            }
            None => {
                let symbol = external_symbol(callee);
                let signature = self.external_signature(args, dest)?;
                (symbol, signature, vec![None; args.len()])
            }
        };
        let param_types: Vec<LLVMTypeRef> = signature.params.iter().map(|(_, ty)| *ty).collect();
        let ret_type = signature.ret.unwrap_or_else(|| self.emitter.void_type());
        let function_type = self.emitter.function_type(ret_type, &param_types);
        let function = self.emitter.declare_function(&symbol, function_type)?;
        let mut values = Vec::with_capacity(args.len());
        for (position, arg) in args.iter().enumerate() {
            let hint = hints.get(position).and_then(|hint| hint.as_ref());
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

    /// Lowers the intrinsics monomorphization keeps for bitwise-copyable
    /// values; the rest wait for the runtime slices.
    fn intrinsic(
        &mut self,
        name: &str,
        args: &[Operand],
        dest: &Place,
        next: BlockId,
    ) -> Result<(), CodegenError> {
        if name == "print::print" || name == "print::println" {
            return self.print(name, args, next);
        }
        let copyable = self
            .body
            .locals
            .get(dest.local)
            .is_some_and(|local| bitwise_copyable(&local.ty));
        let Some(arg) = args.first() else {
            return Err(unsupported(
                self.name,
                format!("intrinsic `{name}` without an argument"),
            ));
        };
        if name != "Clone::clone" || args.len() != 1 || !copyable {
            return Err(unsupported(self.name, format!("intrinsic `{name}`")));
        }
        // `Clone::clone` of a bitwise-copyable value is a register copy, so no
        // call is emitted at all (design §7.3, zero-cost abstraction).
        let hint = self.local_type(dest.local);
        let value = self.operand(arg, hint.as_ref())?;
        if let Some((_, slot)) = self.locals.slot(dest.local) {
            self.emitter.store(value, slot);
        }
        let block = self.block(next)?;
        self.emitter.branch(block);
        Ok(())
    }

    /// Lowers `print!`/`println!` with a literal payload into one call of the
    /// runtime's `coral_write`, with the text stored as read-only data.
    fn print(&mut self, name: &str, args: &[Operand], next: BlockId) -> Result<(), CodegenError> {
        let [Operand::Constant(text)] = args else {
            return Err(unsupported(
                self.name,
                format!("intrinsic `{name}` arguments"),
            ));
        };
        let mut bytes = constant::string_bytes(self.name, text)?;
        if name == "print::println" {
            bytes.push(b'\n');
        }
        let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let data_name = self.emitter.next_string_name(&mangle(self.name));
        let pointer = self.emitter.private_string(&data_name, &bytes)?;
        let pointer_ty = self.emitter.pointer_type();
        let length_ty = self.emitter.int_type(self.emitter.pointer_width())?;
        let length = self.emitter.const_int(length_ty, length, false);
        let stream = self.emitter.const_int(self.emitter.int_type(32)?, 1, false);
        let write_type = self.emitter.function_type(
            self.emitter.int_type(32)?,
            &[self.emitter.int_type(32)?, pointer_ty, length_ty],
        );
        let write = self.emitter.declare_function("coral_write", write_type)?;
        self.emitter
            .call(write_type, write, &[stream, pointer, length]);
        let block = self.block(next)?;
        self.emitter.branch(block);
        Ok(())
    }

    /// Finds the instance a `Callee::Function` refers to, if one exists.
    ///
    /// Bodyless declarations such as `extern "C"` functions have no instance;
    /// the caller falls back to an imported symbol.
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
        Ok(self.instances.iter().find(|instance| {
            &instance.body.module == module
                && &instance.body.name == name
                && (type_args.is_empty() || instance.key.types == *type_args)
        }))
    }

    /// Signature of an opaque callee, derived from the call site.
    fn external_signature(
        &self,
        args: &[Operand],
        dest: &Place,
    ) -> Result<Signature, CodegenError> {
        let mut params = Vec::with_capacity(args.len());
        for (position, arg) in args.iter().enumerate() {
            let Some(ty) = self.operand_type(arg) else {
                return Err(CodegenError::InvalidConstant {
                    instance: self.name.to_owned(),
                    text: constant_text(arg),
                    ty: format!("argument {position} of an opaque callee"),
                });
            };
            let layout = layout_of(&ty, self.target).map_err(|_| unsupported_type(&ty))?;
            if let Some(llvm) = llvm_type(self.emitter, &layout, self.name)? {
                params.push((position + 1, llvm));
            }
        }
        let ret = match self.local_type(dest.local) {
            Some(ty) => {
                let layout = layout_of(&ty, self.target).map_err(|_| unsupported_type(&ty))?;
                llvm_type(self.emitter, &layout, self.name)?
            }
            None => None,
        };
        Ok(Signature { params, ret })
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
            Rvalue::Len(place) => Err(unsupported(
                self.name,
                format!("length of local {}", place.local),
            )),
            Rvalue::Discriminant(place) => Err(unsupported(
                self.name,
                format!("discriminant of local {}", place.local),
            )),
            Rvalue::DropFlag(flag) => {
                if self.needs_drop_glue() {
                    return Err(unsupported(self.name, format!("drop flag {flag} read")));
                }
                // Without drop glue the flag is never set, so reading it yields
                // `false` and the conditional drop edge stays cold.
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
                constant::constant(self.emitter, text, ty, self.target, self.name)
            }
            Operand::FnRef(name) => Err(unsupported(
                self.name,
                format!("function item `{name}` used as a value"),
            )),
        }
    }

    fn place(&mut self, place: &Place) -> Result<LLVMValueRef, CodegenError> {
        self.reject_projections(place, "operand")?;
        let Some((ty, slot)) = self.locals.slot(place.local) else {
            return Err(unsupported(
                self.name,
                format!("local {} has no register storage", place.local),
            ));
        };
        Ok(self.emitter.load(ty, slot))
    }

    fn reject_projections(&self, place: &Place, what: &str) -> Result<(), CodegenError> {
        if place.projections.is_empty() {
            return Ok(());
        }
        Err(unsupported(
            self.name,
            format!("{what} through {} projection(s)", place.projections.len()),
        ))
    }

    fn binary(
        &mut self,
        op: BinaryOpKind,
        lhs: LLVMValueRef,
        rhs: LLVMValueRef,
        ty: &Ty,
    ) -> Result<LLVMValueRef, CodegenError> {
        let layout = layout_of(ty, self.target).map_err(|_| unsupported_type(ty))?;
        let lhs_type = self.emitter.value_type(lhs);
        let rhs_type = self.emitter.value_type(rhs);
        let rhs = if rhs_type == lhs_type {
            rhs
        } else {
            self.coerce(rhs, rhs_type, lhs_type, &layout, &layout)?
        };
        match &layout.kind {
            LayoutKind::Scalar(ScalarKind::Float { .. }) => self.binary_float(op, lhs, rhs),
            LayoutKind::Scalar(ScalarKind::Bool) => self.binary_bool(op, lhs, rhs),
            LayoutKind::Scalar(ScalarKind::Char) => self.binary_int(op, lhs, rhs, false),
            LayoutKind::Scalar(ScalarKind::Int { signed, .. }) => {
                self.binary_int(op, lhs, rhs, *signed)
            }
            LayoutKind::Pointer => self.binary_int(op, lhs, rhs, false),
            LayoutKind::Unit | LayoutKind::Record(_) => {
                Err(unsupported(self.name, format!("binary {op:?} on {ty:?}")))
            }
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
        let layout = layout_of(ty, self.target).map_err(|_| unsupported_type(ty))?;
        match op {
            UnaryOpKind::Neg => match &layout.kind {
                LayoutKind::Scalar(ScalarKind::Float { .. }) => Ok(self.emitter.fneg(value)),
                LayoutKind::Scalar(_) | LayoutKind::Pointer => Ok(self.emitter.neg(value)),
                _ => Err(unsupported(self.name, format!("negation of {ty:?}"))),
            },
            UnaryOpKind::Not => match &layout.kind {
                LayoutKind::Scalar(ScalarKind::Bool) => {
                    let one = self.emitter.const_int(self.emitter.int_type(8)?, 1, false);
                    Ok(self.emitter.binary(Opcode::Xor, value, one))
                }
                LayoutKind::Scalar(ScalarKind::Int { .. }) => Ok(self.emitter.not(value)),
                _ => Err(unsupported(self.name, format!("bitwise not of {ty:?}"))),
            },
            UnaryOpKind::Deref => self.deref(value, ty),
            UnaryOpKind::Ref { mutable } => Err(unsupported(
                self.name,
                format!("address-of with mutability {mutable}"),
            )),
            UnaryOpKind::Move => Err(unsupported(self.name, "move prefix")),
        }
    }

    fn deref(&mut self, value: LLVMValueRef, ty: &Ty) -> Result<LLVMValueRef, CodegenError> {
        let (Ty::Ref { inner, .. } | Ty::Ptr { inner, .. }) = ty else {
            return Err(unsupported(self.name, format!("dereference of {ty:?}")));
        };
        let layout = layout_of(inner, self.target).map_err(|_| unsupported_type(inner))?;
        let Some(pointee) = llvm_type(self.emitter, &layout, self.name)? else {
            return Err(unsupported(self.name, format!("dereference of {ty:?}")));
        };
        Ok(self.emitter.load(pointee, value))
    }

    fn cast(
        &mut self,
        value: LLVMValueRef,
        source_ty: &Ty,
        ty: &Ty,
    ) -> Result<LLVMValueRef, CodegenError> {
        let layout = layout_of(ty, self.target).map_err(|_| unsupported_type(ty))?;
        let Some(target) = llvm_type(self.emitter, &layout, self.name)? else {
            return Err(unsupported_type(ty));
        };
        let source_layout =
            layout_of(source_ty, self.target).map_err(|_| unsupported_type(source_ty))?;
        let source = self.emitter.value_type(value);
        self.coerce(value, source, target, &source_layout, &layout)
    }

    /// Widens, narrows or converts between two LLVM types.
    ///
    /// Widening and int→float conversions follow the source signedness
    /// (spec §3.5: sign extension, two's complement); float→int conversions
    /// follow the target signedness.
    fn coerce(
        &mut self,
        value: LLVMValueRef,
        from: LLVMTypeRef,
        to: LLVMTypeRef,
        source_layout: &TypeLayout,
        target_layout: &TypeLayout,
    ) -> Result<LLVMValueRef, CodegenError> {
        if from == to {
            return Ok(value);
        }
        let signed_from = matches!(
            &source_layout.kind,
            LayoutKind::Scalar(ScalarKind::Int { signed: true, .. })
        );
        let signed_to = matches!(
            &target_layout.kind,
            LayoutKind::Scalar(ScalarKind::Int { signed: true, .. })
        );
        let (from_bits, from_float) = type_shape(self.emitter, from);
        let (to_bits, to_float) = type_shape(self.emitter, to);
        match (from_float, to_float) {
            (false, false) if to_bits > from_bits => Ok(if signed_from {
                self.emitter.sext(value, to)
            } else {
                self.emitter.zext(value, to)
            }),
            (false, false) => Ok(self.emitter.trunc(value, to)),
            (false, true) => Ok(if signed_from {
                self.emitter.si_to_fp(value, to)
            } else {
                self.emitter.ui_to_fp(value, to)
            }),
            (true, false) => Ok(if signed_to {
                self.emitter.fp_to_si(value, to)
            } else {
                self.emitter.fp_to_ui(value, to)
            }),
            (true, true) if to_bits > from_bits => Ok(self.emitter.fp_ext(value, to)),
            (true, true) => Ok(self.emitter.fp_trunc(value, to)),
        }
    }

    /// Widens a comparison flag, which LLVM yields as `i1`, to the one-byte
    /// `bool` representation.
    fn bool_result(&mut self, flag: LLVMValueRef) -> LLVMValueRef {
        let flag_type = self.emitter.value_type(flag);
        let bool_type = self.emitter.int_type(8).unwrap_or(flag_type);
        if flag_type == bool_type {
            return flag;
        }
        self.emitter.zext(flag, bool_type)
    }

    fn local_type(&self, local: Local) -> Option<Ty> {
        self.body.locals.get(local).map(|local| local.ty.clone())
    }

    /// Whether any local of this body needs a destructor.
    ///
    /// Monomorphization copies drop kinds from the generic body, so the
    /// substituted type decides as well: a local whose type turned out to be
    /// bitwise-copyable needs no drop glue even when its kind still says so.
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
            .is_some_and(|local| local.drop_kind == DropKind::Copy || bitwise_copyable(&local.ty))
    }

    fn operand_type(&self, operand: &Operand) -> Option<Ty> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) if place.projections.is_empty() => {
                self.local_type(place.local)
            }
            _ => None,
        }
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

/// Width in bits and whether the type is a float, for the LLVM type handles
/// the backend builds.
fn type_shape(emitter: &Emitter, ty: LLVMTypeRef) -> (u32, bool) {
    if let Some(bits) = int_width(emitter, ty) {
        return (bits, false);
    }
    for bits in [32u32, 64] {
        if emitter.float_type(bits).is_ok_and(|probe| probe == ty) {
            return (bits, true);
        }
    }
    (0, false)
}
