//! Lowering of MonoMIR instances to Cranelift IR and object emission.
//!
//! One Cranelift function is produced per [`Instance`]. MIR locals that have a
//! scalar layout become Cranelift variables; the frontend inserts the SSA glue,
//! so every basic block is created up front and sealed after lowering. Compile
//! time information that carries no machine meaning — `StorageLive`,
//! `StorageDead`, tag checks and `trust` claims — is dropped here because tag
//! analysis already proved the program correct (design §7.4).

use std::collections::BTreeSet;

use coralc_ast::expressions::{BinaryOpKind, UnaryOpKind};
use coralc_codegen::abi::{LayoutKind, ScalarKind, TypeLayout, bitwise_copyable, layout_of};
use coralc_codegen::literals::constant_text;
use coralc_codegen::{
    BodyLocals, CodegenError, Linkage, MonoOutput, ObjectFormat, ObjectImage, Symbol, SymbolKind,
    Target, parameter_types, unsupported_mir as unsupported, unsupported_type,
};
use coralc_mir::{
    BlockId, Body, Callee, Local, Operand, Place, Rvalue, Statement, StatementKind, Terminator,
    TerminatorKind,
};
use coralc_mono::Instance;
use coralc_typeck::Ty;
use cranelift_codegen::Context;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{self, InstBuilder, MemFlags, TrapCode, Value, types as clif};
use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{
    DataDescription, DataId, FuncId, Linkage as ModuleLinkage, Module, default_libcall_names,
};
use cranelift_object::{ObjectBuilder, ObjectModule, ObjectProduct};

use crate::constant;
use crate::isa::call_conv;

/// Name of this backend, reported in every error it raises.
const BACKEND: &str = "cranelift";

use coralc_codegen::symbols::{
    ENTRY_SYMBOL, PROFILE_HOOK, external_symbol, mangle, trampoline_alias,
};

/// Compiles all instances into one object image.
///
/// # Errors
///
/// Returns [`CodegenError`] for the first instance that cannot be lowered or
/// when the object writer fails.
pub(crate) fn compile(
    isa: OwnedTargetIsa,
    output: &MonoOutput,
    target: &Target,
) -> Result<ObjectImage, CodegenError> {
    compile_with(isa, output, target, LowerOptions::default())
}

/// Compiles all instances into one object image with instrumentation options.
///
/// # Errors
///
/// Returns [`CodegenError`] for the first instance that cannot be lowered or
/// when the object writer fails.
pub(crate) fn compile_with(
    isa: OwnedTargetIsa,
    output: &MonoOutput,
    target: &Target,
    options: LowerOptions,
) -> Result<ObjectImage, CodegenError> {
    let all = (0..output.instances.len()).collect::<Vec<_>>();
    compile_selected(isa, output, target, &all, options)
}

/// Compiles the selected instances into one object image (design §11.1).
///
/// Callees outside the selection resolve against the whole output, so their
/// calls import the mangled symbols the defining codegen unit exports.
///
/// # Errors
///
/// Returns [`CodegenError`] for the first selected instance that cannot be
/// lowered or when the object writer fails.
pub(crate) fn compile_selected(
    isa: OwnedTargetIsa,
    output: &MonoOutput,
    target: &Target,
    selection: &[usize],
    options: LowerOptions,
) -> Result<ObjectImage, CodegenError> {
    let builder = ObjectBuilder::new(isa, "coral", default_libcall_names())
        .map_err(|error| backend_error("<module>", error))?;
    let mut module = ObjectModule::new(builder);
    let mut context = module.make_context();
    let mut function_context = FunctionBuilderContext::new();
    let mut symbols = Vec::with_capacity(selection.len());
    let mut seen = BTreeSet::new();
    for &index in selection {
        let instance = &output.instances[index];
        let symbol = mangle(&instance.symbol);
        if !seen.insert(symbol.clone()) {
            return Err(backend_error(
                &instance.symbol,
                format!("mangled symbol `{symbol}` is not unique"),
            ));
        }
        lower_instance(
            &mut module,
            &mut context,
            &mut function_context,
            instance,
            &output.instances,
            target,
            options,
        )?;
        symbols.push(Symbol {
            name: symbol,
            kind: SymbolKind::Function,
            linkage: Linkage::Export,
        });
    }
    if let Some(main) = selection
        .iter()
        .map(|&index| &output.instances[index])
        .find(|instance| is_program_entry(instance))
    {
        emit_entry_wrapper(
            &mut module,
            &mut context,
            &mut function_context,
            main,
            target,
            None,
        )?;
        symbols.push(Symbol {
            name: ENTRY_SYMBOL.to_owned(),
            kind: SymbolKind::Function,
            linkage: Linkage::Export,
        });
    }
    let bytes = emit(module)?;
    Ok(ObjectImage {
        format: object_format(target),
        bytes,
        symbols,
    })
}

/// Whether an instance is the program entry point.
pub(crate) fn is_program_entry(instance: &Instance) -> bool {
    instance.body.module.is_empty() && instance.body.name == "main"
}

/// Instrumentation of one JIT instance (compiler design §12.5, §12.8).
///
/// Two switches exist independently: `profile_id` reports the function entry
/// through the `coral_profile_hit` hook (tier-promotion profiling), and
/// `indirect_calls` routes calls between program functions through their
/// registry trampoline aliases so a later image swap can replace the callee
/// targets while the program runs (tier promotion and hot reload).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LowerOptions {
    /// Route program-internal calls through trampoline aliases.
    pub indirect_calls: bool,
    /// Profile id this instance reports on entry.
    pub profile_id: Option<u64>,
}

