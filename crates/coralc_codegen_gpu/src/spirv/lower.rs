//! Lowering of device MonoMIR instances to SPIR-V functions.
//!
//! Every instance becomes one SPIR-V function with a flat *state machine*
//! body: MIR basic blocks turn into `OpSwitch` arms selected by a function
//! variable holding the block id. Arbitrary (including cyclic) control flow
//! therefore maps onto one outer `loop` with a structured `switch`, and
//! `return` normalizes to storing the exit state. Kernels take scalar
//! parameters through a push-constant block and `&gpu::DeviceSlice<T>`
//! parameters through storage-buffer descriptors (`DescriptorSet 0`,
//! `Binding` in parameter order); device helpers take scalar parameters
//! directly.
//!
//! Functions that execute `thread::sync` use a *sweep scheduler* instead of
//! the per-lane switch: every pass over the function visits the blocks in
//! index order, running each block only for the lanes parked at it, and the
//! rendezvous itself is hoisted to a slot every lane still in the pass
//! executes. A per-lane switch lets lanes that skipped an `if` arm reach the
//! barrier state a dispatch iteration before the lanes inside the arm, which
//! executes `OpControlBarrier` under a partial mask — undefined behaviour in
//! SPIR-V, miscompiled by drivers at some workgroup sizes. The sweep keeps
//! every barrier in convergent control flow: lanes never leave the pass until
//! a workgroup-wide arrival count shows that every lane has returned.
//!
//! Element reads arrive from MIR as `Clone::clone` intrinsic calls on an
//! indexed place and element writes as assignments with an `Index`
//! projection; both lower to `OpAccessChain` into the descriptor's runtime
//! array. Execution-model builtins map to input built-ins, `OpControlBarrier`
//! and `OpMemoryBarrier` (draft §10.1/§10.4).

use std::collections::{BTreeMap, BTreeSet};

use coralc_ast::expressions::{BinaryOpKind, UnaryOpKind};
use coralc_codegen::CodegenError;
use coralc_codegen::abi::bitwise_copyable;
use coralc_codegen::literals::{fits_signed, fits_unsigned, parse_float, parse_int, parse_uint};
use coralc_codegen::symbols::mangle;
use coralc_mir::{
    AggregateKind, BlockId, Body, Callee, DropKind, Local, Operand, Place, Projection, Rvalue,
    Statement, StatementKind, Terminator, TerminatorKind,
};
use coralc_mono::Instance;
use coralc_typeck::{ConstArgTy, FloatTy, GenericArgTy, IntTy, Ty, UintTy};

use super::FnUsage;
use super::asm::{Module, builtin, decoration, op, storage};

/// Machine shape of a scalar Coral type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    Bool,
    Int { bits: u32, signed: bool },
    Float { bits: u32 },
}

impl Shape {
    fn uint32() -> Self {
        Self::Int {
            bits: 32,
            signed: false,
        }
    }

    fn ty_id(self, module: &mut Module) -> u32 {
        match self {
            Self::Bool => module.bool_ty(),
            Self::Int { bits, signed } => module.int(bits, signed),
            Self::Float { bits } => module.float(bits),
        }
    }

    fn bytes(self) -> u32 {
        match self {
            Self::Bool => 1,
            Self::Int { bits, .. } | Self::Float { bits } => bits / 8,
        }
    }
}

/// Value of one lowered expression.
#[derive(Clone, Copy)]
struct Value {
    id: u32,
    shape: Shape,
}

/// Storage role of one local.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Unit,
    Scalar(Shape),
    /// `&gpu::DeviceSlice<T>` parameter: a storage-buffer descriptor.
    Buffer(Shape),
    /// `&gpu::Shared<[T; N]>` handle: a workgroup-storage array variable.
    Shared {
        shape: Shape,
        len: u32,
    },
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

/// Builds a backend error for `instance`.
fn backend_error(instance: &str, detail: impl Into<String>) -> CodegenError {
    CodegenError::Backend {
        backend: "spirv",
        instance: instance.to_owned(),
        detail: detail.into(),
    }
}

/// Whether `ty` is `Result<_, _>`.
fn result_type(ty: &Ty) -> bool {
    matches!(ty, Ty::External { path, .. } if path.last().is_some_and(|name| name == "Result"))
}

/// Shape of a scalar device type; `None` for unit.
fn shape_of_ty(ty: &Ty) -> Result<Option<Shape>, CodegenError> {
    Ok(match ty {
        Ty::Unit => None,
        Ty::Bool => Some(Shape::Bool),
        Ty::Int(int) => Some(Shape::Int {
            bits: match int {
                IntTy::I32 => 32,
                IntTy::I64 => 64,
                _ => return Err(unsupported_type(ty)),
            },
            signed: true,
        }),
        Ty::Uint(uint) => Some(Shape::Int {
            bits: match uint {
                UintTy::U32 => 32,
                UintTy::U64 => 64,
                _ => return Err(unsupported_type(ty)),
            },
            signed: false,
        }),
        Ty::Float(float) => Some(Shape::Float {
            bits: match float {
                FloatTy::F32 => 32,
                FloatTy::F64 => 64,
                _ => return Err(unsupported_type(ty)),
            },
        }),
        _ => return Err(unsupported_type(ty)),
    })
}

/// Element type of a `&gpu::DeviceSlice<T>` reference.
fn device_slice_element(ty: &Ty) -> Option<&Ty> {
    match ty {
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => device_slice_element(inner),
        Ty::External { path, args } if path.last().map(String::as_str) == Some("DeviceSlice") => {
            args.iter().find_map(|arg| match arg {
                GenericArgTy::Type(ty) => Some(ty),
                _ => None,
            })
        }
        _ => None,
    }
}

/// Shared slot carried by a plain copy or move between locals, when the
/// source local already holds one.
fn shared_value_slot(rvalue: &Rvalue, slots: &[Option<Slot>]) -> Option<Slot> {
    let place = match rvalue {
        Rvalue::Use(Operand::Copy(place) | Operand::Move(place))
        | Rvalue::Copy(place)
        | Rvalue::Move(place) => place,
        _ => return None,
    };
    if !place.projections.is_empty() {
        return None;
    }
    match slots.get(place.local).copied().flatten() {
        Some(slot @ Slot::Shared { .. }) => Some(slot),
        _ => None,
    }
}

/// Slot of one parameter local.
fn param_slot(ty: &Ty) -> Result<Slot, CodegenError> {
    if let Some(element) = device_slice_element(ty) {
        let Some(shape) = shape_of_ty(element)? else {
            return Err(unsupported_type(element));
        };
        if shape == Shape::Bool {
            return Err(CodegenError::UnsupportedType {
                ty: "bool device-slice element".to_owned(),
            });
        }
        return Ok(Slot::Buffer(shape));
    }
    Ok(match shape_of_ty(ty)? {
        Some(shape) => Slot::Scalar(shape),
        None => Slot::Unit,
    })
}

/// Slot of a `&gpu::Shared<[T; N]>` handle type; `None` for every other type.
fn shared_slot(ty: &Ty) -> Result<Option<Slot>, CodegenError> {
    let (Ty::Ref { inner, .. } | Ty::Ptr { inner, .. }) = ty else {
        return Ok(None);
    };
    let Ty::External { path, args } = &**inner else {
        return Ok(None);
    };
    if path.last().map(String::as_str) != Some("Shared") {
        return Ok(None);
    }
    let Some(GenericArgTy::Type(array)) = args.first() else {
        return Err(unsupported_type(inner));
    };
    let Ty::Array(element, len) = array else {
        return Err(unsupported_type(array));
    };
    let Some(shape) = shape_of_ty(element)? else {
        return Err(unsupported_type(element));
    };
    if shape == Shape::Bool {
        return Err(CodegenError::UnsupportedType {
            ty: "bool workgroup-shared element".to_owned(),
        });
    }
    let ConstArgTy::Literal(text) = len else {
        return Err(CodegenError::UnsupportedType {
            ty: format!("workgroup-shared length {len:?}"),
        });
    };
    let Some(len) = parse_uint(text) else {
        return Err(CodegenError::UnsupportedType {
            ty: format!("workgroup-shared length `{text}`"),
        });
    };
    let len = u32::try_from(len).map_err(|_| CodegenError::UnsupportedType {
        ty: format!("workgroup-shared length `{text}`"),
    })?;
    Ok(Some(Slot::Shared { shape, len }))
}

fn pointee(ty: &Ty) -> Option<Ty> {
    match ty {
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => Some((**inner).clone()),
        _ => None,
    }
}

fn element_of(ty: &Ty) -> Option<Ty> {
    match ty {
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => element_of(inner),
        Ty::Slice(inner) | Ty::Vec(inner) => Some((**inner).clone()),
        Ty::Array(inner, _) => Some((**inner).clone()),
        Ty::External { path, args }
            if matches!(
                path.last().map(String::as_str),
                Some("DeviceSlice" | "Shared")
            ) =>
        {
            let inner = args.iter().find_map(|arg| match arg {
                GenericArgTy::Type(ty) => Some(ty),
                _ => None,
            })?;
            // A device slice indexes its element directly; a shared handle
            // indexes the array it wraps.
            if path.last().map(String::as_str) == Some("Shared") {
                element_of(inner)
            } else {
                Some(inner.clone())
            }
        }
        _ => None,
    }
}

/// Type reached by applying `projections` to `ty`.
fn project_ty(ty: &Ty, projections: &[Projection]) -> Option<Ty> {
    let mut ty = ty.clone();
    for projection in projections {
        ty = match projection {
            Projection::Deref => pointee(&ty)?,
            Projection::Index(_) => element_of(&ty)?,
            _ => return None,
        };
    }
    Some(ty)
}

/// Shape of a lowered place, when statically known.
fn place_shape(place: &Place, body: &Body, slots: &[Option<Slot>]) -> Option<Shape> {
    if place.projections.is_empty() {
        return match slots.get(place.local).copied().flatten() {
            Some(Slot::Scalar(shape)) => Some(shape),
            _ => None,
        };
    }
    let ty = project_ty(&body.locals.get(place.local)?.ty, &place.projections)?;
    shape_of_ty(&ty).ok().flatten()
}

fn operand_shape(operand: &Operand, body: &Body, slots: &[Option<Slot>]) -> Option<Shape> {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => place_shape(place, body, slots),
        _ => None,
    }
}

