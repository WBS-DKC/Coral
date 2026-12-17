//! Forced inlining of `proc` bodies.
//!
//! `proc` items are declared non-recursive and are always inlined, so callers
//! never keep a call to one. Inlining happens on MIR right after lowering and
//! before monomorphization. Each call site receives a fresh copy of the `proc`
//! body: locals, blocks and drop flags are renamed into fresh ranges, argument
//! operands are assigned to the parameter locals, droppable parameters get
//! their drop flags set, and each `Return` becomes a copy into the call
//! destination followed by a jump to the continuation. `proc` bodies do not
//! appear in the output. Omitted `proc` signatures stay `Ty::Infer`/`Unit`
//! placeholders; call-site type instantiation belongs to monomorphization.

use std::collections::{BTreeMap, BTreeSet};

use coralc_typeck::{GenericArgTy, Ty, substitute_type_params};

use crate::model::{
    BasicBlock, BlockId, Body, Callee, Operand, Place, Rvalue, Statement, StatementKind, Storage,
    Terminator, TerminatorKind,
};

type ProcKey = (Vec<String>, String);

/// Inlines every `proc` call reachable from the given bodies and drops the
/// `proc` bodies themselves from the result.
pub(crate) fn inline_procs(bodies: Vec<Body>, procs: &BTreeSet<ProcKey>) -> Vec<Body> {
    if procs.is_empty() {
        return bodies;
    }
    let mut pool: BTreeMap<ProcKey, Body> = BTreeMap::new();
    let mut output = Vec::new();
    for body in bodies {
        let key = (body.module.clone(), body.name.clone());
        if procs.contains(&key) {
            pool.insert(key, body);
        } else {
            output.push(body);
        }
    }
    let mut resolved: BTreeMap<ProcKey, Body> = BTreeMap::new();
    let keys: Vec<ProcKey> = pool.keys().cloned().collect();
    for key in &keys {
        resolve(&mut resolved, &pool, key, &mut Vec::new());
    }
    for body in &mut output {
        while let Some((block, key)) = find_call(body, &pool) {
            let Some(callee) = resolved.get(&key).cloned() else {
                // A cycle in the `proc` call graph; the type checker reports
                // it, and leaving the call keeps lowering total.
                break;
            };
            inline_call(body, block, &callee);
        }
    }
    output
}

/// Fully inlines `proc` calls made by one `proc`, depth first. The call graph
/// is acyclic by declaration, and `stack` keeps the pass total if it is not.
fn resolve(
    resolved: &mut BTreeMap<ProcKey, Body>,
    pool: &BTreeMap<ProcKey, Body>,
    key: &ProcKey,
    stack: &mut Vec<ProcKey>,
) {
    if resolved.contains_key(key) || stack.contains(key) {
        return;
    }
    let Some(original) = pool.get(key) else {
        return;
    };
    stack.push(key.clone());
    let mut body = original.clone();
    while let Some((block, callee_key)) = find_call(&body, pool) {
        resolve(resolved, pool, &callee_key, stack);
        let Some(callee) = resolved.get(&callee_key).cloned() else {
            break;
        };
        inline_call(&mut body, block, &callee);
    }
    stack.pop();
    // A call this pass could not expand belongs to a cycle in the `proc`
    // call graph. Type checking rejects such programs before MIR is built;
    // degrading the leftover call to an external callee keeps this pass
    // total if it is reached anyway.
    neutralize_pool_calls(&mut body, pool);
    resolved.insert(key.clone(), body);
}

/// Rewrites every remaining call to a pool `proc` into an external call.
fn neutralize_pool_calls(body: &mut Body, pool: &BTreeMap<ProcKey, Body>) {
    for block in &mut body.blocks {
        let Some(terminator) = &mut block.terminator else {
            continue;
        };
        let TerminatorKind::Call { callee, .. } = &mut terminator.kind else {
            continue;
        };
        let Callee::Function { module, name, .. } = callee else {
            continue;
        };
        if pool.contains_key(&(module.clone(), name.clone())) {
            let display = if module.is_empty() {
                name.clone()
            } else {
                format!("{}::{name}", module.join("::"))
            };
            *callee = Callee::External(display);
        }
    }
}