/// Emits the `coral_main` wrapper the runtime calls.
///
/// The wrapper calls the mangled `main` instance and normalizes its result to
/// a 32-bit exit code; a `main` that returns unit yields `0`. With `boot`
/// present (hybrid AOT/JIT executables, design §12.5) the wrapper first calls
/// `coral_jit_boot`, binding the embedded JIT image before any `#[jit]`
/// instance can run.
pub(crate) fn emit_entry_wrapper<M: Module>(
    module: &mut M,
    context: &mut Context,
    function_context: &mut FunctionBuilderContext,
    main: &Instance,
    target: &Target,
    boot: Option<&BootEmission>,
) -> Result<FuncId, CodegenError> {
    if main.body.arg_count != 0 {
        return Err(unsupported(&main.symbol, "the entry point takes arguments"));
    }
    let callee_signature = signature_of(&main.body, target, &main.symbol)?;
    let callee = module
        .declare_function(
            &mangle(&main.symbol),
            ModuleLinkage::Export,
            &callee_signature,
        )
        .map_err(|error| backend_error(&main.symbol, error))?;
    let mut signature = ir::Signature::new(call_conv(target)?);
    signature.returns.push(ir::AbiParam::new(clif::I32));
    context.func.signature = signature.clone();
    let wrapper = module
        .declare_function(ENTRY_SYMBOL, ModuleLinkage::Export, &signature)
        .map_err(|error| backend_error(ENTRY_SYMBOL, error))?;
    let mut builder = FunctionBuilder::new(&mut context.func, function_context);
    let block = builder.create_block();
    builder.switch_to_block(block);
    builder.seal_block(block);
    if let Some(boot) = boot {
        emit_boot(module, &mut builder, target, boot)?;
    }
    let reference = module.declare_func_in_func(callee, builder.func);
    let call = builder.ins().call(reference, &[]);
    let results: Vec<Value> = builder.inst_results(call).to_vec();
    let code = match results.first() {
        Some(value) => {
            let bits = builder.func.dfg.value_type(*value).bits();
            if bits == 32 {
                *value
            } else if bits < 32 {
                builder.ins().uextend(clif::I32, *value)
            } else {
                builder.ins().ireduce(clif::I32, *value)
            }
        }
        None => builder.ins().iconst(clif::I32, 0),
    };
    builder.ins().return_(&[code]);
    builder.finalize();
    module
        .define_function(wrapper, context)
        .map_err(|error| backend_error(ENTRY_SYMBOL, error))?;
    module.clear_context(context);
    Ok(wrapper)
}

/// Data objects the entry wrapper boots the embedded JIT image from.
///
/// [`BootEmission`] mirrors the `BootEntry` tables of
/// `coralrt_jit::boot::coral_jit_boot` (design §12.5): the import table maps
/// program symbols defined by this object, the stub table maps the function
/// pointer cell of every JIT stub.
pub(crate) struct BootEmission {
    image: DataId,
    image_len: usize,
    imports: DataId,
    import_count: usize,
    stubs: DataId,
    stub_count: usize,
}

/// Emits the `coral_jit_boot` call at the top of the entry wrapper.
fn emit_boot<M: Module>(
    module: &mut M,
    builder: &mut FunctionBuilder<'_>,
    target: &Target,
    boot: &BootEmission,
) -> Result<(), CodegenError> {
    let pointer = module.target_config().pointer_type();
    let mut signature = ir::Signature::new(call_conv(target)?);
    for _ in 0..6 {
        signature.params.push(ir::AbiParam::new(pointer));
    }
    let boot_fn = module
        .declare_function("coral_jit_boot", ModuleLinkage::Import, &signature)
        .map_err(|error| backend_error(ENTRY_SYMBOL, error))?;
    let reference = module.declare_func_in_func(boot_fn, builder.func);
    let mut arguments: Vec<Value> = Vec::with_capacity(6);
    let image = module.declare_data_in_func(boot.image, builder.func);
    let value = builder.ins().global_value(pointer, image);
    arguments.push(value);
    let length = i64::try_from(boot.image_len).unwrap_or(i64::MAX);
    arguments.push(builder.ins().iconst(pointer, length));
    let imports = module.declare_data_in_func(boot.imports, builder.func);
    let value = builder.ins().global_value(pointer, imports);
    arguments.push(value);
    let count = i64::try_from(boot.import_count).unwrap_or(i64::MAX);
    arguments.push(builder.ins().iconst(pointer, count));
    let stubs = module.declare_data_in_func(boot.stubs, builder.func);
    let value = builder.ins().global_value(pointer, stubs);
    arguments.push(value);
    let count = i64::try_from(boot.stub_count).unwrap_or(i64::MAX);
    arguments.push(builder.ins().iconst(pointer, count));
    builder.ins().call(reference, &arguments);
    Ok(())
}