fn rvalue_shape(rvalue: &Rvalue, body: &Body, slots: &[Option<Slot>]) -> Option<Shape> {
    match rvalue {
        Rvalue::Use(operand) => operand_shape(operand, body, slots),
        Rvalue::Copy(place) | Rvalue::Move(place) => place_shape(place, body, slots),
        Rvalue::BinaryOp(kind, lhs, rhs) => {
            if kind.is_comparison() || matches!(kind, BinaryOpKind::And | BinaryOpKind::Or) {
                Some(Shape::Bool)
            } else {
                operand_shape(lhs, body, slots).or_else(|| operand_shape(rhs, body, slots))
            }
        }
        Rvalue::UnaryOp(_, operand) => operand_shape(operand, body, slots),
        Rvalue::Cast(_, ty) => shape_of_ty(ty).ok().flatten(),
        Rvalue::DropFlag(_) => Some(Shape::Bool),
        Rvalue::Len(_) => Some(Shape::uint32()),
        _ => None,
    }
}

/// Slot a call writes into its destination.
fn call_slot(
    callee: &Callee,
    args: &[Operand],
    body: &Body,
    slots: &[Option<Slot>],
    instances: &[&Instance],
) -> Result<Option<Slot>, CodegenError> {
    match callee {
        Callee::Intrinsic(name) if name == "Clone::clone" => {
            let Some(Operand::Copy(place) | Operand::Move(place)) = args.first() else {
                return Ok(None);
            };
            Ok(place_shape(place, body, slots).map(Slot::Scalar))
        }
        Callee::Intrinsic(name) if name.starts_with("thread::") => {
            if name == "thread::sync" || name.starts_with("thread::fence:") {
                Ok(Some(Slot::Unit))
            } else {
                Ok(Some(Slot::Scalar(Shape::uint32())))
            }
        }
        Callee::Intrinsic(name) if name == "f32::is_finite" => Ok(Some(Slot::Scalar(Shape::Bool))),
        Callee::Function {
            module,
            name,
            type_args,
            ..
        } => {
            let found = instances.iter().copied().find(|instance| {
                &instance.body.module == module
                    && &instance.body.name == name
                    && (type_args.is_empty() || instance.key.types == *type_args)
            });
            let Some(instance) = found else {
                return Ok(None);
            };
            let ret = match instance.body.locals.first() {
                Some(local) => shape_of_ty(&local.ty)?.map(Slot::Scalar),
                None => None,
            };
            Ok(Some(ret.unwrap_or(Slot::Unit)))
        }
        _ => Ok(None),
    }
}

fn merge_slot(
    slots: &mut [Option<Slot>],
    local: Local,
    slot: Slot,
    name: &str,
    changed: &mut bool,
) -> Result<(), CodegenError> {
    match slots.get(local).copied().flatten() {
        None => {
            slots[local] = Some(slot);
            *changed = true;
            Ok(())
        }
        Some(existing) if existing == slot => Ok(()),
        Some(_) => Err(unsupported(
            name,
            format!("conflicting local types for local {local}"),
        )),
    }
}

/// Infers the storage slot of every local from parameter declarations and
/// assignments; MIR destinations of compiler temporaries carry no reliable
/// type of their own.
fn infer_slots(
    body: &Body,
    instances: &[&Instance],
    name: &str,
) -> Result<Vec<Option<Slot>>, CodegenError> {
    let mut slots: Vec<Option<Slot>> = vec![None; body.locals.len()];
    for (index, local) in body.locals.iter().enumerate().skip(1).take(body.arg_count) {
        slots[index] = Some(param_slot(&local.ty)?);
    }
    if let Some(local) = body.locals.get(body.return_local) {
        slots[body.return_local] = Some(if result_type(&local.ty) {
            Slot::Unit
        } else {
            match shape_of_ty(&local.ty)? {
                Some(shape) => Slot::Scalar(shape),
                None => Slot::Unit,
            }
        });
    }
    let mut changed = true;
    let mut rounds = 0usize;
    while changed {
        changed = false;
        rounds += 1;
        if rounds > body.locals.len() * 2 + 4 {
            return Err(unsupported(name, "local type inference did not converge"));
        }
        for block in &body.blocks {
            for statement in &block.statements {
                if let StatementKind::Assign(place, rvalue) = &statement.kind
                    && place.projections.is_empty()
                {
                    let shape = rvalue_shape(rvalue, body, &slots).or_else(|| {
                        // A bare constant carries no type of its own, but a
                        // constant destination's declared type is reliable.
                        if matches!(rvalue, Rvalue::Use(Operand::Constant(_))) {
                            body.locals
                                .get(place.local)
                                .and_then(|local| shape_of_ty(&local.ty).ok().flatten())
                        } else {
                            None
                        }
                    });
                    if let Some(shape) = shape {
                        merge_slot(
                            &mut slots,
                            place.local,
                            Slot::Scalar(shape),
                            name,
                            &mut changed,
                        )?;
                    }
                    if let Some(slot) = shared_value_slot(rvalue, &slots) {
                        merge_slot(&mut slots, place.local, slot, name, &mut changed)?;
                    }
                }
            }
            if let Some(Terminator {
                kind:
                    TerminatorKind::Call {
                        callee, args, dest, ..
                    },
                ..
            }) = &block.terminator
                && dest.projections.is_empty()
            {
                if let Callee::Intrinsic(intrinsic) = callee
                    && intrinsic == "gpu::shared"
                {
                    if let Some(local) = body.locals.get(dest.local)
                        && let Some(slot) = shared_slot(&local.ty)?
                    {
                        merge_slot(&mut slots, dest.local, slot, name, &mut changed)?;
                    }
                } else if let Some(slot) = call_slot(callee, args, body, &slots, instances)? {
                    merge_slot(&mut slots, dest.local, slot, name, &mut changed)?;
                }
            }
        }
    }
    Ok(slots)
}

fn align_up(value: u32, align: u32) -> u32 {
    value.div_ceil(align) * align
}

/// Declares a storage-buffer descriptor for one `&gpu::DeviceSlice<T>`
/// parameter: a block wrapping a runtime array of `T`.
fn declare_storage_buffer(
    module: &mut Module,
    element: Shape,
    binding: u32,
    name: Option<&str>,
) -> u32 {
    let element_ty = element.ty_id(module);
    let array = module.runtime_array(element_ty);
    module.decorate(array, decoration::ARRAY_STRIDE, &[element.bytes()]);
    let structure = module.struct_ty(&[array]);
    module.decorate(structure, decoration::BLOCK, &[]);
    module.member_decorate(structure, 0, decoration::OFFSET, &[0]);
    let pointer = module.pointer(storage::STORAGE_BUFFER, structure);
    let var = module.global_variable(pointer, storage::STORAGE_BUFFER);
    module.decorate(var, decoration::DESCRIPTOR_SET, &[0]);
    module.decorate(var, decoration::BINDING, &[binding]);
    if let Some(name) = name {
        module.name(var, name);
    }
    var
}

/// Declares the push-constant block carrying the scalar kernel parameters.
fn declare_push_constants(
    module: &mut Module,
    scalars: &[(Local, Shape, Option<String>)],
    kernel: &str,
) -> u32 {
    let mut members = Vec::with_capacity(scalars.len());
    let mut offsets = Vec::with_capacity(scalars.len());
    let mut offset = 0u32;
    for (_, shape, _) in scalars {
        let align = if shape.bytes() == 8 { 8 } else { 4 };
        offset = align_up(offset, align);
        offsets.push(offset);
        offset += shape.bytes();
        members.push(shape.ty_id(module));
    }
    let structure = module.struct_ty(&members);
    module.decorate(structure, decoration::BLOCK, &[]);
    for (member, offset) in offsets.iter().enumerate() {
        let member = u32::try_from(member).expect("member index fits u32");
        module.member_decorate(structure, member, decoration::OFFSET, &[*offset]);
    }
    let pointer = module.pointer(storage::PUSH_CONSTANT, structure);
    let var = module.global_variable(pointer, storage::PUSH_CONSTANT);
    module.name(var, &format!("{kernel}.params"));
    var
}

/// Whether a body calls `thread::sync`, which makes its lowering use the
/// sweep scheduler so the barrier stays in convergent control flow.
fn body_has_sync(body: &Body) -> bool {
    body.blocks.iter().any(|block| {
        matches!(
            block.terminator.as_ref().map(|terminator| &terminator.kind),
            Some(TerminatorKind::Call { callee: Callee::Intrinsic(name), .. })
                if name == "thread::sync"
        )
    })
}

/// Identity of one monomorphized instance: source module path and item name.
type FnKey = (Vec<String>, String);