fn find_call(body: &Body, pool: &BTreeMap<ProcKey, Body>) -> Option<(BlockId, ProcKey)> {
    for (index, block) in body.blocks.iter().enumerate() {
        let Some(Terminator {
            kind:
                TerminatorKind::Call {
                    callee: Callee::Function { module, name, .. },
                    ..
                },
            ..
        }) = &block.terminator
        else {
            continue;
        };
        let key = (module.clone(), name.clone());
        if pool.contains_key(&key) {
            return Some((index, key));
        }
    }
    None
}

/// Splices a copy of `template` over the call terminator of `block`.
///
/// The call's continuation becomes the destination of every callee `Return`,
/// and the call site's argument operands initialize the callee's parameter
/// locals. Locals, blocks and drop flags of the template are renamed into
/// fresh ranges. The caller's unwind edge, when present, is left without a
/// source; callers that need cleanup semantics must keep the call.
pub fn inline_call(body: &mut Body, block: BlockId, template: &Body) {
    let Some(Terminator {
        kind:
            TerminatorKind::Call {
                args,
                dest,
                target,
                callee:
                    Callee::Function {
                        type_args,
                        params: transport,
                        ..
                    },
                ..
            },
        span,
        ..
    }) = body.blocks[block].terminator.take()
    else {
        return;
    };
    let mut callee = template.clone();
    // A generic `proc` body refers to its own type parameters; the call site
    // carries the resolved type arguments in declaration order.
    if !type_args.is_empty() {
        substitute_body_params(&mut callee, &type_args);
    }
    let local_base = body.locals.len();
    let block_base = body.blocks.len();
    let flag_base = max_flag(body).map_or(0, |flag| flag.saturating_add(1));
    // Omitted `proc` annotations stay inference variables in the callee; the
    // call site transports the resolved parameter types, one per slot. The
    // operand types remain a fallback for bodies recorded before templates
    // were available, where constant arguments carry no type of their own.
    let mut infer_subst: BTreeMap<u32, Ty> = BTreeMap::new();
    if let Some(transport) = &transport {
        for (index, ty) in transport.iter().enumerate().take(callee.arg_count) {
            if let Ty::Infer(var) = callee.locals[1 + index].ty {
                infer_subst.insert(var, ty.clone());
            }
        }
    }
    for (index, arg) in args.iter().enumerate().take(callee.arg_count) {
        let Ty::Infer(var) = callee.locals[1 + index].ty else {
            continue;
        };
        if infer_subst.contains_key(&var) {
            continue;
        }
        let Some(ty) = operand_ty(body, arg) else {
            continue;
        };
        if matches!(ty, Ty::Infer(_) | Ty::Error) {
            continue;
        }
        infer_subst.insert(var, ty.clone());
    }
    if !infer_subst.is_empty() {
        substitute_infer_vars(&mut callee, &infer_subst);
    }

    let mut statements = std::mem::take(&mut body.blocks[block].statements);
    for index in 0..callee.arg_count {
        statements.push(Statement {
            kind: StatementKind::StorageLive(local_base + 1 + index),
            span,
        });
    }
    for (index, arg) in args.iter().enumerate().take(callee.arg_count) {
        let local = local_base + 1 + index;
        statements.push(Statement {
            kind: StatementKind::Assign(Place::local(local), Rvalue::Use(arg.clone())),
            span,
        });
    }
    for flag in callee.param_flags.iter().take(callee.arg_count).flatten() {
        statements.push(Statement {
            kind: StatementKind::SetDropFlag(flag_base + flag, true),
            span,
        });
    }
    body.blocks[block].statements = statements;
    body.blocks[block].terminator = Some(Terminator {
        kind: TerminatorKind::Goto(block_base),
        span,
    });

    for source in &callee.blocks {
        let mut mapped = BasicBlock {
            statements: Vec::with_capacity(source.statements.len() + 1),
            terminator: None,
        };
        for statement in &source.statements {
            // The call-site prologue opens parameter storage instead.
            if let StatementKind::StorageLive(local) = &statement.kind
                && *local > 0
                && *local <= callee.arg_count
            {
                continue;
            }
            let mut statement = statement.clone();
            remap_statement(&mut statement, local_base, flag_base);
            mapped.statements.push(statement);
        }
        let terminator = match &source.terminator {
            Some(Terminator {
                kind: TerminatorKind::Return,
                span,
            }) => {
                let value = Operand::Copy(Place::local(local_base + callee.return_local));
                mapped.statements.push(Statement {
                    kind: StatementKind::Assign(dest.clone(), Rvalue::Use(value)),
                    span: *span,
                });
                Terminator {
                    kind: TerminatorKind::Goto(target),
                    span: *span,
                }
            }
            Some(terminator) => {
                let mut terminator = terminator.clone();
                remap_terminator(&mut terminator, local_base, block_base);
                terminator
            }
            None => Terminator {
                kind: TerminatorKind::Unreachable,
                span: callee.span,
            },
        };
        mapped.terminator = Some(terminator);
        body.blocks.push(mapped);
    }
    let mut appended = callee.locals.clone();
    for decl in appended.iter_mut().skip(1).take(callee.arg_count) {
        if decl.storage == Storage::Param {
            decl.storage = Storage::Local;
        }
    }
    body.locals.extend(appended);
}