/// Emits the image blob and the two boot tables (design §12.5).
///
/// Every table row is three pointer-sized words: name address, name length,
/// then either the AOT definition's address (imports) or the stub cell's
/// address (stubs). Names are emitted as separate read-only data objects.
fn emit_boot_tables<M: Module>(
    module: &mut M,
    imports: &[(String, FuncId)],
    stubs: &[(String, DataId)],
    payload: &[u8],
) -> Result<BootEmission, CodegenError> {
    let word = usize::from(module.target_config().pointer_bytes());
    let image = module
        .declare_data("coral_jit_image", ModuleLinkage::Local, false, false)
        .map_err(|error| backend_error("<boot>", error))?;
    let mut description = DataDescription::new();
    description.define(payload.to_vec().into_boxed_slice());
    description.set_align(16);
    module
        .define_data(image, &description)
        .map_err(|error| backend_error("<boot>", error))?;

    let imports_data = module
        .declare_data("coral_jit_imports", ModuleLinkage::Local, false, false)
        .map_err(|error| backend_error("<boot>", error))?;
    let mut description = DataDescription::new();
    let stride = 3 * word;
    let mut contents = vec![0u8; imports.len() * stride];
    for (index, (name, function)) in imports.iter().enumerate() {
        let name_data = module
            .declare_data(
                &format!("coral_jit_import_name_{index}"),
                ModuleLinkage::Local,
                false,
                false,
            )
            .map_err(|error| backend_error("<boot>", error))?;
        let mut name_description = DataDescription::new();
        name_description.define(name.as_bytes().to_vec().into_boxed_slice());
        module
            .define_data(name_data, &name_description)
            .map_err(|error| backend_error("<boot>", error))?;
        let name_value = module.declare_data_in_data(name_data, &mut description);
        let base = index * stride;
        description.write_data_addr(base as u32, name_value, 0);
        contents[base + word..base + 2 * word]
            .copy_from_slice(&(name.len() as u64).to_le_bytes()[..word]);
        let reference = module.declare_func_in_data(*function, &mut description);
        description.write_function_addr((base + 2 * word) as u32, reference);
    }
    description.define(contents.into_boxed_slice());
    description.set_align(word as u64);
    module
        .define_data(imports_data, &description)
        .map_err(|error| backend_error("<boot>", error))?;

    let stubs_data = module
        .declare_data("coral_jit_stubs", ModuleLinkage::Local, false, false)
        .map_err(|error| backend_error("<boot>", error))?;
    let mut description = DataDescription::new();
    let mut contents = vec![0u8; stubs.len() * stride];
    for (index, (name, slot)) in stubs.iter().enumerate() {
        let name_data = module
            .declare_data(
                &format!("coral_jit_stub_name_{index}"),
                ModuleLinkage::Local,
                false,
                false,
            )
            .map_err(|error| backend_error("<boot>", error))?;
        let mut name_description = DataDescription::new();
        name_description.define(name.as_bytes().to_vec().into_boxed_slice());
        module
            .define_data(name_data, &name_description)
            .map_err(|error| backend_error("<boot>", error))?;
        let name_value = module.declare_data_in_data(name_data, &mut description);
        let base = index * stride;
        description.write_data_addr(base as u32, name_value, 0);
        contents[base + word..base + 2 * word]
            .copy_from_slice(&(name.len() as u64).to_le_bytes()[..word]);
        let slot_value = module.declare_data_in_data(*slot, &mut description);
        description.write_data_addr((base + 2 * word) as u32, slot_value, 0);
    }
    description.define(contents.into_boxed_slice());
    description.set_align(word as u64);
    module
        .define_data(stubs_data, &description)
        .map_err(|error| backend_error("<boot>", error))?;

    Ok(BootEmission {
        image,
        image_len: payload.len(),
        imports: imports_data,
        import_count: imports.len(),
        stubs: stubs_data,
        stub_count: stubs.len(),
    })
}

/// Emits one stub function for a JIT instance (design §12.5).
///
/// The stub exports the instance's mangled symbol with the instance's own
/// signature, loads the function pointer cell and forwards the call, so AOT
/// callers bind once at link time and the boot decides the target.
fn emit_jit_stub<M: Module>(
    module: &mut M,
    context: &mut Context,
    function_context: &mut FunctionBuilderContext,
    instance: &Instance,
    index: usize,
    target: &Target,
    unbound: FuncId,
) -> Result<(String, DataId), CodegenError> {
    let signature = signature_of(&instance.body, target, &instance.symbol)?;
    let mangled = mangle(&instance.symbol);
    let stub = module
        .declare_function(&mangled, ModuleLinkage::Export, &signature)
        .map_err(|error| backend_error(&instance.symbol, error))?;
    let pointer = module.target_config().pointer_type();
    let word = usize::from(module.target_config().pointer_bytes());
    let slot = module
        .declare_data(
            &format!("coral_jitslot_{index}"),
            ModuleLinkage::Local,
            true,
            false,
        )
        .map_err(|error| backend_error(&instance.symbol, error))?;
    let mut description = DataDescription::new();
    description.define(vec![0u8; word].into_boxed_slice());
    let trap = module.declare_func_in_data(unbound, &mut description);
    description.write_function_addr(0, trap);
    description.set_align(word as u64);
    module
        .define_data(slot, &description)
        .map_err(|error| backend_error(&instance.symbol, error))?;
    context.func.signature = signature.clone();
    let mut builder = FunctionBuilder::new(&mut context.func, function_context);
    let block = builder.create_block();
    builder.switch_to_block(block);
    builder.seal_block(block);
    builder.append_block_params_for_function_params(block);
    let parameters: Vec<Value> = builder.block_params(block).to_vec();
    let cell = module.declare_data_in_func(slot, builder.func);
    let address = builder.ins().global_value(pointer, cell);
    let callee = builder.ins().load(pointer, MemFlags::trusted(), address, 0);
    let sig_ref = builder.import_signature(signature);
    let call = builder.ins().call_indirect(sig_ref, callee, &parameters);
    let results: Vec<Value> = builder.inst_results(call).to_vec();
    builder.ins().return_(&results);
    builder.finalize();
    module
        .define_function(stub, context)
        .map_err(|error| backend_error(&instance.symbol, error))?;
    module.clear_context(context);
    Ok((mangled, slot))
}