/// Names `(module, name)` of the instances that execute `thread::sync`,
/// directly or through a callee.
///
/// Calls into such helpers are rejected: the call instruction would sit in a
/// per-lane dispatch region, so the helper's barrier would run under a
/// partial mask.
fn barrier_closure(instances: &[&Instance]) -> BTreeSet<FnKey> {
    let mut edges: Vec<(FnKey, Vec<FnKey>, bool)> = Vec::new();
    for instance in instances {
        let key = (instance.body.module.clone(), instance.body.name.clone());
        let mut callees = Vec::new();
        let mut direct = false;
        for block in &instance.body.blocks {
            let Some(Terminator {
                kind: TerminatorKind::Call { callee, .. },
                ..
            }) = &block.terminator
            else {
                continue;
            };
            match callee {
                Callee::Intrinsic(name) if name == "thread::sync" => direct = true,
                Callee::Function { module, name, .. } => {
                    callees.push((module.clone(), name.clone()));
                }
                _ => {}
            }
        }
        edges.push((key, callees, direct));
    }
    let mut closure: BTreeSet<FnKey> = edges
        .iter()
        .filter(|(_, _, direct)| *direct)
        .map(|(key, _, _)| key.clone())
        .collect();
    loop {
        let mut changed = false;
        for (key, callees, _) in &edges {
            if closure.contains(key) {
                continue;
            }
            if callees.iter().any(|callee| closure.contains(callee)) {
                closure.insert(key.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    closure
}

/// Lowers one monomorphized instance into a SPIR-V function appended to
/// `module.funcs`.
pub(crate) fn lower_instance(
    module: &mut Module,
    instance: &Instance,
    instances: &[&Instance],
    symbol: &str,
    fn_id: u32,
    is_kernel: bool,
    fn_ids: &BTreeMap<String, u32>,
) -> Result<FnUsage, CodegenError> {
    let body = &instance.body;
    let result_kernel = body
        .locals
        .first()
        .is_some_and(|local| result_type(&local.ty));
    if is_kernel {
        if !matches!(body.locals.first().map(|local| &local.ty), Some(Ty::Unit)) && !result_kernel {
            return Err(backend_error(
                symbol,
                "a kernel entry point must return `()` or `Result<(), E>`",
            ));
        }
    } else if result_kernel {
        return Err(backend_error(
            symbol,
            "device functions returning `Result` are not supported yet",
        ));
    }
    let slots = infer_slots(body, instances, symbol)?;
    let barrier_fns = barrier_closure(instances);
    module.name(fn_id, symbol);
    let lower = Lowerer::new(
        module,
        body,
        instances,
        fn_ids,
        &barrier_fns,
        symbol,
        fn_id,
        is_kernel,
        slots,
    )?;
    lower.run()
}

/// One instance under lowering.
struct Lowerer<'a> {
    module: &'a mut Module,
    instances: &'a [&'a Instance],
    fn_ids: &'a BTreeMap<String, u32>,
    barrier_fns: &'a BTreeSet<FnKey>,
    body: &'a Body,
    name: &'a str,
    slots: Vec<Option<Slot>>,
    vars: Vec<Option<u32>>,
    kernel_buffers: Vec<(Local, u32)>,
    shared_vars: Vec<(Local, u32)>,
    push: Option<(u32, Vec<(Local, u32)>)>,
    labels: Vec<u32>,
    state: u32,
    entry_label: u32,
    loop_label: u32,
    dispatch_label: u32,
    contin_label: u32,
    merge_label: u32,
    sd_exit_label: u32,
    swmerge_label: u32,
    /// End of the current emission unit: block terminators branch here
    /// instead of always returning to the dispatch loop.
    region_end: u32,
    /// Workgroup arrival counter of a sweep function.
    done: Option<u32>,
    /// Launch error-slot descriptor of a `Result`-returning kernel.
    error_slot: Option<u32>,
    /// Aggregate definitions seen for locals; kernel returns consult them to
    /// recover the `Ok`/`Err` variant of a `Result` construction.
    aggregates: BTreeMap<Local, (AggregateKind, Vec<Operand>)>,
    is_kernel: bool,
    ret_shape: Option<Shape>,
    fn_id: u32,
    builtins_used: BTreeSet<u32>,
    callees: Vec<u32>,
    globals: Vec<u32>,
}

impl<'a> Lowerer<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        module: &'a mut Module,
        body: &'a Body,
        instances: &'a [&'a Instance],
        fn_ids: &'a BTreeMap<String, u32>,
        barrier_fns: &'a BTreeSet<FnKey>,
        name: &'a str,
        fn_id: u32,
        is_kernel: bool,
        slots: Vec<Option<Slot>>,
    ) -> Result<Self, CodegenError> {
        let ret_shape = match body.locals.first() {
            Some(local) if result_type(&local.ty) => None,
            Some(local) => shape_of_ty(&local.ty)?,
            None => None,
        };
        let labels: Vec<u32> = (0..body.blocks.len()).map(|_| module.id()).collect();
        let state = module.id();
        let entry_label = module.id();
        let loop_label = module.id();
        let dispatch_label = module.id();
        let contin_label = module.id();
        let merge_label = module.id();
        let sd_exit_label = module.id();
        let swmerge_label = module.id();
        let mut globals = Vec::new();
        let mut kernel_buffers = Vec::new();
        let mut push = None;
        let mut error_slot = None;
        if is_kernel {
            let mut scalars: Vec<(Local, Shape, Option<String>)> = Vec::new();
            let mut binding = 0u32;
            for index in 1..=body.arg_count {
                let Some(local) = body.locals.get(index) else {
                    continue;
                };
                match param_slot(&local.ty)? {
                    Slot::Scalar(shape) => {
                        if shape == Shape::Bool {
                            return Err(backend_error(
                                name,
                                "bool kernel parameters have no push-constant encoding",
                            ));
                        }
                        scalars.push((index, shape, local.name.clone()));
                    }
                    Slot::Buffer(shape) => {
                        let var =
                            declare_storage_buffer(module, shape, binding, local.name.as_deref());
                        binding += 1;
                        kernel_buffers.push((index, var));
                        globals.push(var);
                    }
                    Slot::Unit => {
                        return Err(backend_error(name, "unit kernel parameter"));
                    }
                    Slot::Shared { .. } => {
                        return Err(backend_error(name, "workgroup-shared kernel parameter"));
                    }
                }
            }
            if body
                .locals
                .first()
                .is_some_and(|local| result_type(&local.ty))
            {
                // A `Result`-returning kernel receives the launch error slot
                // as a hidden trailing storage buffer `{ code, payload }`
                // (8-byte little-endian ABI shared with the runtime).
                let uint = module.uint();
                let structure = module.struct_ty(&[uint, uint]);
                module.decorate(structure, decoration::BLOCK, &[]);
                module.member_decorate(structure, 0, decoration::OFFSET, &[0]);
                module.member_decorate(structure, 1, decoration::OFFSET, &[4]);
                let pointer = module.pointer(storage::STORAGE_BUFFER, structure);
                let var = module.global_variable(pointer, storage::STORAGE_BUFFER);
                module.decorate(var, decoration::DESCRIPTOR_SET, &[0]);
                module.decorate(var, decoration::BINDING, &[binding]);
                module.name(var, &format!("{name}.errorslot"));
                globals.push(var);
                error_slot = Some(var);
            }
            if !scalars.is_empty() {
                let var = declare_push_constants(module, &scalars, name);
                globals.insert(0, var);
                push = Some((
                    var,
                    scalars
                        .iter()
                        .enumerate()
                        .map(|(member, (local, _, _))| {
                            (
                                *local,
                                u32::try_from(member).expect("member index fits u32"),
                            )
                        })
                        .collect(),
                ));
            }
        }
        Ok(Self {
            module,
            instances,
            fn_ids,
            barrier_fns,
            body,
            name,
            slots,
            vars: vec![None; body.locals.len()],
            kernel_buffers,
            shared_vars: Vec::new(),
            push,
            labels,
            state,
            entry_label,
            loop_label,
            dispatch_label,
            contin_label,
            merge_label,
            sd_exit_label,
            swmerge_label,
            region_end: contin_label,
            done: None,
            error_slot,
            aggregates: BTreeMap::new(),
            is_kernel,
            ret_shape,
            fn_id,
            builtins_used: BTreeSet::new(),
            callees: Vec::new(),
            globals,
        })
    }

    fn run(mut self) -> Result<FnUsage, CodegenError> {
        let body = self.body;
        let ret_ty = match self.ret_shape {
            Some(shape) => shape.ty_id(self.module),
            None => self.module.void(),
        };
        let mut param_tys = Vec::new();
        let mut param_locals = Vec::new();
        if !self.is_kernel {
            for index in 1..=body.arg_count {
                let Some(local) = body.locals.get(index) else {
                    continue;
                };
                match param_slot(&local.ty)? {
                    Slot::Scalar(shape) => {
                        param_tys.push(shape.ty_id(self.module));
                        param_locals.push(index);
                    }
                    Slot::Buffer(_) => {
                        return Err(unsupported(
                            self.name,
                            "device function parameters of device-slice type",
                        ));
                    }
                    Slot::Unit => {
                        return Err(unsupported(self.name, "unit device-function parameter"));
                    }
                    Slot::Shared { .. } => {
                        return Err(unsupported(
                            self.name,
                            "device function parameters of workgroup-shared type",
                        ));
                    }
                }
            }
        }
        let fn_ty = self.module.function_ty(ret_ty, &param_tys);
        self.module
            .funcs
            .inst(op::FUNCTION, &[ret_ty, self.fn_id, 0, fn_ty]);
        let mut param_values = Vec::with_capacity(param_locals.len());
        for ty in &param_tys {
            let id = self.module.id();
            self.module.funcs.inst(op::FUNCTION_PARAMETER, &[*ty, id]);
            param_values.push(id);
        }

        // Entry block: all function variables, then parameter setup.
        self.module.funcs.inst(op::LABEL, &[self.entry_label]);
        let state_ty = self.module.uint();
        let state_ptr = self.module.pointer(storage::FUNCTION, state_ty);
        self.module
            .funcs
            .inst(op::VARIABLE, &[state_ptr, self.state, storage::FUNCTION]);
        for index in 0..body.locals.len() {
            let Some(Slot::Scalar(shape)) = self.slots[index] else {
                continue;
            };
            let ty = shape.ty_id(self.module);
            let pointer = self.module.pointer(storage::FUNCTION, ty);
            let id = self.module.id();
            self.module
                .funcs
                .inst(op::VARIABLE, &[pointer, id, storage::FUNCTION]);
            self.vars[index] = Some(id);
        }
        if let Some((var, members)) = self.push.take() {
            for (local, member) in members {
                let Some(Slot::Scalar(shape)) = self.slots[local] else {
                    continue;
                };
                let ty = shape.ty_id(self.module);
                let pointer = self.module.pointer(storage::PUSH_CONSTANT, ty);
                let member = self.module.const_u32(member);
                let access = self.module.id();
                self.module
                    .funcs
                    .inst(op::ACCESS_CHAIN, &[pointer, access, var, member]);
                let value = self.module.id();
                self.module.funcs.inst(op::LOAD, &[ty, value, access]);
                let target = self.var(local)?;
                self.module.funcs.inst(op::STORE, &[target, value]);
            }
        }
        for (local, value) in param_locals.iter().zip(param_values.iter()) {
            let target = self.var(*local)?;
            self.module.funcs.inst(op::STORE, &[target, *value]);
        }
        let zero = self.module.const_u32(0);
        self.module.funcs.inst(op::STORE, &[self.state, zero]);
        if body_has_sync(body) {
            self.sweep_schedule()?;
        } else {
            self.switch_schedule()?;
        }

        // Merge: the single function exit.
        self.module.funcs.inst(op::LABEL, &[self.merge_label]);
        match self.ret_shape {
            Some(shape) => {
                let ty = shape.ty_id(self.module);
                let source = self.var(body.return_local)?;
                let value = self.module.id();
                self.module.funcs.inst(op::LOAD, &[ty, value, source]);
                self.module.funcs.inst(op::RETURN_VALUE, &[ty, value]);
            }
            None => {
                self.module.funcs.inst(op::RETURN, &[]);
            }
        }
        self.module.funcs.inst(op::FUNCTION_END, &[]);
        Ok(FnUsage {
            builtin_vars: self.builtins_used,
            callees: self.callees,
            globals: self.globals,
        })
    }

    /// Per-lane state dispatch: one `OpSwitch` arm per MIR block, selected by
    /// the block id parked in the state variable. Used by functions without
    /// workgroup barriers, where lanes only diverge over private data.
    fn switch_schedule(&mut self) -> Result<(), CodegenError> {
        let state_ty = self.module.uint();
        self.module.funcs.inst(op::BRANCH, &[self.loop_label]);

        // Loop header and state dispatch.
        self.module.funcs.inst(op::LABEL, &[self.loop_label]);
        self.module
            .funcs
            .inst(op::LOOP_MERGE, &[self.merge_label, self.contin_label, 0]);
        self.module.funcs.inst(op::BRANCH, &[self.dispatch_label]);
        self.module.funcs.inst(op::LABEL, &[self.dispatch_label]);
        let selector = self.module.id();
        self.module
            .funcs
            .inst(op::LOAD, &[state_ty, selector, self.state]);
        self.module
            .funcs
            .inst(op::SELECTION_MERGE, &[self.swmerge_label, 0]);
        let mut switch = vec![selector, self.swmerge_label];
        for (index, label) in self.labels.iter().enumerate() {
            switch.push(u32::try_from(index).expect("block index fits u32"));
            switch.push(*label);
        }
        let exit = u32::try_from(self.body.blocks.len()).expect("block count fits u32");
        switch.push(exit);
        switch.push(self.sd_exit_label);
        self.module.funcs.inst(op::SWITCH, &switch);

        // One switch arm per MIR block.
        for index in 0..self.body.blocks.len() {
            self.module.funcs.inst(op::LABEL, &[self.labels[index]]);
            let block = &self.body.blocks[index];
            for statement in &block.statements {
                self.statement(statement)?;
            }
            let Some(terminator) = &block.terminator else {
                return Err(unsupported(
                    self.name,
                    format!("block {index} has no terminator"),
                ));
            };
            self.terminator(terminator)?;
        }

        // Exit and loop plumbing.
        self.module.funcs.inst(op::LABEL, &[self.sd_exit_label]);
        self.module.funcs.inst(op::BRANCH, &[self.merge_label]);
        self.module.funcs.inst(op::LABEL, &[self.swmerge_label]);
        self.module.funcs.inst(op::BRANCH, &[self.contin_label]);
        self.module.funcs.inst(op::LABEL, &[self.contin_label]);
        self.module.funcs.inst(op::BRANCH, &[self.loop_label]);
        Ok(())
    }

    /// Workgroup-lockstep sweep: every pass visits the blocks in index order
    /// and runs each block only for the lanes parked at it, so the lanes that
    /// skipped an arm have caught up before a barrier slot executes. Barrier
    /// slots run for every lane still in the loop, which keeps
    /// `OpControlBarrier` in convergent control flow; lanes leave the loop
    /// together once the workgroup arrival counter shows every lane returned.
    fn sweep_schedule(&mut self) -> Result<(), CodegenError> {
        let body = self.body;
        let done_ty = self.module.uint();
        let done_ptr = self.module.pointer(storage::WORKGROUP, done_ty);
        let done = self.module.global_variable(done_ptr, storage::WORKGROUP);
        self.module.name(done, &format!("{}.done", self.name));
        self.globals.push(done);
        self.done = Some(done);
        self.sweep_init()?;

        let sweep_end = self.module.id();
        self.module.funcs.inst(op::BRANCH, &[self.loop_label]);
        self.module.funcs.inst(op::LABEL, &[self.loop_label]);
        self.module
            .funcs
            .inst(op::LOOP_MERGE, &[self.merge_label, self.contin_label, 0]);
        self.module.funcs.inst(op::BRANCH, &[self.labels[0]]);

        for index in 0..body.blocks.len() {
            self.module.funcs.inst(op::LABEL, &[self.labels[index]]);
            let block = &body.blocks[index];
            let sync = matches!(
                block.terminator.as_ref().map(|terminator| &terminator.kind),
                Some(TerminatorKind::Call { callee: Callee::Intrinsic(name), .. })
                    if name == "thread::sync"
            );
            if sync {
                // Statements run for the arriving lanes, the rendezvous
                // executes for the whole sweep, then the arriving lanes move
                // on — the barrier never sits in lane-divergent code.
                if !block.statements.is_empty() {
                    let merge = self.region_begin(index)?;
                    for statement in &block.statements {
                        self.statement(statement)?;
                    }
                    self.branch(merge);
                    self.module.funcs.inst(op::LABEL, &[merge]);
                }
                self.emit_barrier();
                let merge = self.region_begin(index)?;
                if let Some(Terminator {
                    kind: TerminatorKind::Call { target, .. },
                    ..
                }) = &block.terminator
                {
                    self.store_state(*target)?;
                }
                self.branch(merge);
                self.module.funcs.inst(op::LABEL, &[merge]);
            } else {
                let merge = self.region_begin(index)?;
                for statement in &block.statements {
                    self.statement(statement)?;
                }
                let Some(terminator) = &block.terminator else {
                    return Err(unsupported(
                        self.name,
                        format!("block {index} has no terminator"),
                    ));
                };
                self.terminator(terminator)?;
                self.module.funcs.inst(op::LABEL, &[merge]);
            }
            let next = self.labels.get(index + 1).copied().unwrap_or(sweep_end);
            self.branch(next);
        }

        // The count is read after a rendezvous, so every lane agrees on it
        // and the whole workgroup leaves the sweep in convergent control flow.
        self.module.funcs.inst(op::LABEL, &[sweep_end]);
        self.emit_barrier();
        let ty = self.module.uint();
        let loaded = self.module.id();
        self.module.funcs.inst(op::LOAD, &[ty, loaded, done]);
        let lanes = self.module.workgroup.iter().product::<u32>();
        let lanes = self.module.const_u32(lanes);
        let bool_ty = self.module.bool_ty();
        let finished = self.module.id();
        self.module
            .funcs
            .inst(op::I_EQUAL, &[bool_ty, finished, loaded, lanes]);
        self.module.funcs.inst(
            op::BRANCH_CONDITIONAL,
            &[finished, self.merge_label, self.contin_label],
        );
        self.module.funcs.inst(op::LABEL, &[self.contin_label]);
        self.module.funcs.inst(op::BRANCH, &[self.loop_label]);
        Ok(())
    }

    /// Clears the arrival counter from one lane, then locks the workgroup
    /// step before the first sweep.
    fn sweep_init(&mut self) -> Result<(), CodegenError> {
        let var = self.module.builtin_var(builtin::LOCAL_INVOCATION_ID);
        self.builtins_used.insert(var);
        let vector = self.module.vec3u32();
        let loaded = self.module.id();
        self.module.funcs.inst(op::LOAD, &[vector, loaded, var]);
        let ty = self.module.uint();
        let x = self.module.id();
        self.module
            .funcs
            .inst(op::COMPOSITE_EXTRACT, &[ty, x, loaded, 0]);
        let zero = self.module.const_u32(0);
        let bool_ty = self.module.bool_ty();
        let first = self.module.id();
        self.module
            .funcs
            .inst(op::I_EQUAL, &[bool_ty, first, x, zero]);
        let merge = self.module.id();
        let body = self.module.id();
        self.module.funcs.inst(op::SELECTION_MERGE, &[merge, 0]);
        self.module
            .funcs
            .inst(op::BRANCH_CONDITIONAL, &[first, body, merge]);
        self.module.funcs.inst(op::LABEL, &[body]);
        let done = self.done.expect("sweep function has an arrival counter");
        self.module.funcs.inst(op::STORE, &[done, zero]);
        self.branch(merge);
        self.module.funcs.inst(op::LABEL, &[merge]);
        self.emit_barrier();
        Ok(())
    }

    /// Opens a selection region executed only by the lanes parked at
    /// `state_index`; returns the region's merge label, which also becomes
    /// the end that block terminators branch to.
    fn region_begin(&mut self, state_index: usize) -> Result<u32, CodegenError> {
        let state_ty = self.module.uint();
        let loaded = self.module.id();
        self.module
            .funcs
            .inst(op::LOAD, &[state_ty, loaded, self.state]);
        let value = self
            .module
            .const_u32(u32::try_from(state_index).expect("block index fits u32"));
        let bool_ty = self.module.bool_ty();
        let parked = self.module.id();
        self.module
            .funcs
            .inst(op::I_EQUAL, &[bool_ty, parked, loaded, value]);
        let merge = self.module.id();
        let body = self.module.id();
        self.module.funcs.inst(op::SELECTION_MERGE, &[merge, 0]);
        self.module
            .funcs
            .inst(op::BRANCH_CONDITIONAL, &[parked, body, merge]);
        self.module.funcs.inst(op::LABEL, &[body]);
        self.region_end = merge;
        Ok(merge)
    }

    /// Full workgroup barrier: execution and memory scope `Workgroup` with
    /// acquire-release ordering over workgroup memory.
    fn emit_barrier(&mut self) {
        let scope = self.module.const_u32(2);
        let semantics = self.module.const_u32(0x108);
        self.module
            .funcs
            .inst(op::CONTROL_BARRIER, &[scope, scope, semantics]);
    }

    fn var(&self, local: Local) -> Result<u32, CodegenError> {
        self.vars
            .get(local)
            .copied()
            .flatten()
            .ok_or_else(|| unsupported(self.name, format!("local {local} has no storage")))
    }

    fn buffer_var(&self, local: Local) -> Result<u32, CodegenError> {
        self.kernel_buffers
            .iter()
            .find(|(index, _)| *index == local)
            .map(|(_, var)| *var)
            .ok_or_else(|| {
                unsupported(
                    self.name,
                    format!("device-slice parameter {local} has no descriptor"),
                )
            })
    }

    fn shared_var(&self, local: Local) -> Result<u32, CodegenError> {
        self.shared_vars
            .iter()
            .rev()
            .find(|(index, _)| *index == local)
            .map(|(_, var)| *var)
            .ok_or_else(|| {
                unsupported(
                    self.name,
                    format!("shared handle {local} has no workgroup variable"),
                )
            })
    }

    /// Whether any device local of this body needs a destructor.
    fn needs_drop_glue(&self) -> bool {
        self.body
            .locals
            .iter()
            .any(|local| local.drop_kind == DropKind::Drop && !bitwise_copyable(&local.ty))
    }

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
                Ok(())
            }
            StatementKind::Await(state) => {
                Err(unsupported(self.name, format!("suspension point {state}")))
            }
            StatementKind::Assign(place, rvalue) => self.assign(place, rvalue),
        }
    }

    fn assign(&mut self, place: &Place, rvalue: &Rvalue) -> Result<(), CodegenError> {
        if place.projections.is_empty() {
            match rvalue {
                Rvalue::Aggregate(kind, operands) => {
                    self.aggregates
                        .insert(place.local, (kind.clone(), operands.clone()));
                    if !matches!(
                        self.slots.get(place.local).copied().flatten(),
                        Some(Slot::Scalar(_))
                    ) {
                        // Aggregates without scalar storage (Result, kernel
                        // error payloads) are consumed at the kernel return.
                        return Ok(());
                    }
                }
                Rvalue::Use(Operand::Copy(source) | Operand::Move(source)) => {
                    if let Some(entry) = self.aggregates.get(&source.local).cloned() {
                        self.aggregates.insert(place.local, entry);
                    }
                }
                _ => {}
            }
        }
        if !place.projections.is_empty() {
            let (pointer, shape) = self.element_pointer(place)?;
            let Some(value) = self.rvalue(rvalue, Some(shape))? else {
                return Err(unsupported(
                    self.name,
                    "value-less rvalue stored into device memory",
                ));
            };
            let value = self.coerce(value, shape)?;
            self.module.funcs.inst(op::STORE, &[pointer, value.id]);
            return Ok(());
        }
        match self.slots.get(place.local).copied().flatten() {
            Some(Slot::Scalar(shape)) => {
                let Some(value) = self.rvalue(rvalue, Some(shape))? else {
                    return Err(unsupported(
                        self.name,
                        "value-less rvalue assigned to a scalar local",
                    ));
                };
                let value = self.coerce(value, shape)?;
                let target = self.var(place.local)?;
                self.module.funcs.inst(op::STORE, &[target, value.id]);
                Ok(())
            }
            Some(Slot::Buffer(_)) => match rvalue {
                Rvalue::Ref(inner, _) if inner.projections.is_empty() => Ok(()),
                _ => Err(unsupported(
                    self.name,
                    "assignment to a device-slice parameter",
                )),
            },
            // A shared handle is the workgroup variable itself: assignments
            // between shared locals alias the destination to the source's
            // variable instead of storing a machine value.
            Some(Slot::Shared { .. }) => match rvalue {
                Rvalue::Ref(inner, _) if inner.projections.is_empty() => Ok(()),
                Rvalue::Use(Operand::Copy(source) | Operand::Move(source))
                | Rvalue::Copy(source)
                | Rvalue::Move(source)
                    if source.projections.is_empty() =>
                {
                    let var = self.shared_var(source.local)?;
                    self.shared_vars.push((place.local, var));
                    Ok(())
                }
                _ => Err(unsupported(
                    self.name,
                    "assignment to a workgroup-shared reference",
                )),
            },
            // Rvalues are pure: evaluating one has no observable effect, so
            // an assignment that stores nothing can be dropped.
            Some(Slot::Unit) | None => Ok(()),
        }
    }

    /// Address of a projected element of device-visible memory:
    /// `OpAccessChain` through the descriptor's runtime array or through the
    /// workgroup-storage array.
    fn element_pointer(&mut self, place: &Place) -> Result<(u32, Shape), CodegenError> {
        let slot = match self.slots.get(place.local).copied().flatten() {
            Some(slot @ (Slot::Buffer(_) | Slot::Shared { .. })) => slot,
            _ => {
                return Err(unsupported(
                    self.name,
                    "projected place over a non-slice local",
                ));
            }
        };
        let mut index = None;
        for projection in &place.projections {
            match projection {
                Projection::Deref if index.is_none() => {}
                Projection::Index(operand) if index.is_none() => index = Some(operand.as_ref()),
                _ => {
                    return Err(unsupported(
                        self.name,
                        "unsupported projection over a device slice",
                    ));
                }
            }
        }
        let Some(index) = index else {
            return Err(unsupported(
                self.name,
                "device-slice place without an index",
            ));
        };
        let index = self.index_value(index)?;
        let pointer = match slot {
            Slot::Buffer(shape) => {
                let base = self.buffer_var(place.local)?;
                let element_ty = shape.ty_id(self.module);
                let pointer_ty = self.module.pointer(storage::STORAGE_BUFFER, element_ty);
                let zero = self.module.const_u32(0);
                let pointer = self.module.id();
                self.module
                    .funcs
                    .inst(op::ACCESS_CHAIN, &[pointer_ty, pointer, base, zero, index]);
                (pointer, shape)
            }
            Slot::Shared { shape, .. } => {
                let base = self.shared_var(place.local)?;
                let element_ty = shape.ty_id(self.module);
                let pointer_ty = self.module.pointer(storage::WORKGROUP, element_ty);
                let pointer = self.module.id();
                self.module
                    .funcs
                    .inst(op::ACCESS_CHAIN, &[pointer_ty, pointer, base, index]);
                (pointer, shape)
            }
            Slot::Unit | Slot::Scalar(_) => unreachable!("slot filtered above"),
        };
        Ok(pointer)
    }

    /// Lowers a device-slice index operand to an integer value; SPIR-V
    /// access-chain indices accept any integer width.
    fn index_value(&mut self, operand: &Operand) -> Result<u32, CodegenError> {
        if let Operand::Constant(text) = operand {
            let Some(value) = parse_int(text) else {
                return Err(unsupported(
                    self.name,
                    format!("non-integer device-slice index `{text}`"),
                ));
            };
            if !fits_signed(value, 32) {
                return Err(unsupported(
                    self.name,
                    format!("device-slice index `{text}` does not fit 32 bits"),
                ));
            }
            let value = value.cast_unsigned();
            return Ok(self.module.const_int(32, true, value));
        }
        let Some(shape) = self.operand_shape(operand) else {
            return Err(unsupported(
                self.name,
                "device-slice index without a static type",
            ));
        };
        if !matches!(shape, Shape::Int { .. }) {
            return Err(unsupported(self.name, "non-integer device-slice index"));
        }
        let value = self.operand_value(operand, shape)?;
        Ok(value.id)
    }

    fn terminator(&mut self, terminator: &Terminator) -> Result<(), CodegenError> {
        match &terminator.kind {
            TerminatorKind::Goto(target) => {
                self.store_state(*target)?;
                self.branch(self.region_end);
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
            } => {
                if unwind.is_some() {
                    return Err(unsupported(self.name, "unwind edges"));
                }
                if !dest.projections.is_empty() {
                    return Err(unsupported(self.name, "call destination with projections"));
                }
                self.call(callee, args, dest.local)?;
                self.store_state(*target)?;
                self.branch(self.region_end);
                Ok(())
            }
            TerminatorKind::Drop { place, target } => {
                if place.projections.is_empty() {
                    let drop = self.body.locals.get(place.local).is_none_or(|local| {
                        local.drop_kind == DropKind::Copy || !self.needs_drop_glue()
                    });
                    if !drop {
                        return Err(unsupported(
                            self.name,
                            format!("drop of local {} needs drop glue", place.local),
                        ));
                    }
                } else {
                    return Err(unsupported(self.name, "drop with projections"));
                }
                self.store_state(*target)?;
                self.branch(self.region_end);
                Ok(())
            }
            TerminatorKind::Return => {
                if let Some(slot) = self.error_slot {
                    self.report_kernel_error(slot)?;
                }
                if let Some(done) = self.done {
                    // Lanes never leave the sweep individually; count the
                    // arrival so the sweep end can release the workgroup.
                    let ty = self.module.uint();
                    let scope = self.module.const_u32(2);
                    let semantics = self.module.const_u32(0x108);
                    let one = self.module.const_u32(1);
                    let result = self.module.id();
                    self.module
                        .funcs
                        .inst(op::ATOMIC_I_ADD, &[ty, result, done, scope, semantics, one]);
                }
                let exit = u32::try_from(self.body.blocks.len()).expect("block count fits u32");
                let value = self.module.const_u32(exit);
                self.module.funcs.inst(op::STORE, &[self.state, value]);
                self.branch(self.region_end);
                Ok(())
            }
            TerminatorKind::Unreachable => {
                self.module.funcs.inst(op::UNREACHABLE, &[]);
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
        let Some(shape) = self.operand_shape(operand) else {
            return Err(unsupported(
                self.name,
                "switch operand without a static type",
            ));
        };
        let scrutinee = self.operand_value(operand, shape)?;
        let (selector, bits) = self.selector(scrutinee)?;
        // Every selection construct gets its own merge block, dominated by
        // its header. Arms record the successor state and join the merge;
        // they must not jump into sibling dispatch arms, which would escape
        // the construct without targeting its merge (invalid structured
        // control flow that some drivers reject).
        let merge = self.module.id();
        self.module.funcs.inst(op::SELECTION_MERGE, &[merge, 0]);
        let default_label = self.module.id();
        let mut switch = vec![selector, default_label];
        let mut thunks = Vec::with_capacity(targets.len());
        for (value, target) in targets {
            if bits == 64 {
                let pattern = u64::try_from(*value)
                    .or_else(|_| u64::try_from(*value & i128::from(u64::MAX)))
                    .map_err(|_| {
                        unsupported(self.name, format!("switch arm {value} overflows 64 bits"))
                    })?;
                let low = u32::try_from(pattern & u64::from(u32::MAX)).expect("masked to 32 bits");
                let high = u32::try_from(pattern >> 32).expect("shifted to 32 bits");
                switch.push(low);
                switch.push(high);
            } else {
                let pattern = u32::try_from(*value)
                    .or_else(|_| u32::try_from(*value & i128::from(u32::MAX)))
                    .map_err(|_| {
                        unsupported(self.name, format!("switch arm {value} overflows 32 bits"))
                    })?;
                switch.push(pattern);
            }
            let thunk = self.module.id();
            thunks.push((thunk, *target));
            switch.push(thunk);
        }
        self.module.funcs.inst(op::SWITCH, &switch);
        self.module.funcs.inst(op::LABEL, &[default_label]);
        self.store_state(otherwise)?;
        self.branch(merge);
        for (thunk, target) in thunks {
            self.module.funcs.inst(op::LABEL, &[thunk]);
            self.store_state(target)?;
            self.branch(merge);
        }
        self.module.funcs.inst(op::LABEL, &[merge]);
        self.branch(self.region_end);
        Ok(())
    }

    fn selector(&mut self, value: Value) -> Result<(u32, u32), CodegenError> {
        match value.shape {
            Shape::Bool => {
                let ty = self.module.uint();
                let one = self.module.const_u32(1);
                let zero = self.module.const_u32(0);
                let id = self.module.id();
                self.module
                    .funcs
                    .inst(op::SELECT, &[ty, id, value.id, one, zero]);
                Ok((id, 32))
            }
            Shape::Int { bits, .. } => Ok((value.id, bits)),
            Shape::Float { .. } => Err(unsupported(
                self.name,
                "float switch operand needs an integer conversion",
            )),
        }
    }

    fn store_state(&mut self, block: BlockId) -> Result<(), CodegenError> {
        let value = u32::try_from(block).expect("block index fits u32");
        let value = self.module.const_u32(value);
        self.module.funcs.inst(op::STORE, &[self.state, value]);
        Ok(())
    }

    fn branch(&mut self, label: u32) {
        self.module.funcs.inst(op::BRANCH, &[label]);
    }

    /// Reports a kernel error through the launch error slot before the
    /// thread exits. The first writer wins: an `Err` return locks the code
    /// word with a compare-and-swap from zero and only the winning thread
    /// stores the payload (8-byte little-endian `{ code, payload }` ABI).
    fn report_kernel_error(&mut self, slot: u32) -> Result<(), CodegenError> {
        let Some((AggregateKind::Enum(name, variant), operands)) =
            self.aggregates.get(&self.body.return_local).cloned()
        else {
            return Err(unsupported(
                self.name,
                "kernel return without a `Result` construction",
            ));
        };
        if name == "Ok" || variant == 0 {
            return Ok(());
        }
        let Some(payload) = operands.first() else {
            return Err(unsupported(self.name, "`Err` without a payload"));
        };
        let (Operand::Copy(place) | Operand::Move(place)) = payload else {
            return Err(unsupported(self.name, "`Err` payload that is not a place"));
        };
        let (code, value) = self.kernel_error_value(place)?;
        let uint = self.module.uint();
        let scope = self.module.const_u32(1);
        // The grammar takes two memory-semantics operands: Equal (the swap
        // lands: release so the payload store is visible) and Unequal.
        let release = self.module.const_u32(0x48);
        let relaxed = self.module.const_u32(0x40);
        let zero = self.module.const_u32(0);
        let new_code = self.module.const_u32(code);
        let pointer_ty = self.module.pointer(storage::STORAGE_BUFFER, uint);
        let member = self.module.const_u32(0);
        let code_ptr = self.module.id();
        self.module
            .funcs
            .inst(op::ACCESS_CHAIN, &[pointer_ty, code_ptr, slot, member]);
        let old = self.module.id();
        self.module.funcs.inst(
            op::ATOMIC_COMPARE_EXCHANGE,
            &[uint, old, code_ptr, scope, release, relaxed, new_code, zero],
        );
        let bool_ty = self.module.bool_ty();
        let won = self.module.id();
        self.module
            .funcs
            .inst(op::I_EQUAL, &[bool_ty, won, old, zero]);
        let merge = self.module.id();
        self.module.funcs.inst(op::SELECTION_MERGE, &[merge, 0]);
        let writer = self.module.id();
        self.module
            .funcs
            .inst(op::BRANCH_CONDITIONAL, &[won, writer, merge]);
        self.module.funcs.inst(op::LABEL, &[writer]);
        let member = self.module.const_u32(1);
        let payload_ptr = self.module.id();
        self.module
            .funcs
            .inst(op::ACCESS_CHAIN, &[pointer_ty, payload_ptr, slot, member]);
        self.module.funcs.inst(op::STORE, &[payload_ptr, value.id]);
        self.branch(merge);
        self.module.funcs.inst(op::LABEL, &[merge]);
        Ok(())
    }

    /// Numeric encoding of one `gpu::KernelError` value: the variant code
    /// (`NonFinite = 1`) and its payload word (`index`).
    fn kernel_error_value(&mut self, place: &Place) -> Result<(u32, Value), CodegenError> {
        let Some((AggregateKind::Struct(variant), fields)) =
            self.aggregates.get(&place.local).cloned()
        else {
            return Err(unsupported(
                self.name,
                "kernel error payload without a variant construction",
            ));
        };
        let code = match variant.as_str() {
            "NonFinite" => 1u32,
            other => {
                return Err(unsupported(
                    self.name,
                    format!("kernel error variant `{other}`"),
                ));
            }
        };
        let Some(field) = fields.first() else {
            return Err(unsupported(self.name, "empty kernel error variant"));
        };
        let value = self.operand_value(field, Shape::uint32())?;
        Ok((code, value))
    }

    fn call(&mut self, callee: &Callee, args: &[Operand], dest: Local) -> Result<(), CodegenError> {
        if let Callee::Intrinsic(name) = callee {
            if name == "Clone::clone" {
                return self.clone_call(args, dest);
            }
            if name == "gpu::shared" {
                return self.shared_call(dest);
            }
            if name == "f32::is_finite" {
                return self.is_finite_call(args, dest);
            }
            if name.starts_with("thread::") {
                return self.thread_call(name, dest);
            }
            return Err(unsupported(
                self.name,
                format!("unknown intrinsic `{name}`"),
            ));
        }
        let instance = self.resolve(callee)?;
        let Some(instance) = instance else {
            return Err(unsupported(
                self.name,
                "call target has no device instance in this build",
            ));
        };
        if self
            .barrier_fns
            .contains(&(instance.body.module.clone(), instance.body.name.clone()))
        {
            return Err(unsupported(
                self.name,
                format!(
                    "callee `{}` executes `thread::sync`, which is only allowed in a kernel entry, not in a helper",
                    instance.body.name
                ),
            ));
        }
        let symbol = mangle(&instance.symbol);
        let callee_id = *self.fn_ids.get(&symbol).ok_or_else(|| {
            unsupported(self.name, format!("callee `{symbol}` has no function id"))
        })?;
        self.callees.push(callee_id);
        let ret = match instance.body.locals.first() {
            Some(local) => shape_of_ty(&local.ty)?,
            None => None,
        };
        let ret_ty = match ret {
            Some(shape) => shape.ty_id(self.module),
            None => self.module.void(),
        };
        let mut params = Vec::new();
        for index in 1..=instance.body.arg_count {
            let Some(local) = instance.body.locals.get(index) else {
                continue;
            };
            let Some(shape) = shape_of_ty(&local.ty)? else {
                return Err(unsupported(self.name, "unit device-function parameter"));
            };
            params.push(shape);
        }
        let result = self.module.id();
        let mut call = vec![ret_ty, result, callee_id];
        for (position, arg) in args.iter().enumerate() {
            let Some(shape) = params.get(position).copied() else {
                return Err(unsupported(self.name, "call with excess arguments"));
            };
            let value = self.operand_value(arg, shape)?;
            call.push(value.id);
        }
        if args.len() != params.len() {
            return Err(unsupported(self.name, "call with missing arguments"));
        }
        self.module.funcs.inst(op::FUNCTION_CALL, &call);
        if let Some(shape) = ret {
            let Some(Slot::Scalar(slot)) = self.slots.get(dest).copied().flatten() else {
                return Err(unsupported(self.name, "call result has no scalar storage"));
            };
            let value = self.coerce(Value { id: result, shape }, slot)?;
            let target = self.var(dest)?;
            self.module.funcs.inst(op::STORE, &[target, value.id]);
        }
        Ok(())
    }

    /// Finds the device instance a `Callee::Function` refers to.
    fn resolve(&self, callee: &Callee) -> Result<Option<&'a Instance>, CodegenError> {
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

    /// Declares the workgroup-storage array behind one `gpu::shared` handle.
    /// The destination local stores no machine value; the module-scope
    /// variable becomes the element base of every indexed access.
    fn shared_call(&mut self, dest: Local) -> Result<(), CodegenError> {
        let Some(Slot::Shared { shape, len }) = self.slots.get(dest).copied().flatten() else {
            return Err(unsupported(
                self.name,
                "`gpu::shared` destination without shared storage",
            ));
        };
        let element = shape.ty_id(self.module);
        let length = self.module.const_u32(len);
        let array = self.module.array(element, length);
        let pointer = self.module.pointer(storage::WORKGROUP, array);
        let var = self.module.global_variable(pointer, storage::WORKGROUP);
        let ordinal = self.shared_vars.len();
        self.module
            .name(var, &format!("{}.shared{ordinal}", self.name));
        self.globals.push(var);
        self.shared_vars.push((dest, var));
        Ok(())
    }

    /// `f32::is_finite`: `!(isnan(x) || isinf(x))` through the IEEE
    /// classification ops. Arithmetic identities like `(x - x) == 0` are not
    /// safe here: drivers may fold them, losing the NaN case.
    fn is_finite_call(&mut self, args: &[Operand], dest: Local) -> Result<(), CodegenError> {
        let [operand] = args else {
            return Err(unsupported(self.name, "`is_finite` takes one argument"));
        };
        let Some(shape) = self.operand_shape(operand) else {
            return Err(unsupported(self.name, "`is_finite` of an untyped value"));
        };
        let Shape::Float { .. } = shape else {
            return Err(unsupported(self.name, "`is_finite` of a non-float value"));
        };
        let value = self.operand_value(operand, shape)?;
        let bool_ty = self.module.bool_ty();
        let nan = self.module.id();
        self.module
            .funcs
            .inst(op::IS_NAN, &[bool_ty, nan, value.id]);
        let inf = self.module.id();
        self.module
            .funcs
            .inst(op::IS_INF, &[bool_ty, inf, value.id]);
        let either = self.module.id();
        self.module
            .funcs
            .inst(op::LOGICAL_OR, &[bool_ty, either, nan, inf]);
        let finite = self.module.id();
        self.module
            .funcs
            .inst(op::LOGICAL_NOT, &[bool_ty, finite, either]);
        let Some(Slot::Scalar(slot)) = self.slots.get(dest).copied().flatten() else {
            return Err(unsupported(
                self.name,
                "`is_finite` result has no scalar storage",
            ));
        };
        let value = self.coerce(
            Value {
                id: finite,
                shape: Shape::Bool,
            },
            slot,
        )?;
        let target = self.var(dest)?;
        self.module.funcs.inst(op::STORE, &[target, value.id]);
        Ok(())
    }

    /// `Clone::clone` on a place is MIR's element read: a bitwise load.
    fn clone_call(&mut self, args: &[Operand], dest: Local) -> Result<(), CodegenError> {
        let [Operand::Copy(place) | Operand::Move(place)] = args else {
            return Err(unsupported(
                self.name,
                "`Clone::clone` takes one place operand",
            ));
        };
        let value = self.place_load(place)?;
        let Some(Slot::Scalar(slot)) = self.slots.get(dest).copied().flatten() else {
            return Err(unsupported(
                self.name,
                "clone destination has no scalar storage",
            ));
        };
        let value = self.coerce(value, slot)?;
        let target = self.var(dest)?;
        self.module.funcs.inst(op::STORE, &[target, value.id]);
        Ok(())
    }

    /// Lowers an execution-model intrinsic encoded by MIR as
    /// `thread::<name>[:<immediate>...]` (draft §10.1).
    ///
    /// Barriers become `OpControlBarrier` at workgroup scope with
    /// acquire-release ordering over workgroup memory — a full
    /// workgroup-local barrier. Fences become `OpMemoryBarrier` of the
    /// requested scope; the memory-order bits combine with the memory-class
    /// bits (uniform and workgroup memory, plus cross-workgroup memory for
    /// device and system scopes).
    fn thread_call(&mut self, name: &str, dest: Local) -> Result<(), CodegenError> {
        let rest = name
            .strip_prefix("thread::")
            .ok_or_else(|| unsupported(self.name, format!("unknown intrinsic `{name}`")))?;
        let mut parts = rest.split(':');
        match parts.next().unwrap_or_default() {
            "sync" => {
                let scope = self.module.const_u32(2);
                let semantics = self.module.const_u32(0x108);
                self.module
                    .funcs
                    .inst(op::CONTROL_BARRIER, &[scope, scope, semantics]);
            }
            "fence" => {
                let scope_name = parts.next().unwrap_or_default();
                let order = parts.next().unwrap_or_default();
                let scope = match scope_name {
                    "Workgroup" => 2,
                    "Device" => 1,
                    "System" => 0,
                    other => {
                        return Err(unsupported(
                            self.name,
                            format!("fence scope `{other}` has no SPIR-V lowering"),
                        ));
                    }
                };
                let order_bits = match order {
                    "Relaxed" => 0,
                    "Acquire" => 0x2,
                    "Release" => 0x4,
                    "AcqRel" => 0x8,
                    "SeqCst" => 0x10,
                    other => {
                        return Err(unsupported(
                            self.name,
                            format!("memory order `{other}` has no SPIR-V lowering"),
                        ));
                    }
                };
                // Uniform memory | workgroup memory, plus cross-workgroup
                // memory for scopes above the workgroup.
                let mut semantics = 0x40 | 0x100 | order_bits;
                if scope <= 1 {
                    semantics |= 0x200;
                }
                let scope = self.module.const_u32(scope);
                let semantics = self.module.const_u32(semantics);
                self.module
                    .funcs
                    .inst(op::MEMORY_BARRIER, &[scope, semantics]);
            }
            builtin @ ("global_id" | "local_id" | "block_id" | "block_dim" | "grid_dim") => {
                let axis = parts
                    .next()
                    .and_then(|axis| axis.parse::<usize>().ok())
                    .filter(|axis| *axis < 3)
                    .ok_or_else(|| {
                        unsupported(self.name, format!("intrinsic `{name}` has no valid axis"))
                    })?;
                let value = match builtin {
                    "block_dim" => {
                        let width = self.module.workgroup[axis];
                        Value {
                            id: self.module.const_u32(width),
                            shape: Shape::uint32(),
                        }
                    }
                    _ => {
                        let builtin = match builtin {
                            "global_id" => builtin::GLOBAL_INVOCATION_ID,
                            "local_id" => builtin::LOCAL_INVOCATION_ID,
                            "block_id" => builtin::WORKGROUP_ID,
                            _ => builtin::NUM_WORKGROUPS,
                        };
                        let var = self.module.builtin_var(builtin);
                        self.builtins_used.insert(var);
                        let vector = self.module.vec3u32();
                        let loaded = self.module.id();
                        self.module.funcs.inst(op::LOAD, &[vector, loaded, var]);
                        let ty = self.module.uint();
                        let id = self.module.id();
                        self.module.funcs.inst(
                            op::COMPOSITE_EXTRACT,
                            &[ty, id, loaded, u32::try_from(axis).expect("axis fits u32")],
                        );
                        Value {
                            id,
                            shape: Shape::uint32(),
                        }
                    }
                };
                self.store_local(dest, value)?;
            }
            other => {
                return Err(unsupported(
                    self.name,
                    format!("unknown device intrinsic `thread::{other}`"),
                ));
            }
        }
        Ok(())
    }

    fn store_local(&mut self, local: Local, value: Value) -> Result<(), CodegenError> {
        let Some(Slot::Scalar(slot)) = self.slots.get(local).copied().flatten() else {
            return Err(unsupported(
                self.name,
                format!("local {local} has no scalar storage"),
            ));
        };
        let value = self.coerce(value, slot)?;
        let target = self.var(local)?;
        self.module.funcs.inst(op::STORE, &[target, value.id]);
        Ok(())
    }

    fn rvalue(
        &mut self,
        rvalue: &Rvalue,
        hint: Option<Shape>,
    ) -> Result<Option<Value>, CodegenError> {
        match rvalue {
            Rvalue::Use(operand) => {
                let shape = self
                    .operand_shape(operand)
                    .or(hint)
                    .ok_or_else(|| unsupported(self.name, "operand without a static type"))?;
                self.operand_value(operand, shape).map(Some)
            }
            Rvalue::Copy(place) | Rvalue::Move(place) => self.place_load(place).map(Some),
            Rvalue::BinaryOp(op, lhs, rhs) => {
                let shape = self
                    .operand_shape(lhs)
                    .or_else(|| self.operand_shape(rhs))
                    .or(hint)
                    .ok_or_else(|| unsupported(self.name, format!("untyped binary {op:?}")))?;
                let left = self.operand_value(lhs, shape)?;
                let right = self.operand_value(rhs, shape)?;
                let right = self.coerce(right, shape)?;
                self.binary(*op, left, right, shape).map(Some)
            }
            Rvalue::UnaryOp(op, operand) => {
                let shape = self
                    .operand_shape(operand)
                    .or(hint)
                    .ok_or_else(|| unsupported(self.name, format!("untyped unary {op:?}")))?;
                let value = self.operand_value(operand, shape)?;
                self.unary(*op, value).map(Some)
            }
            Rvalue::Cast(operand, ty) => {
                let target = shape_of_ty(ty)?
                    .ok_or_else(|| unsupported(self.name, "cast to a non-scalar type"))?;
                let source = self.operand_shape(operand).unwrap_or(target);
                let value = self.operand_value(operand, source)?;
                self.coerce(value, target).map(Some)
            }
            Rvalue::Ref(place, _) => {
                if place.projections.is_empty()
                    && matches!(
                        self.slots.get(place.local).copied().flatten(),
                        Some(Slot::Buffer(_))
                    )
                {
                    // The descriptor variable is the reference value.
                    Ok(None)
                } else {
                    Err(unsupported(
                        self.name,
                        "borrow that produces a machine value",
                    ))
                }
            }
            Rvalue::DropFlag(flag) => {
                if self.needs_drop_glue() {
                    return Err(unsupported(self.name, format!("drop flag {flag} read")));
                }
                Ok(Some(Value {
                    id: self.module.const_bool(false),
                    shape: Shape::Bool,
                }))
            }
            Rvalue::Aggregate(kind, _) => {
                Err(unsupported(self.name, format!("aggregate {kind:?}")))
            }
            Rvalue::Len(place) => {
                if !place.projections.is_empty() {
                    return Err(unsupported(
                        self.name,
                        format!("length of projected place of local {}", place.local),
                    ));
                }
                match self.slots.get(place.local).copied().flatten() {
                    Some(Slot::Buffer(_)) => {
                        // The descriptor variable points at the block struct
                        // whose only member is the runtime array, so its
                        // length is the bound of the descriptor (SPIR-V
                        // `OpArrayLength`, member 0).
                        let var = self.buffer_var(place.local)?;
                        let uint = self.module.uint();
                        let id = self.module.id();
                        self.module
                            .funcs
                            .inst(op::ARRAY_LENGTH, &[uint, id, var, 0]);
                        Ok(Some(Value {
                            id,
                            shape: Shape::uint32(),
                        }))
                    }
                    _ => Err(unsupported(
                        self.name,
                        format!("length of local {}", place.local),
                    )),
                }
            }
            Rvalue::Discriminant(place) => Err(unsupported(
                self.name,
                format!("discriminant of local {}", place.local),
            )),
            Rvalue::Repeat(_, count) => {
                Err(unsupported(self.name, format!("array repeat of {count}")))
            }
            Rvalue::TensorOp(kind, _) => {
                Err(unsupported(self.name, format!("tensor operation {kind:?}")))
            }
        }
    }

    fn operand_value(&mut self, operand: &Operand, shape: Shape) -> Result<Value, CodegenError> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                let value = self.place_load(place)?;
                self.coerce(value, shape)
            }
            Operand::Constant(text) => self.constant(text, shape),
            Operand::FnRef(name) => Err(unsupported(
                self.name,
                format!("function item `{name}` used as a value"),
            )),
        }
    }

    fn operand_shape(&self, operand: &Operand) -> Option<Shape> {
        operand_shape(operand, self.body, &self.slots)
    }

    fn place_load(&mut self, place: &Place) -> Result<Value, CodegenError> {
        if place.projections.is_empty() {
            let Some(Slot::Scalar(shape)) = self.slots.get(place.local).copied().flatten() else {
                return Err(unsupported(
                    self.name,
                    format!(
                        "local {} of type {:?} has no scalar storage",
                        place.local,
                        self.body.locals.get(place.local).map(|local| &local.ty)
                    ),
                ));
            };
            let ty = shape.ty_id(self.module);
            let source = self.var(place.local)?;
            let id = self.module.id();
            self.module.funcs.inst(op::LOAD, &[ty, id, source]);
            return Ok(Value { id, shape });
        }
        let (pointer, shape) = self.element_pointer(place)?;
        let ty = shape.ty_id(self.module);
        let id = self.module.id();
        self.module.funcs.inst(op::LOAD, &[ty, id, pointer]);
        Ok(Value { id, shape })
    }

    fn binary(
        &mut self,
        kind: BinaryOpKind,
        lhs: Value,
        rhs: Value,
        shape: Shape,
    ) -> Result<Value, CodegenError> {
        use BinaryOpKind as B;
        let (opcode, result) = match shape {
            Shape::Bool => {
                let opcode = match kind {
                    B::And => op::LOGICAL_AND,
                    B::Or => op::LOGICAL_OR,
                    B::Eq => op::LOGICAL_EQUAL,
                    B::Ne => op::LOGICAL_NOT_EQUAL,
                    other => {
                        return Err(unsupported(self.name, format!("bool binary {other:?}")));
                    }
                };
                (opcode, Shape::Bool)
            }
            Shape::Int { signed, .. } => {
                if kind.is_comparison() {
                    let opcode = match (kind, signed) {
                        (B::Eq, _) => op::I_EQUAL,
                        (B::Ne, _) => op::I_NOT_EQUAL,
                        (B::Lt, true) => op::S_LESS_THAN,
                        (B::Lt, false) => op::U_LESS_THAN,
                        (B::Le, true) => op::S_LESS_THAN_EQUAL,
                        (B::Le, false) => op::U_LESS_THAN_EQUAL,
                        (B::Gt, true) => op::S_GREATER_THAN,
                        (B::Gt, false) => op::U_GREATER_THAN,
                        (B::Ge, true) => op::S_GREATER_THAN_EQUAL,
                        (B::Ge, false) => op::U_GREATER_THAN_EQUAL,
                        (other, _) => {
                            return Err(unsupported(
                                self.name,
                                format!("integer comparison {other:?}"),
                            ));
                        }
                    };
                    (opcode, Shape::Bool)
                } else {
                    let opcode = match kind {
                        B::Add => op::I_ADD,
                        B::Sub => op::I_SUB,
                        B::Mul => op::I_MUL,
                        B::Div if signed => op::S_DIV,
                        B::Div => op::U_DIV,
                        B::Rem if signed => op::S_REM,
                        B::Rem => op::U_MOD,
                        B::Shl => op::SHIFT_LEFT_LOGICAL,
                        B::Shr if signed => op::SHIFT_RIGHT_ARITHMETIC,
                        B::Shr => op::SHIFT_RIGHT_LOGICAL,
                        B::BitAnd | B::And => op::BITWISE_AND,
                        B::BitOr | B::Or => op::BITWISE_OR,
                        B::BitXor => op::BITWISE_XOR,
                        other => {
                            return Err(unsupported(
                                self.name,
                                format!("integer binary {other:?}"),
                            ));
                        }
                    };
                    (opcode, shape)
                }
            }
            Shape::Float { .. } => {
                if kind.is_comparison() {
                    let opcode = match kind {
                        B::Eq => op::F_ORD_EQUAL,
                        B::Ne => op::F_UNORD_NOT_EQUAL,
                        B::Lt => op::F_ORD_LESS_THAN,
                        B::Le => op::F_ORD_LESS_THAN_EQUAL,
                        B::Gt => op::F_ORD_GREATER_THAN,
                        B::Ge => op::F_ORD_GREATER_THAN_EQUAL,
                        other => {
                            return Err(unsupported(
                                self.name,
                                format!("float comparison {other:?}"),
                            ));
                        }
                    };
                    (opcode, Shape::Bool)
                } else {
                    let opcode = match kind {
                        B::Add => op::F_ADD,
                        B::Sub => op::F_SUB,
                        B::Mul => op::F_MUL,
                        B::Div => op::F_DIV,
                        other => {
                            return Err(unsupported(self.name, format!("float binary {other:?}")));
                        }
                    };
                    (opcode, shape)
                }
            }
        };
        let ty = result.ty_id(self.module);
        let id = self.module.id();
        self.module.funcs.inst(opcode, &[ty, id, lhs.id, rhs.id]);
        Ok(Value { id, shape: result })
    }

    fn unary(&mut self, kind: UnaryOpKind, value: Value) -> Result<Value, CodegenError> {
        let opcode = match (kind, value.shape) {
            (UnaryOpKind::Neg, Shape::Int { .. }) => op::S_NEGATE,
            (UnaryOpKind::Neg, Shape::Float { .. }) => op::F_NEGATE,
            (UnaryOpKind::Not, Shape::Bool) => op::LOGICAL_NOT,
            (UnaryOpKind::Not, Shape::Int { .. }) => op::NOT,
            (other, shape) => {
                return Err(unsupported(
                    self.name,
                    format!("unary {other:?} of {shape:?}"),
                ));
            }
        };
        let ty = value.shape.ty_id(self.module);
        let id = self.module.id();
        self.module.funcs.inst(opcode, &[ty, id, value.id]);
        Ok(Value {
            id,
            shape: value.shape,
        })
    }

    /// Converts `value` to `target` following the cast rules of the CPU and
    /// NVPTX backends: sign extension and truncation through the source
    /// signedness, float conversions through the relevant side's signedness.
    fn coerce(&mut self, value: Value, target: Shape) -> Result<Value, CodegenError> {
        if value.shape == target {
            return Ok(value);
        }
        let from = value.shape;
        let result_ty = target.ty_id(self.module);
        match (from, target) {
            (Shape::Bool, Shape::Int { .. }) => {
                let one = self.int_constant(target, 1)?;
                let zero = self.int_constant(target, 0)?;
                let id = self.module.id();
                self.module
                    .funcs
                    .inst(op::SELECT, &[result_ty, id, value.id, one, zero]);
                Ok(Value { id, shape: target })
            }
            (Shape::Bool, Shape::Float { .. }) => {
                let one = self.float_constant(target, 1.0)?;
                let zero = self.float_constant(target, 0.0)?;
                let id = self.module.id();
                self.module
                    .funcs
                    .inst(op::SELECT, &[result_ty, id, value.id, one, zero]);
                Ok(Value { id, shape: target })
            }
            (Shape::Int { .. }, Shape::Bool) => {
                let zero = self.int_constant(from, 0)?;
                let bool_ty = self.module.bool_ty();
                let id = self.module.id();
                self.module
                    .funcs
                    .inst(op::I_NOT_EQUAL, &[bool_ty, id, value.id, zero]);
                Ok(Value { id, shape: target })
            }
            (
                Shape::Int {
                    bits: from_bits,
                    signed,
                },
                Shape::Int { .. },
            ) => {
                if from_bits == target_bits(target) {
                    return Ok(Value {
                        id: value.id,
                        shape: target,
                    });
                }
                let opcode = if signed { op::S_CONVERT } else { op::U_CONVERT };
                let id = self.module.id();
                self.module.funcs.inst(opcode, &[result_ty, id, value.id]);
                Ok(Value { id, shape: target })
            }
            (Shape::Int { signed, .. }, Shape::Float { .. }) => {
                let opcode = if signed {
                    op::CONVERT_S_TO_F
                } else {
                    op::CONVERT_U_TO_F
                };
                let id = self.module.id();
                self.module.funcs.inst(opcode, &[result_ty, id, value.id]);
                Ok(Value { id, shape: target })
            }
            (Shape::Float { .. }, Shape::Int { signed, .. }) => {
                let opcode = if signed {
                    op::CONVERT_F_TO_S
                } else {
                    op::CONVERT_F_TO_U
                };
                let id = self.module.id();
                self.module.funcs.inst(opcode, &[result_ty, id, value.id]);
                Ok(Value { id, shape: target })
            }
            (Shape::Float { .. }, Shape::Float { .. }) => {
                let id = self.module.id();
                self.module
                    .funcs
                    .inst(op::F_CONVERT, &[result_ty, id, value.id]);
                Ok(Value { id, shape: target })
            }
            (Shape::Float { .. }, Shape::Bool) | (Shape::Bool, Shape::Bool) => Err(unsupported(
                self.name,
                format!("cast from {from:?} to {target:?}"),
            )),
        }
    }

    fn int_constant(&mut self, shape: Shape, value: u64) -> Result<u32, CodegenError> {
        let Shape::Int { bits, signed } = shape else {
            return Err(unsupported(
                self.name,
                "integer constant of a non-integer type",
            ));
        };
        Ok(self.module.const_int(bits, signed, value))
    }

    fn float_constant(&mut self, shape: Shape, value: f64) -> Result<u32, CodegenError> {
        let Shape::Float { bits } = shape else {
            return Err(unsupported(self.name, "float constant of a non-float type"));
        };
        Ok(match bits {
            32 => {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "the helper constant narrows to the declared float width"
                )]
                let narrow = value as f32;
                self.module.const_float(32, u64::from(narrow.to_bits()))
            }
            _ => self.module.const_float(64, value.to_bits()),
        })
    }

    /// Materializes one MIR constant of a scalar device type.
    fn constant(&mut self, text: &str, shape: Shape) -> Result<Value, CodegenError> {
        let invalid = || CodegenError::InvalidConstant {
            instance: self.name.to_owned(),
            text: text.to_owned(),
            ty: format!("{shape:?}"),
        };
        let id = match shape {
            Shape::Bool => match text.trim() {
                "true" => self.module.const_bool(true),
                "false" => self.module.const_bool(false),
                _ => return Err(invalid()),
            },
            Shape::Int { bits, signed } => {
                let value = if signed {
                    let value = parse_int(text).ok_or_else(invalid)?;
                    if !fits_signed(value, bits) {
                        return Err(invalid());
                    }
                    value.cast_unsigned() & mask(bits)
                } else {
                    let value = parse_uint(text).ok_or_else(invalid)?;
                    if !fits_unsigned(value, bits) {
                        return Err(invalid());
                    }
                    value
                };
                self.module.const_int(bits, signed, value)
            }
            Shape::Float { bits } => {
                let value = parse_float(text).ok_or_else(invalid)?;
                if bits == 32 {
                    #[allow(
                        clippy::cast_possible_truncation,
                        reason = "the literal is re-read as the narrower float type it was written with"
                    )]
                    let narrow = value as f32;
                    self.module.const_float(32, u64::from(narrow.to_bits()))
                } else {
                    self.module.const_float(64, value.to_bits())
                }
            }
        };
        Ok(Value { id, shape })
    }
}

fn target_bits(shape: Shape) -> u32 {
    match shape {
        Shape::Bool => 8,
        Shape::Int { bits, .. } | Shape::Float { bits } => bits,
    }
}

fn mask(bits: u32) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}