fn substitute_body_params(body: &mut Body, args: &[Ty]) {
    for decl in &mut body.locals {
        decl.ty = substitute_type_params(&decl.ty, args);
    }
    for block in &mut body.blocks {
        for statement in &mut block.statements {
            if let StatementKind::Assign(_, Rvalue::Cast(_, target)) = &mut statement.kind {
                *target = substitute_type_params(target, args);
            }
        }
        if let Some(terminator) = &mut block.terminator
            && let TerminatorKind::Call { callee, .. } = &mut terminator.kind
            && let Callee::Function {
                type_args, params, ..
            } = callee
        {
            for ty in type_args {
                *ty = substitute_type_params(ty, args);
            }
            if let Some(params) = params {
                for ty in params {
                    *ty = substitute_type_params(ty, args);
                }
            }
        }
    }
}

/// Deeply substitutes the inference variables a `proc` template still carries
/// by the per-call parameter types.
fn substitute_infer_vars(body: &mut Body, vars: &BTreeMap<u32, Ty>) {
    for decl in &mut body.locals {
        decl.ty = substitute_infer_ty(&decl.ty, vars);
    }
    for block in &mut body.blocks {
        for statement in &mut block.statements {
            if let StatementKind::Assign(_, Rvalue::Cast(_, target)) = &mut statement.kind {
                *target = substitute_infer_ty(target, vars);
            }
        }
        if let Some(terminator) = &mut block.terminator
            && let TerminatorKind::Call { callee, .. } = &mut terminator.kind
            && let Callee::Function {
                type_args, params, ..
            } = callee
        {
            for ty in type_args {
                *ty = substitute_infer_ty(ty, vars);
            }
            if let Some(params) = params {
                for ty in params {
                    *ty = substitute_infer_ty(ty, vars);
                }
            }
        }
    }
}

fn substitute_infer_ty(ty: &Ty, vars: &BTreeMap<u32, Ty>) -> Ty {
    match ty {
        Ty::Infer(id) => vars.get(id).cloned().unwrap_or_else(|| ty.clone()),
        Ty::Vec(inner) => Ty::Vec(Box::new(substitute_infer_ty(inner, vars))),
        Ty::Slice(inner) => Ty::Slice(Box::new(substitute_infer_ty(inner, vars))),
        Ty::Array(inner, length) => {
            Ty::Array(Box::new(substitute_infer_ty(inner, vars)), length.clone())
        }
        Ty::Tuple(items) => Ty::Tuple(
            items
                .iter()
                .map(|item| substitute_infer_ty(item, vars))
                .collect(),
        ),
        Ty::Ref {
            region,
            mutable,
            inner,
        } => Ty::Ref {
            region: region.clone(),
            mutable: *mutable,
            inner: Box::new(substitute_infer_ty(inner, vars)),
        },
        Ty::Ptr { mutable, inner } => Ty::Ptr {
            mutable: *mutable,
            inner: Box::new(substitute_infer_ty(inner, vars)),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|param| substitute_infer_ty(param, vars))
                .collect(),
            ret: Box::new(substitute_infer_ty(ret, vars)),
        },
        Ty::Adt { def, args } => Ty::Adt {
            def: *def,
            args: substitute_infer_args(args, vars),
        },
        Ty::External { path, args } => Ty::External {
            path: path.clone(),
            args: substitute_infer_args(args, vars),
        },
        Ty::Projection {
            self_ty,
            trait_path,
            assoc,
        } => Ty::Projection {
            self_ty: Box::new(substitute_infer_ty(self_ty, vars)),
            trait_path: trait_path.clone(),
            assoc: assoc.clone(),
        },
        _ => ty.clone(),
    }
}