/// Compiles a hybrid executable image (design §12.5): the AOT instances plus
/// one stub and function-pointer cell per JIT instance, with the JIT image
/// payload and boot tables embedded as data.
///
/// # Errors
///
/// Returns [`CodegenError`] for the first instance that cannot be lowered,
/// a duplicate mangled symbol, or when the object writer fails.
pub(crate) fn compile_hybrid(
    isa: OwnedTargetIsa,
    output: &MonoOutput,
    target: &Target,
    aot_selection: &[usize],
    jit_selection: &[usize],
    payload: &[u8],
    options: LowerOptions,
) -> Result<ObjectImage, CodegenError> {
    let builder = ObjectBuilder::new(isa, "coral", default_libcall_names())
        .map_err(|error| backend_error("<module>", error))?;
    let mut module = ObjectModule::new(builder);
    let mut context = module.make_context();
    let mut function_context = FunctionBuilderContext::new();
    let mut symbols = Vec::with_capacity(aot_selection.len() + jit_selection.len() + 1);
    let mut seen = BTreeSet::new();
    let mut aot_functions: Vec<(String, FuncId)> = Vec::with_capacity(aot_selection.len());
    for &index in aot_selection {
        let instance = &output.instances[index];
        let symbol = mangle(&instance.symbol);
        if !seen.insert(symbol.clone()) {
            return Err(backend_error(
                &instance.symbol,
                format!("mangled symbol `{symbol}` is not unique"),
            ));
        }
        let function = lower_instance(
            &mut module,
            &mut context,
            &mut function_context,
            instance,
            &output.instances,
            target,
            options,
        )?;
        aot_functions.push((symbol.clone(), function));
        symbols.push(Symbol {
            name: symbol,
            kind: SymbolKind::Function,
            linkage: Linkage::Export,
        });
    }
    let unbound_signature = ir::Signature::new(call_conv(target)?);
    let unbound = module
        .declare_function(
            "coral_jit_unbound",
            ModuleLinkage::Import,
            &unbound_signature,
        )
        .map_err(|error| backend_error("<boot>", error))?;
    let mut stub_functions: Vec<(String, DataId)> = Vec::with_capacity(jit_selection.len());
    for &index in jit_selection {
        let instance = &output.instances[index];
        let (mangled, slot) = emit_jit_stub(
            &mut module,
            &mut context,
            &mut function_context,
            instance,
            index,
            target,
            unbound,
        )?;
        if !seen.insert(mangled.clone()) {
            return Err(backend_error(
                &instance.symbol,
                format!("mangled symbol `{mangled}` is not unique"),
            ));
        }
        stub_functions.push((mangled.clone(), slot));
        symbols.push(Symbol {
            name: mangled,
            kind: SymbolKind::Function,
            linkage: Linkage::Export,
        });
    }
    let boot = emit_boot_tables(&mut module, &aot_functions, &stub_functions, payload)?;
    if let Some(main) = aot_selection
        .iter()
        .map(|&index| &output.instances[index])
        .find(|instance| is_program_entry(instance))
    {
        emit_entry_wrapper(
            &mut module,
            &mut context,
            &mut function_context,
            main,
            target,
            Some(&boot),
        )?;
        symbols.push(Symbol {
            name: ENTRY_SYMBOL.to_owned(),
            kind: SymbolKind::Function,
            linkage: Linkage::Export,
        });
    }
    let bytes = emit(module)?;
    Ok(ObjectImage {
        format: object_format(target),
        bytes,
        symbols,
    })
}

fn emit(module: ObjectModule) -> Result<Vec<u8>, CodegenError> {
    let product: ObjectProduct = module.finish();
    product
        .emit()
        .map_err(|error| backend_error("<object>", error))
}
fn object_format(target: &Target) -> ObjectFormat {
    target.object_format()
}

pub(crate) fn backend_error(instance: &str, detail: impl std::fmt::Display) -> CodegenError {
    CodegenError::Backend {
        backend: BACKEND,
        instance: instance.to_owned(),
        detail: detail.to_string(),
    }
}

pub(crate) fn lower_instance<M: Module>(
    module: &mut M,
    context: &mut Context,
    function_context: &mut FunctionBuilderContext,
    instance: &Instance,
    instances: &[Instance],
    target: &Target,
    options: LowerOptions,
) -> Result<FuncId, CodegenError> {
    let body = &instance.body;
    let name = instance.symbol.as_str();
    let signature = signature_of(body, target, name)?;
    context.func.signature = signature.clone();
    let function = module
        .declare_function(&mangle(name), ModuleLinkage::Export, &signature)
        .map_err(|error| backend_error(name, error))?;
    let mut builder = FunctionBuilder::new(&mut context.func, function_context);
    let blocks: Vec<ir::Block> = body.blocks.iter().map(|_| builder.create_block()).collect();
    let locals = Locals::new(body, &mut builder, target, name)?;
    builder.switch_to_block(blocks[0]);
    builder.append_block_params_for_function_params(blocks[0]);
    let parameters: Vec<Value> = builder.block_params(blocks[0]).to_vec();
    let mut positions = parameters.iter();
    for index in 1..=body.arg_count {
        let Some(variable) = locals.variable(index) else {
            continue;
        };
        let Some(value) = positions.next() else { break };
        builder.def_var(variable, *value);
    }
    {
        let mut lower = Lower {
            builder: &mut builder,
            module,
            body,
            locals: &locals,
            instances,
            target,
            blocks: &blocks,
            name,
            profile_id: options.profile_id,
            indirect_calls: options.indirect_calls,
        };
        for (index, block) in body.blocks.iter().enumerate() {
            lower.builder.switch_to_block(blocks[index]);
            if index == 0
                && let Some(profile_id) = lower.profile_id
            {
                emit_profile_hit(
                    lower.module,
                    lower.builder,
                    profile_id,
                    lower.target,
                    lower.name,
                )?;
            }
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
    builder.seal_all_blocks();
    builder.finalize();
    module
        .define_function(function, context)
        .map_err(|error| backend_error(name, error))?;
    module.clear_context(context);
    Ok(function)
}

/// Emits the `coral_profile_hit(profile_id)` call at function entry.
fn emit_profile_hit<M: Module>(
    module: &mut M,
    builder: &mut FunctionBuilder<'_>,
    profile_id: u64,
    target: &Target,
    name: &str,
) -> Result<(), CodegenError> {
    let mut signature = ir::Signature::new(call_conv(target)?);
    signature.params.push(ir::AbiParam::new(clif::I64));
    let hook = module
        .declare_function(PROFILE_HOOK, ModuleLinkage::Import, &signature)
        .map_err(|error| backend_error(name, error))?;
    let reference = module.declare_func_in_func(hook, builder.func);
    let id = builder
        .ins()
        .iconst(clif::I64, i64::try_from(profile_id).unwrap_or(i64::MAX));
    builder.ins().call(reference, &[id]);
    Ok(())
}

/// Cranelift signature of a lowered body.
fn signature_of(body: &Body, target: &Target, name: &str) -> Result<ir::Signature, CodegenError> {
    let mut signature = ir::Signature::new(call_conv(target)?);
    for index in 1..=body.arg_count {
        let Some(local) = body.locals.get(index) else {
            continue;
        };
        let layout = layout_of(&local.ty, target).map_err(|_| unsupported_type(&local.ty))?;
        if let Some(clif) = cranelift_type(&layout, target, name)? {
            signature.params.push(ir::AbiParam::new(clif));
        }
    }
    if let Some(local) = body.locals.first() {
        let layout = layout_of(&local.ty, target).map_err(|_| unsupported_type(&local.ty))?;
        if let Some(clif) = cranelift_type(&layout, target, name)? {
            signature.returns.push(ir::AbiParam::new(clif));
        }
    }
    Ok(signature)
}

/// Cranelift type of a layout, or `None` when the value occupies no register.
pub(crate) fn cranelift_type(
    layout: &TypeLayout,
    target: &Target,
    name: &str,
) -> Result<Option<ir::Type>, CodegenError> {
    match &layout.kind {
        LayoutKind::Unit => Ok(None),
        LayoutKind::Scalar(ScalarKind::Bool) => Ok(Some(clif::I8)),
        LayoutKind::Scalar(ScalarKind::Char) => Ok(Some(clif::I32)),
        LayoutKind::Scalar(ScalarKind::Int { bits, .. }) => Ok(Some(int_type(*bits)?)),
        LayoutKind::Scalar(ScalarKind::Float { bits }) => match *bits {
            32 => Ok(Some(clif::F32)),
            64 => Ok(Some(clif::F64)),
            other => Err(unsupported(
                name,
                format!("{other}-bit float has no Cranelift type"),
            )),
        },
        LayoutKind::Pointer => Ok(Some(if target.pointer_width == 32 {
            clif::I32
        } else {
            clif::I64
        })),
        LayoutKind::Record(_) => Err(unsupported_type_name(name, "aggregate")),
    }
}

fn int_type(bits: u32) -> Result<ir::Type, CodegenError> {
    Ok(match bits {
        8 => clif::I8,
        16 => clif::I16,
        32 => clif::I32,
        64 => clif::I64,
        other => {
            return Err(CodegenError::UnsupportedType {
                ty: format!("{other}-bit integer"),
            });
        }
    })
}

fn unsupported_type_name(name: &str, detail: &str) -> CodegenError {
    unsupported(name, format!("{detail} values are not lowered yet"))
}

/// Cranelift variable of every lowered local; the entry is `None` when the
/// local has no register storage because its type is zero-sized.
struct Locals {
    variables: Vec<Option<Variable>>,
}

impl Locals {
    fn new(
        body: &Body,
        builder: &mut FunctionBuilder<'_>,
        target: &Target,
        name: &str,
    ) -> Result<Self, CodegenError> {
        let mut variables: Vec<Option<Variable>> = Vec::with_capacity(body.locals.len());
        for local in &body.locals {
            let layout = layout_of(&local.ty, target).map_err(|_| unsupported_type(&local.ty))?;
            let Some(ty) = cranelift_type(&layout, target, name)? else {
                variables.push(None);
                continue;
            };
            let variable = Variable::from_u32(u32::try_from(variables.len()).unwrap_or(u32::MAX));
            builder.declare_var(variable, ty);
            variables.push(Some(variable));
        }
        Ok(Self { variables })
    }

    fn variable(&self, local: Local) -> Option<Variable> {
        self.variables.get(local).copied().flatten()
    }
}

/// Lowering state of one instance.
struct Lower<'a, 'b, M: Module> {
    builder: &'a mut FunctionBuilder<'b>,
    module: &'a mut M,
    body: &'a Body,
    locals: &'a Locals,
    instances: &'a [Instance],
    target: &'a Target,
    blocks: &'a [ir::Block],
    name: &'a str,
    /// Profile id of an instrumented tier-0 instance.
    profile_id: Option<u64>,
    /// Route program-internal calls through trampoline aliases (design
    /// §12.5): tier promotion and hot reload replace callee targets live.
    indirect_calls: bool,
}

impl<M: Module> Lower<'_, '_, M> {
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
        let (Some(variable), Some(value)) = (self.locals.variable(place.local), value) else {
            return Ok(());
        };
        self.builder.def_var(variable, value);
        Ok(())
    }

    fn terminator(&mut self, terminator: &Terminator) -> Result<(), CodegenError> {
        match &terminator.kind {
            TerminatorKind::Goto(target) => {
                let block = self.block(*target)?;
                self.builder.ins().jump(block, &[]);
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
                self.builder.ins().jump(block, &[]);
                Ok(())
            }
            TerminatorKind::Return => {
                let Some(variable) = self.locals.variable(self.body.return_local) else {
                    self.builder.ins().return_(&[]);
                    return Ok(());
                };
                let value = self.builder.use_var(variable);
                self.builder.ins().return_(&[value]);
                Ok(())
            }
            TerminatorKind::Unreachable => {
                let trap = TrapCode::user(0)
                    .ok_or_else(|| unsupported(self.name, "unreachable trap code"))?;
                self.builder.ins().trap(trap);
                Ok(())
            }
        }
    }

    fn switch(
        &mut self,
        operand: &Operand,
        targets: &[(i128, BlockId)],
        otherwise: BlockId,
    ) -> Result<(), CodegenError> {
        let hint = self.operand_type(operand);
        let scrutinee = self.operand(operand, hint.as_ref())?;
        let scrutinee_type = self.builder.func.dfg.value_type(scrutinee);
        for (value, target) in targets {
            let expected = i64::try_from(*value).map_err(|_| {
                unsupported(self.name, format!("switch arm {value} exceeds 64 bits"))
            })?;
            let fallthrough = self.builder.create_block();
            let block = self.block(*target)?;
            let constant = self.builder.ins().iconst(scrutinee_type, expected);
            let condition = self.builder.ins().icmp(IntCC::Equal, scrutinee, constant);
            self.builder
                .ins()
                .brif(condition, block, &[], fallthrough, &[]);
            self.builder.switch_to_block(fallthrough);
        }
        let block = self.block(otherwise)?;
        self.builder.ins().jump(block, &[]);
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
                let signature = signature_of(&instance.body, self.target, &instance.symbol)?;
                let hints = parameter_types(&instance.body);
                let mangled = mangle(&instance.symbol);
                // Instrumented code enters callees through the registry
                // trampoline, never through the module-local definition, so
                // promotion and hot reload can swap the target live (§12.5).
                let symbol = if self.indirect_calls {
                    trampoline_alias(&mangled)
                } else {
                    mangled
                };
                (symbol, signature, hints)
            }
            None => {
                let symbol = external_symbol(callee);
                let signature = self.external_signature(args, dest)?;
                (symbol, signature, vec![None; args.len()])
            }
        };
        let function = self
            .module
            .declare_function(&symbol, ModuleLinkage::Import, &signature)
            .map_err(|error| backend_error(self.name, error))?;
        let Lower {
            module, builder, ..
        } = &mut *self;
        let reference = module.declare_func_in_func(function, builder.func);
        let mut values = Vec::with_capacity(args.len());
        for (position, arg) in args.iter().enumerate() {
            let hint = hints.get(position).and_then(|hint| hint.as_ref());
            values.push(self.operand(arg, hint)?);
        }
        let call = self.builder.ins().call(reference, &values);
        let results: Vec<Value> = self.builder.inst_results(call).to_vec();
        if let (Some(variable), Some(value)) = (self.locals.variable(dest.local), results.first()) {
            self.builder.def_var(variable, *value);
        }
        let block = self.block(next)?;
        self.builder.ins().jump(block, &[]);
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
        if let Some(variable) = self.locals.variable(dest.local) {
            self.builder.def_var(variable, value);
        }
        let block = self.block(next)?;
        self.builder.ins().jump(block, &[]);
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
        let length = bytes.len();
        let sequence = self.builder.func.dfg.num_insts();
        let data_name = format!("{}__str{sequence}", mangle(self.name));
        let mut description = DataDescription::new();
        description.set_align(1);
        description.define(bytes.into_boxed_slice());
        let data = self
            .module
            .declare_data(&data_name, ModuleLinkage::Local, false, false)
            .map_err(|error| backend_error(self.name, error))?;
        self.module
            .define_data(data, &description)
            .map_err(|error| backend_error(self.name, error))?;
        let pointer = self.module.target_config().pointer_type();
        let mut signature = self.module.make_signature();
        signature.call_conv = call_conv(self.target)?;
        signature.params.push(ir::AbiParam::new(clif::I32));
        signature.params.push(ir::AbiParam::new(pointer));
        signature.params.push(ir::AbiParam::new(pointer));
        signature.returns.push(ir::AbiParam::new(clif::I32));
        let write = self
            .module
            .declare_function("coral_write", ModuleLinkage::Import, &signature)
            .map_err(|error| backend_error(self.name, error))?;
        let Lower {
            module, builder, ..
        } = &mut *self;
        let address = module.declare_data_in_func(data, builder.func);
        let function = module.declare_func_in_func(write, builder.func);
        let address = builder.ins().global_value(pointer, address);
        let length = builder
            .ins()
            .iconst(pointer, i64::try_from(length).unwrap_or(i64::MAX));
        let stream = builder.ins().iconst(clif::I32, 1);
        builder.ins().call(function, &[stream, address, length]);
        let block = self.block(next)?;
        self.builder.ins().jump(block, &[]);
        Ok(())
    }

    /// Finds the instance a `Callee::Function` refers to, if one exists.
    ///
    /// Bodyless declarations such as `extern "C"` functions have no
    /// instance; the caller falls back to an imported symbol.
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
    ) -> Result<ir::Signature, CodegenError> {
        let mut signature = ir::Signature::new(call_conv(self.target)?);
        for (position, arg) in args.iter().enumerate() {
            let Some(ty) = self.operand_type(arg) else {
                return Err(CodegenError::InvalidConstant {
                    instance: self.name.to_owned(),
                    text: constant_text(arg),
                    ty: format!("argument {position} of an opaque callee"),
                });
            };
            let layout = layout_of(&ty, self.target).map_err(|_| unsupported_type(&ty))?;
            if let Some(clif) = cranelift_type(&layout, self.target, self.name)? {
                signature.params.push(ir::AbiParam::new(clif));
            }
        }
        if let Some(ty) = self.local_type(dest.local) {
            let layout = layout_of(&ty, self.target).map_err(|_| unsupported_type(&ty))?;
            if let Some(clif) = cranelift_type(&layout, self.target, self.name)? {
                signature.returns.push(ir::AbiParam::new(clif));
            }
        }
        Ok(signature)
    }

    fn block(&self, index: BlockId) -> Result<ir::Block, CodegenError> {
        self.blocks
            .get(index)
            .copied()
            .ok_or_else(|| unsupported(self.name, format!("missing block {index}")))
    }

    fn rvalue(
        &mut self,
        rvalue: &Rvalue,
        hint: Option<&Ty>,
    ) -> Result<Option<Value>, CodegenError> {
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
                Ok(Some(self.builder.ins().iconst(clif::I8, 0)))
            }
            Rvalue::Repeat(_, count) => {
                Err(unsupported(self.name, format!("array repeat of {count}")))
            }
            Rvalue::TensorOp(kind, _) => {
                Err(unsupported(self.name, format!("tensor operation {kind:?}")))
            }
        }
    }

    fn operand(&mut self, operand: &Operand, hint: Option<&Ty>) -> Result<Value, CodegenError> {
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
                constant::constant(self.builder, text, ty, self.target, self.name)
            }
            Operand::FnRef(name) => Err(unsupported(
                self.name,
                format!("function item `{name}` used as a value"),
            )),
        }
    }

    fn place(&mut self, place: &Place) -> Result<Value, CodegenError> {
        self.reject_projections(place, "operand")?;
        let Some(variable) = self.locals.variable(place.local) else {
            return Err(unsupported(
                self.name,
                format!("local {} has no register storage", place.local),
            ));
        };
        Ok(self.builder.use_var(variable))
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
        lhs: Value,
        rhs: Value,
        ty: &Ty,
    ) -> Result<Value, CodegenError> {
        let layout = layout_of(ty, self.target).map_err(|_| unsupported_type(ty))?;
        let lhs_type = self.builder.func.dfg.value_type(lhs);
        let rhs_type = self.builder.func.dfg.value_type(rhs);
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
        lhs: Value,
        rhs: Value,
        signed: bool,
    ) -> Result<Value, CodegenError> {
        if op.is_comparison() {
            let Some(condition) = int_condition(op, signed) else {
                return Err(unsupported(self.name, format!("comparison {op:?}")));
            };
            let flag = self.builder.ins().icmp(condition, lhs, rhs);
            return Ok(self.bool_result(flag));
        }
        let value = match op {
            BinaryOpKind::Add => self.builder.ins().iadd(lhs, rhs),
            BinaryOpKind::Sub => self.builder.ins().isub(lhs, rhs),
            BinaryOpKind::Mul => self.builder.ins().imul(lhs, rhs),
            BinaryOpKind::Div if signed => self.builder.ins().sdiv(lhs, rhs),
            BinaryOpKind::Div => self.builder.ins().udiv(lhs, rhs),
            BinaryOpKind::Rem if signed => self.builder.ins().srem(lhs, rhs),
            BinaryOpKind::Rem => self.builder.ins().urem(lhs, rhs),
            BinaryOpKind::Shl => self.builder.ins().ishl(lhs, rhs),
            BinaryOpKind::Shr if signed => self.builder.ins().sshr(lhs, rhs),
            BinaryOpKind::Shr => self.builder.ins().ushr(lhs, rhs),
            BinaryOpKind::BitAnd | BinaryOpKind::And => self.builder.ins().band(lhs, rhs),
            BinaryOpKind::BitOr | BinaryOpKind::Or => self.builder.ins().bor(lhs, rhs),
            BinaryOpKind::BitXor => self.builder.ins().bxor(lhs, rhs),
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
        Ok(value)
    }

    fn binary_float(
        &mut self,
        op: BinaryOpKind,
        lhs: Value,
        rhs: Value,
    ) -> Result<Value, CodegenError> {
        if op.is_comparison() {
            let Some(condition) = float_condition(op) else {
                return Err(unsupported(self.name, format!("comparison {op:?}")));
            };
            let flag = self.builder.ins().fcmp(condition, lhs, rhs);
            return Ok(self.bool_result(flag));
        }
        let value = match op {
            BinaryOpKind::Add => self.builder.ins().fadd(lhs, rhs),
            BinaryOpKind::Sub => self.builder.ins().fsub(lhs, rhs),
            BinaryOpKind::Mul => self.builder.ins().fmul(lhs, rhs),
            BinaryOpKind::Div => self.builder.ins().fdiv(lhs, rhs),
            other => {
                return Err(unsupported(self.name, format!("float binary {other:?}")));
            }
        };
        Ok(value)
    }

    fn binary_bool(
        &mut self,
        op: BinaryOpKind,
        lhs: Value,
        rhs: Value,
    ) -> Result<Value, CodegenError> {
        let value = match op {
            BinaryOpKind::And => self.builder.ins().band(lhs, rhs),
            BinaryOpKind::Or => self.builder.ins().bor(lhs, rhs),
            BinaryOpKind::Eq => {
                let flag = self.builder.ins().icmp(IntCC::Equal, lhs, rhs);
                self.bool_result(flag)
            }
            BinaryOpKind::Ne => {
                let flag = self.builder.ins().icmp(IntCC::NotEqual, lhs, rhs);
                self.bool_result(flag)
            }
            other => {
                return Err(unsupported(self.name, format!("bool binary {other:?}")));
            }
        };
        Ok(value)
    }

    fn unary(&mut self, op: UnaryOpKind, value: Value, ty: &Ty) -> Result<Value, CodegenError> {
        let layout = layout_of(ty, self.target).map_err(|_| unsupported_type(ty))?;
        let value_type = self.builder.func.dfg.value_type(value);
        match op {
            UnaryOpKind::Neg => match &layout.kind {
                LayoutKind::Scalar(ScalarKind::Float { .. }) => Ok(self.builder.ins().fneg(value)),
                LayoutKind::Scalar(_) | LayoutKind::Pointer => {
                    let zero = self.builder.ins().iconst(value_type, 0);
                    Ok(self.builder.ins().isub(zero, value))
                }
                _ => Err(unsupported(self.name, format!("negation of {ty:?}"))),
            },
            UnaryOpKind::Not => match &layout.kind {
                LayoutKind::Scalar(ScalarKind::Bool) => {
                    let one = self.builder.ins().iconst(clif::I8, 1);
                    Ok(self.builder.ins().bxor(value, one))
                }
                LayoutKind::Scalar(ScalarKind::Int { .. }) => Ok(self.builder.ins().bnot(value)),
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

    fn deref(&mut self, value: Value, ty: &Ty) -> Result<Value, CodegenError> {
        let (Ty::Ref { inner, .. } | Ty::Ptr { inner, .. }) = ty else {
            return Err(unsupported(self.name, format!("dereference of {ty:?}")));
        };
        let layout = layout_of(inner, self.target).map_err(|_| unsupported_type(inner))?;
        let Some(pointee) = cranelift_type(&layout, self.target, self.name)? else {
            return Err(unsupported(self.name, format!("dereference of {ty:?}")));
        };
        Ok(self.builder.ins().load(pointee, MemFlags::new(), value, 0))
    }

    fn cast(&mut self, value: Value, source_ty: &Ty, ty: &Ty) -> Result<Value, CodegenError> {
        let layout = layout_of(ty, self.target).map_err(|_| unsupported_type(ty))?;
        let Some(target) = cranelift_type(&layout, self.target, self.name)? else {
            return Err(unsupported_type(ty));
        };
        let source_layout =
            layout_of(source_ty, self.target).map_err(|_| unsupported_type(source_ty))?;
        let source = self.builder.func.dfg.value_type(value);
        self.coerce(value, source, target, &source_layout, &layout)
    }

    /// Widens, narrows or converts between two Cranelift types.
    ///
    /// Widening and int→float conversions follow the source signedness
    /// (spec §3.5: sign extension, two's complement); float→int conversions
    /// follow the target signedness and saturate.
    fn coerce(
        &mut self,
        value: Value,
        from: ir::Type,
        to: ir::Type,
        source_layout: &TypeLayout,
        target_layout: &TypeLayout,
    ) -> Result<Value, CodegenError> {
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
        let (from_bits, from_float) = type_shape(from);
        let (to_bits, to_float) = type_shape(to);
        match (from_float, to_float) {
            (false, false) if to_bits > from_bits => Ok(if signed_from {
                self.builder.ins().sextend(to, value)
            } else {
                self.builder.ins().uextend(to, value)
            }),
            (false, false) => Ok(self.builder.ins().ireduce(to, value)),
            (false, true) => Ok(if signed_from {
                self.builder.ins().fcvt_from_sint(to, value)
            } else {
                self.builder.ins().fcvt_from_uint(to, value)
            }),
            (true, false) => Ok(if signed_to {
                self.builder.ins().fcvt_to_sint_sat(to, value)
            } else {
                self.builder.ins().fcvt_to_uint_sat(to, value)
            }),
            (true, true) if to_bits > from_bits => Ok(self.builder.ins().fpromote(to, value)),
            (true, true) => Ok(self.builder.ins().fdemote(to, value)),
        }
    }

    /// Narrows a comparison flag, which Cranelift yields in the compared type,
    /// to the one-byte `bool` representation.
    fn bool_result(&mut self, flag: Value) -> Value {
        let flag_type = self.builder.func.dfg.value_type(flag);
        if flag_type == clif::I8 {
            return flag;
        }
        self.builder.ins().ireduce(clif::I8, flag)
    }
}

impl<M: Module> BodyLocals for Lower<'_, '_, M> {
    fn body(&self) -> &Body {
        self.body
    }
}

fn int_condition(op: BinaryOpKind, signed: bool) -> Option<IntCC> {
    Some(match (op, signed) {
        (BinaryOpKind::Eq, _) => IntCC::Equal,
        (BinaryOpKind::Ne, _) => IntCC::NotEqual,
        (BinaryOpKind::Lt, true) => IntCC::SignedLessThan,
        (BinaryOpKind::Lt, false) => IntCC::UnsignedLessThan,
        (BinaryOpKind::Le, true) => IntCC::SignedLessThanOrEqual,
        (BinaryOpKind::Le, false) => IntCC::UnsignedLessThanOrEqual,
        (BinaryOpKind::Gt, true) => IntCC::SignedGreaterThan,
        (BinaryOpKind::Gt, false) => IntCC::UnsignedGreaterThan,
        (BinaryOpKind::Ge, true) => IntCC::SignedGreaterThanOrEqual,
        (BinaryOpKind::Ge, false) => IntCC::UnsignedGreaterThanOrEqual,
        _ => return None,
    })
}

fn float_condition(op: BinaryOpKind) -> Option<FloatCC> {
    Some(match op {
        BinaryOpKind::Eq => FloatCC::Equal,
        BinaryOpKind::Ne => FloatCC::NotEqual,
        BinaryOpKind::Lt => FloatCC::LessThan,
        BinaryOpKind::Le => FloatCC::LessThanOrEqual,
        BinaryOpKind::Gt => FloatCC::GreaterThan,
        BinaryOpKind::Ge => FloatCC::GreaterThanOrEqual,
        _ => return None,
    })
}

fn type_shape(ty: ir::Type) -> (u32, bool) {
    match ty {
        clif::I8 => (8, false),
        clif::I16 => (16, false),
        clif::I32 => (32, false),
        clif::I64 => (64, false),
        clif::F32 => (32, true),
        clif::F64 => (64, true),
        _ => (0, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::isa::CallConv;

    #[test]
    fn call_convention_follows_the_target() {
        let target = Target::new("x86_64-pc-windows-msvc".to_owned());
        let target = target.expect("the shared table knows the host triple");
        assert_eq!(
            call_conv(&target).expect("windows has a calling convention"),
            CallConv::WindowsFastcall
        );
        let unix = Target::new("x86_64-unknown-linux-gnu".to_owned()).expect("known triple");
        assert_eq!(
            call_conv(&unix).expect("linux has a calling convention"),
            CallConv::SystemV
        );
    }
}