fn substitute_infer_args(args: &[GenericArgTy], vars: &BTreeMap<u32, Ty>) -> Vec<GenericArgTy> {
    args.iter()
        .map(|arg| match arg {
            GenericArgTy::Type(ty) => GenericArgTy::Type(substitute_infer_ty(ty, vars)),
            other => other.clone(),
        })
        .collect()
}

fn operand_ty<'a>(body: &'a Body, operand: &Operand) -> Option<&'a Ty> {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => {
            if place.projections.is_empty() {
                Some(&body.locals[place.local].ty)
            } else {
                None
            }
        }
        Operand::Constant(_) | Operand::FnRef(_) => None,
    }
}

fn max_flag(body: &Body) -> Option<u32> {
    let mut max = None;
    for block in &body.blocks {
        for statement in &block.statements {
            let flag = match &statement.kind {
                StatementKind::SetDropFlag(flag, _) => Some(*flag),
                StatementKind::Assign(_, Rvalue::DropFlag(flag)) => Some(*flag),
                _ => None,
            };
            if let Some(flag) = flag {
                max = Some(max.map_or(flag, |current: u32| current.max(flag)));
            }
        }
    }
    max
}

fn remap_statement(statement: &mut Statement, local_base: usize, flag_base: u32) {
    match &mut statement.kind {
        StatementKind::StorageLive(local) | StatementKind::StorageDead(local) => {
            *local += local_base;
        }
        StatementKind::Assign(place, rvalue) => {
            remap_place(place, local_base);
            remap_rvalue(rvalue, local_base, flag_base);
        }
        StatementKind::SetDropFlag(flag, _) => *flag = flag.saturating_add(flag_base),
        StatementKind::TagCheck { place, .. } | StatementKind::Trust { place, .. } => {
            remap_place(place, local_base);
        }
        StatementKind::Await(_) | StatementKind::Nop => {}
    }
}

fn remap_rvalue(rvalue: &mut Rvalue, local_base: usize, flag_base: u32) {
    match rvalue {
        Rvalue::Use(operand)
        | Rvalue::Cast(operand, _)
        | Rvalue::Repeat(operand, _)
        | Rvalue::UnaryOp(_, operand) => remap_operand(operand, local_base),
        Rvalue::Ref(place, _)
        | Rvalue::Copy(place)
        | Rvalue::Move(place)
        | Rvalue::Len(place)
        | Rvalue::Discriminant(place) => remap_place(place, local_base),
        Rvalue::BinaryOp(_, left, right) => {
            remap_operand(left, local_base);
            remap_operand(right, local_base);
        }
        Rvalue::Aggregate(_, operands) | Rvalue::TensorOp(_, operands) => {
            for operand in operands {
                remap_operand(operand, local_base);
            }
        }
        Rvalue::DropFlag(flag) => *flag = flag.saturating_add(flag_base),
    }
}

fn remap_operand(operand: &mut Operand, local_base: usize) {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => remap_place(place, local_base),
        Operand::Constant(_) | Operand::FnRef(_) => {}
    }
}

fn remap_place(place: &mut Place, local_base: usize) {
    place.local += local_base;
    for projection in &mut place.projections {
        if let crate::model::Projection::Index(index) = projection {
            remap_operand(index, local_base);
        }
    }
}

fn remap_terminator(terminator: &mut Terminator, local_base: usize, block_base: usize) {
    match &mut terminator.kind {
        TerminatorKind::Goto(target) => *target += block_base,
        TerminatorKind::SwitchInt {
            operand,
            targets,
            otherwise,
        } => {
            remap_operand(operand, local_base);
            for (_, target) in targets {
                *target += block_base;
            }
            *otherwise += block_base;
        }
        TerminatorKind::Call {
            args,
            dest,
            target,
            unwind,
            ..
        } => {
            for arg in args {
                remap_operand(arg, local_base);
            }
            remap_place(dest, local_base);
            *target += block_base;
            if let Some(unwind) = unwind {
                *unwind += block_base;
            }
        }
        TerminatorKind::Drop { place, target } => {
            remap_place(place, local_base);
            *target += block_base;
        }
        TerminatorKind::Return | TerminatorKind::Unreachable => {}
    }
}
