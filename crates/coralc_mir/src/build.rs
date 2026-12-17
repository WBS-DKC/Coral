//! HIR to MIR lowering.
//!
//! The builder walks one checked body at a time. Expression types and copy
//! classifications come from the type checker so lowering never re-infers.
//! `match` expressions lower to ordered pattern-test chains and `for` loops
//! over bounded integer ranges lower to counted loops. A closure becomes an
//! anonymous body whose leading parameters are the whole variables it uses
//! from enclosing scopes: `move` closures pass them by value (`Copy` copies,
//! other values move) and other closures pass shared or mutable references.
//! The remaining constructs that belong to later slices (`async`, `?`, tensor
//! shapes, `for` over other iterators) lower to a typed `Nop` so a dump never
//! crashes; the verifier and stage records track the gap.
//!
//! Every named local opens its storage with `StorageLive`. Droppable named
//! locals additionally carry a drop flag: `SetDropFlag` tracks initialization,
//! and scope exits (block end, `return`, `break`, `continue`) run guarded
//! `Drop` terminators in reverse declaration order. A move out of a place
//! clears its flag, so partial moves conservatively skip the container drop
//! (a leak, never a double drop). Compiler temporaries are not tracked yet.

use std::collections::{BTreeMap, BTreeSet};

use coralc_ast::expressions::{AssignOpKind, BinaryOpKind, ClosureParam, MacroName, UnaryOpKind};
use coralc_ast::inline_asm::{self, AsmInvocation};
use coralc_ast::items::{Param, ParamKind};
use coralc_ast::node::{Ident, Literal};
use coralc_ast::path::{ExprPath, ExprPathKind, PathIdentKind, TypePath, TypePathKind};
use coralc_ast::patterns::{
    PathPattern, Pattern, PatternKind, RangeBound, RangeBoundKind, StructPatternFieldValue,
};
use coralc_ast::tags::{TagExpr, TagExprKind};
use coralc_ast::types::BaseType;
use coralc_const::{Outcome, eval_array_length};
use coralc_hir::hir::{
    HirBlock, HirClosureBody, HirCrate, HirElseBranchKind, HirExpr, HirExprKind, HirId, HirItem,
    HirItemKind, HirMatchArm, HirModuleBody, HirPlace, HirPlaceKind, HirStmt, HirStmtKind,
    HirStructExprFieldValue,
};
use coralc_lexer::token::{Delimiter, LiteralKind, Punct, Token, TokenKind, TokenTree};
use coralc_span::{Sources, Span};
use coralc_typeck::{
    CheckOutput, ConstArgTy, CopyClass, GenericArgTy, ItemSignature, ParamSig, Region,
    ThreadBuiltin, Ty, TypedBody, UintTy,
};

use crate::inline;
use crate::model::{
    AggregateKind, BasicBlock, BlockId, Body, Callee, DropKind, Local, LocalDecl, Mutability,
    Operand, Place, Projection, Rvalue, Statement, StatementKind, Storage, TensorOpKind,
    Terminator, TerminatorKind,
};

/// Enum definitions by source name; each entry lists variants in declaration
/// order so patterns can address them by index.
type EnumVariants = BTreeMap<String, Vec<String>>;

/// Crate-level `const` items folded to an integer, by source name. Array repeat
/// counts and declared array lengths read these so one folded value is reused
/// instead of being rebuilt per element.
type ConstValues = BTreeMap<String, i128>;

/// Crate-wide lowering context shared by every body.
struct LowerCtx<'a> {
    checked: &'a CheckOutput,
    sources: Sources<'a>,
    enums: &'a EnumVariants,
    consts: &'a ConstValues,
}

/// Lowers every checked body in the crate.
#[must_use]
pub fn build<'a>(
    krate: &'a HirCrate,
    checked: &'a CheckOutput,
    sources: impl Into<Sources<'a>>,
) -> Vec<Body> {
    let sources = sources.into();
    let mut enums = EnumVariants::new();
    collect_enums(&krate.items, &mut enums);
    let consts = collect_consts(&krate.items);
    let ctx = LowerCtx {
        checked,
        sources,
        enums: &enums,
        consts: &consts,
    };
    let mut bodies = Vec::new();
    let mut procs = BTreeSet::new();
    collect(&krate.items, &[], &ctx, &mut bodies, &mut procs);
    inline::inline_procs(bodies, &procs)
}

/// Folds every crate-level `const` with an integer value, resolving references
/// between constants until the map stops growing.
fn collect_consts(items: &[HirItem]) -> ConstValues {
    let mut consts = ConstValues::new();
    let declarations = collect_const_declarations(items);
    for _ in 0..declarations.len().saturating_add(1) {
        let before = consts.len();
        for (name, value) in &declarations {
            if consts.contains_key(name) {
                continue;
            }
            if let Some(folded) = fold_hir_const(value, &consts) {
                consts.insert(name.clone(), folded);
            }
        }
        if consts.len() == before {
            break;
        }
    }
    consts
}

fn collect_const_declarations(items: &[HirItem]) -> Vec<(String, HirExpr)> {
    let mut out = Vec::new();
    for item in items {
        match &item.kind {
            HirItemKind::Const(definition) => {
                out.push((definition.name.kind.name.clone(), definition.value.clone()));
            }
            HirItemKind::Module(module_item) => {
                if let HirModuleBody::Inline(items) = &module_item.body {
                    out.extend(collect_const_declarations(items));
                }
            }
            _ => {}
        }
    }
    out
}

fn collect_enums(items: &[HirItem], enums: &mut EnumVariants) {
    for item in items {
        match &item.kind {
            HirItemKind::Enum(definition) => {
                let variants = definition
                    .variants
                    .iter()
                    .map(|variant| variant.kind.name.kind.name.clone())
                    .collect();
                enums.insert(definition.name.kind.name.clone(), variants);
            }
            HirItemKind::Module(module_item) => {
                if let HirModuleBody::Inline(items) = &module_item.body {
                    collect_enums(items, enums);
                }
            }
            _ => {}
        }
    }
}

fn collect<'a>(
    items: &'a [HirItem],
    module: &[String],
    ctx: &LowerCtx<'a>,
    bodies: &mut Vec<Body>,
    procs: &mut BTreeSet<(Vec<String>, String)>,
) {
    for item in items {
        match &item.kind {
            HirItemKind::Function(function) => {
                if let Some(body) = &function.body {
                    push_body(item.id, &function.params, body, module, ctx, bodies);
                }
            }
            HirItemKind::Proc(proc) => {
                procs.insert((module.to_vec(), proc.name.kind.name.clone()));
                push_body(item.id, &proc.params, &proc.body, module, ctx, bodies);
            }
            HirItemKind::Trait(trait_item) => {
                for member in &trait_item.items {
                    if let coralc_hir::hir::HirTraitItemKind::Method(method) = &member.kind {
                        push_body(member.id, &method.params, &method.body, module, ctx, bodies);
                    }
                }
            }
            HirItemKind::Impl(impl_item) => {
                for member in &impl_item.items {
                    if let coralc_hir::hir::HirImplItemKind::Method(method) = &member.kind {
                        push_body(member.id, &method.params, &method.body, module, ctx, bodies);
                    }
                }
            }
            HirItemKind::Module(module_item) => {
                if let HirModuleBody::Inline(items) = &module_item.body {
                    let mut path = module.to_vec();
                    path.push(module_item.name.kind.name.clone());
                    collect(items, &path, ctx, bodies, procs);
                }
            }
            _ => {}
        }
    }
}

fn push_body<'a>(
    hir: HirId,
    params: &[Param],
    body: &HirBlock,
    module: &[String],
    ctx: &LowerCtx<'a>,
    bodies: &mut Vec<Body>,
) {
    let checked = ctx.checked;
    let Some(&index) = checked.signature_by_hir.get(&hir) else {
        return;
    };
    let signature = &checked.signatures[index];
    let Some(typed) = checked.bodies.iter().find(|typed| typed.hir == hir) else {
        return;
    };
    if let Some((body, nested)) =
        Builder::new(hir, module, index, signature, typed, ctx, params, body).build()
    {
        bodies.push(body);
        bodies.extend(nested);
    }
}

struct LoopInfo {
    label: Option<String>,
    break_target: BlockId,
    continue_target: BlockId,
    result: Option<Place>,
    /// Number of drop scopes that enclose the loop from outside; exits drop
    /// every scope at or above this depth.
    drop_depth: usize,
}

/// One droppable local registered in a drop scope.
#[derive(Clone, Copy)]
struct DropEntry {
    local: Local,
    flag: u32,
}

/// One whole-variable capture of a closure.
struct Capture {
    name: String,
    ty: Ty,
    /// Value drop kind in the closure body; by-reference captures are never
    /// dropped there.
    drop_kind: DropKind,
    /// The closure body assigns or mutably borrows the variable.
    written: bool,
}

struct Builder<'a> {
    hir: HirId,
    module: Vec<String>,
    name: String,
    span: Span,
    param_count: usize,
    typed: &'a TypedBody,
    checked: &'a CheckOutput,
    enums: &'a EnumVariants,
    consts: &'a ConstValues,
    hir_body: Option<&'a HirBlock>,
    sources: Sources<'a>,
    locals: Vec<LocalDecl>,
    blocks: Vec<BasicBlock>,
    current: BlockId,
    loops: Vec<LoopInfo>,
    bindings: Vec<BTreeMap<String, Local>>,
    drop_scopes: Vec<Vec<DropEntry>>,
    drop_flags: u32,
    flag_by_local: BTreeMap<Local, u32>,
    return_local: Local,
    /// Whether the lowered callable is declared `async`.
    is_async: bool,
    /// Next suspension-point state id of this body.
    await_state: u32,
    /// Anonymous closure bodies lowered by this builder, in lowering order.
    nested: Vec<Body>,
    /// Next `{closure#N}` ordinal; source-order lowering keeps it stable.
    closure_ordinal: u32,
}

impl<'a> Builder<'a> {
    fn new(
        hir: HirId,
        module: &[String],
        index: usize,
        signature: &'a ItemSignature,
        typed: &'a TypedBody,
        ctx: &'a LowerCtx<'a>,
        params: &[Param],
        hir_body: &'a HirBlock,
    ) -> Self {
        let checked = ctx.checked;
        let enums = ctx.enums;
        let consts = ctx.consts;
        let sources = ctx.sources;
        let record = checked.proc_inference.get(&index);
        let ret_ty = signature
            .ret
            .clone()
            .or_else(|| record.and_then(|record| record.ret.clone()))
            .unwrap_or(Ty::Unit);
        let mut locals = vec![LocalDecl {
            drop_kind: drop_kind_of(&ret_ty),
            ty: ret_ty.clone(),
            name: None,
            mutable: true,
            storage: Storage::Return,
            span: signature.span,
        }];
        let mut bindings = BTreeMap::new();
        for (index, param) in params.iter().enumerate() {
            let sig_param = signature.params.get(index);
            let ty = match sig_param.map(|param| &param.kind) {
                Some(ParamSig::Typed(ty) | ParamSig::Receiver { ty, .. }) => ty.clone(),
                // Omitted `proc` parameters take their definition-time
                // template; inlining instantiates free variables per call.
                Some(ParamSig::Omitted) | None => record
                    .and_then(|record| record.params.get(index).cloned().flatten())
                    .unwrap_or(Ty::Infer(index as u32)),
            };
            let (name, mutable) = match &param.kind {
                ParamKind::Receiver(_) => (Some("self".to_owned()), false),
                ParamKind::Typed { pattern, .. } => pattern_binding(pattern),
            };
            let name = name.or_else(|| Some(format!("arg{index}")));
            locals.push(LocalDecl {
                drop_kind: drop_kind_of(&ty),
                ty,
                name: name.clone(),
                mutable,
                storage: Storage::Param,
                span: param.span,
            });
            if let Some(name) = name {
                bindings.insert(name, locals.len() - 1);
            }
        }
        let mut drop_scopes = vec![Vec::new()];
        let mut flag_by_local = BTreeMap::new();
        let mut drop_flags = 0_u32;
        // Arity counts the parameter slots actually built, so local `1 + index`
        // stays the parameter at `index` even when the signature disagrees.
        let param_count = locals.len() - 1;
        for (local, decl) in locals.iter().enumerate().skip(1) {
            if decl.drop_kind == DropKind::Drop && decl.storage == Storage::Param {
                let flag = drop_flags;
                drop_flags = drop_flags.saturating_add(1);
                flag_by_local.insert(local, flag);
                drop_scopes[0].push(DropEntry { local, flag });
            }
        }
        Self {
            hir,
            module: module.to_vec(),
            name: signature.name.clone(),
            span: signature.span,
            param_count,
            typed,
            checked,
            enums,
            consts,
            hir_body: Some(hir_body),
            sources,
            locals,
            blocks: vec![BasicBlock::default()],
            current: 0,
            loops: Vec::new(),
            bindings: vec![bindings],
            drop_scopes,
            drop_flags,
            flag_by_local,
            return_local: 0,
            is_async: signature.is_async,
            await_state: 0,
            nested: Vec::new(),
            closure_ordinal: 0,
        }
    }

    /// Builds the anonymous body of a closure. Captured variables become the
    /// leading parameters, in the order given, so the body sees the same names
    /// it used in the enclosing scope.
    #[allow(clippy::too_many_arguments)]
    fn new_closure(
        hir: HirId,
        module: &[String],
        name: String,
        span: Span,
        ret_ty: Ty,
        typed: &'a TypedBody,
        checked: &'a CheckOutput,
        enums: &'a EnumVariants,
        consts: &'a ConstValues,
        sources: Sources<'a>,
        captures: &[Capture],
        params: &[ClosureParam],
        param_tys: &[Ty],
    ) -> Self {
        let mut locals = vec![LocalDecl {
            drop_kind: drop_kind_of(&ret_ty),
            ty: ret_ty.clone(),
            name: None,
            mutable: false,
            storage: Storage::Return,
            span,
        }];
        let mut bindings = BTreeMap::new();
        let mut drop_scopes = vec![Vec::new()];
        let mut flag_by_local = BTreeMap::new();
        let mut drop_flags = 0_u32;
        for capture in captures {
            locals.push(LocalDecl {
                drop_kind: capture.drop_kind,
                ty: capture.ty.clone(),
                name: Some(capture.name.clone()),
                mutable: capture.written,
                storage: Storage::Param,
                span,
            });
            let local = locals.len() - 1;
            bindings.insert(capture.name.clone(), local);
            if capture.drop_kind == DropKind::Drop {
                let flag = drop_flags;
                drop_flags = drop_flags.saturating_add(1);
                flag_by_local.insert(local, flag);
                drop_scopes[0].push(DropEntry { local, flag });
            }
        }
        for (index, param) in params.iter().enumerate() {
            let ty = param_tys.get(index).cloned().unwrap_or(Ty::Unit);
            let (name, mutable) = pattern_binding(&param.kind.pattern);
            let name = name.or_else(|| Some(format!("arg{index}")));
            let drop_kind = drop_kind_of(&ty);
            locals.push(LocalDecl {
                drop_kind,
                ty,
                name: name.clone(),
                mutable,
                storage: Storage::Param,
                span: param.span,
            });
            let local = locals.len() - 1;
            if let Some(name) = name {
                bindings.insert(name, local);
            }
            if drop_kind == DropKind::Drop {
                let flag = drop_flags;
                drop_flags = drop_flags.saturating_add(1);
                flag_by_local.insert(local, flag);
                drop_scopes[0].push(DropEntry { local, flag });
            }
        }
        Self {
            hir,
            module: module.to_vec(),
            name,
            span,
            param_count: captures.len() + params.len(),
            typed,
            checked,
            enums,
            consts,
            hir_body: None,
            sources,
            locals,
            blocks: vec![BasicBlock::default()],
            current: 0,
            loops: Vec::new(),
            bindings: vec![bindings],
            drop_scopes,
            drop_flags,
            flag_by_local,
            return_local: 0,
            is_async: false,
            await_state: 0,
            nested: Vec::new(),
            closure_ordinal: 0,
        }
    }

    /// Opens parameter storage, lowers the item body and finishes the body.
    fn build(mut self) -> Option<(Body, Vec<Body>)> {
        let destination = Place::local(self.return_local);
        let params: Vec<DropEntry> = self.drop_scopes.first().cloned().unwrap_or_default();
        for entry in &params {
            self.emit(StatementKind::StorageLive(entry.local), self.span);
        }
        if let Some(hir_body) = self.hir_body {
            self.lower_block_to(hir_body, Some(destination));
        }
        self.finish()
    }

    /// Lowers a closure body into its own anonymous body. Captured variables
    /// and closure parameters are already registered as entry parameters.
    fn build_closure(mut self, body: &HirClosureBody) -> Option<(Body, Vec<Body>)> {
        let destination = Place::local(self.return_local);
        let params: Vec<DropEntry> = self.drop_scopes.first().cloned().unwrap_or_default();
        for entry in &params {
            self.emit(StatementKind::StorageLive(entry.local), self.span);
        }
        match body {
            HirClosureBody::Expr(expr) => {
                let operand = self.lower_value(expr);
                let dest_is_unit = matches!(self.locals[self.return_local].ty, Ty::Unit);
                if !dest_is_unit {
                    self.emit(
                        StatementKind::Assign(destination, Rvalue::Use(operand)),
                        expr.span,
                    );
                }
            }
            HirClosureBody::Block { block, .. } => {
                self.lower_block_to(block, Some(destination));
            }
        }
        self.finish()
    }

    fn finish(mut self) -> Option<(Body, Vec<Body>)> {
        if self.blocks[self.current].terminator.is_none() {
            let entries: Vec<DropEntry> = self.drop_scopes.first().cloned().unwrap_or_default();
            self.emit_drop_scope(&entries, self.span);
            self.terminate(TerminatorKind::Return, self.span);
        }
        self.clear_flags_on_moves();
        for block in &self.blocks {
            block.terminator.as_ref()?;
        }
        let param_flags = (1..=self.param_count)
            .map(|local| self.flag_by_local.get(&local).copied())
            .collect();
        let body = Body {
            hir: self.hir,
            name: self.name,
            module: self.module,
            span: self.span,
            is_async: self.is_async,
            arg_count: self.param_count,
            return_local: self.return_local,
            locals: self.locals,
            blocks: self.blocks,
            param_flags,
        };
        Some((body, self.nested))
    }

    fn ty(&self, expr: &HirExpr) -> Ty {
        match self.typed.expr_types.get(&expr.id).cloned() {
            Some(Ty::Error) | None => Ty::Unit,
            Some(ty) => ty,
        }
    }

    fn class(&self, expr: &HirExpr) -> CopyClass {
        self.typed
            .copy_classes
            .get(&expr.id)
            .copied()
            .unwrap_or(CopyClass::Copy)
    }

    fn new_local(
        &mut self,
        ty: Ty,
        storage: Storage,
        name: Option<String>,
        mutable: bool,
        span: Span,
    ) -> Local {
        self.locals.push(LocalDecl {
            drop_kind: drop_kind_of(&ty),
            ty,
            name,
            mutable,
            storage,
            span,
        });
        let local = self.locals.len() - 1;
        let drop_kind = self.locals[local].drop_kind;
        let named = self.locals[local].storage == Storage::Local;
        if named {
            self.emit(StatementKind::StorageLive(local), span);
        }
        if drop_kind == DropKind::Drop && named {
            let flag = self.drop_flags;
            self.drop_flags = self.drop_flags.saturating_add(1);
            self.flag_by_local.insert(local, flag);
            if let Some(scope) = self.drop_scopes.last_mut() {
                scope.push(DropEntry { local, flag });
            }
        }
        local
    }

    /// Marks a tracked local initialized after its assignment.
    fn mark_initialized(&mut self, place: &Place, span: Span) {
        if !place.projections.is_empty() {
            return;
        }
        if let Some(&flag) = self.flag_by_local.get(&place.local) {
            self.emit(StatementKind::SetDropFlag(flag, true), span);
        }
    }

    /// Emits guarded drops for `entries` in reverse order if the current block
    /// is still open.
    fn emit_drop_scope(&mut self, entries: &[DropEntry], span: Span) {
        if self.blocks[self.current].terminator.is_some() {
            return;
        }
        for entry in entries.iter().rev() {
            self.emit_guarded_drop(*entry, span);
        }
    }

    /// One drop flag test, a guarded `Drop` terminator and `StorageDead`.
    fn emit_guarded_drop(&mut self, entry: DropEntry, span: Span) {
        let condition = self.assign_temp(Ty::Bool, Rvalue::DropFlag(entry.flag), span);
        let drop_block = self.new_block();
        let after = self.new_block();
        self.terminate(
            TerminatorKind::SwitchInt {
                operand: Operand::Copy(Place::local(condition)),
                targets: vec![(0, after)],
                otherwise: drop_block,
            },
            span,
        );
        self.current = drop_block;
        self.terminate(
            TerminatorKind::Drop {
                place: Place::local(entry.local),
                target: after,
            },
            span,
        );
        self.current = after;
        self.emit(StatementKind::SetDropFlag(entry.flag, false), span);
        self.emit(StatementKind::StorageDead(entry.local), span);
    }

    fn pop_drop_scope(&mut self, span: Span) {
        let Some(entries) = self.drop_scopes.pop() else {
            return;
        };
        self.emit_drop_scope(&entries, span);
    }

    fn emit_drops_above(&mut self, depth: usize, span: Span) {
        let depth = depth.min(self.drop_scopes.len());
        let entries: Vec<DropEntry> = self.drop_scopes[depth..]
            .iter()
            .flatten()
            .copied()
            .collect();
        self.emit_drop_scope(&entries, span);
    }

    /// Clears drop flags for locals moved out of after the fact: a move
    /// statement is followed by flag clears, and a call that consumes moved
    /// arguments clears them at the start of its continuation block.
    fn clear_flags_on_moves(&mut self) {
        if self.flag_by_local.is_empty() {
            return;
        }
        let mut prepends: Vec<Vec<u32>> = vec![Vec::new(); self.blocks.len()];
        for index in 0..self.blocks.len() {
            let statements = std::mem::take(&mut self.blocks[index].statements);
            let mut rebuilt = Vec::with_capacity(statements.len());
            for statement in statements {
                let mut moved = BTreeSet::new();
                if let StatementKind::Assign(_, rvalue) = &statement.kind {
                    collect_moved_locals(rvalue, &mut moved);
                }
                let span = statement.span;
                let clears: Vec<u32> = moved
                    .iter()
                    .filter_map(|local| self.flag_by_local.get(local).copied())
                    .collect();
                rebuilt.push(statement);
                for flag in clears {
                    rebuilt.push(Statement {
                        kind: StatementKind::SetDropFlag(flag, false),
                        span,
                    });
                }
            }
            self.blocks[index].statements = rebuilt;
            let call_moves = match &self.blocks[index].terminator {
                Some(terminator) => match &terminator.kind {
                    TerminatorKind::Call { args, target, .. } => {
                        let mut moved = BTreeSet::new();
                        for arg in args {
                            collect_moved_operand(arg, &mut moved);
                        }
                        moved
                            .into_iter()
                            .filter_map(|local| self.flag_by_local.get(&local).copied())
                            .map(|flag| (flag, *target))
                            .collect::<Vec<_>>()
                    }
                    _ => Vec::new(),
                },
                None => Vec::new(),
            };
            for (flag, target) in call_moves {
                prepends[target].push(flag);
            }
        }
        for (index, flags) in prepends.iter().enumerate() {
            if flags.is_empty() {
                continue;
            }
            let span = self.blocks[index]
                .statements
                .first()
                .map_or(self.span, |statement| statement.span);
            let mut prefix: Vec<Statement> = flags
                .iter()
                .map(|flag| Statement {
                    kind: StatementKind::SetDropFlag(*flag, false),
                    span,
                })
                .collect();
            prefix.append(&mut self.blocks[index].statements);
            self.blocks[index].statements = prefix;
        }
    }

    fn new_temp(&mut self, ty: Ty, span: Span) -> Local {
        self.new_local(ty, Storage::Temp, None, true, span)
    }

    fn new_block(&mut self) -> BlockId {
        self.blocks.push(BasicBlock::default());
        self.blocks.len() - 1
    }

    fn terminate(&mut self, kind: TerminatorKind, span: Span) {
        debug_assert!(self.blocks[self.current].terminator.is_none());
        self.blocks[self.current].terminator = Some(Terminator { kind, span });
    }

    fn goto(&mut self, target: BlockId, span: Span) {
        self.terminate(TerminatorKind::Goto(target), span);
    }

    fn assign_temp(&mut self, ty: Ty, rvalue: Rvalue, span: Span) -> Local {
        let local = self.new_temp(ty, span);
        self.emit(StatementKind::Assign(Place::local(local), rvalue), span);
        local
    }

    fn emit(&mut self, kind: StatementKind, span: Span) {
        self.blocks[self.current]
            .statements
            .push(Statement { kind, span });
    }

    fn unit_operand(&self) -> Operand {
        Operand::Constant("()".to_owned())
    }

    fn bind(&mut self, name: String, local: Local) {
        if let Some(scope) = self.bindings.last_mut() {
            scope.insert(name, local);
        }
    }

    fn lookup(&self, name: &str) -> Option<Local> {
        self.bindings
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    fn lower_block_to(&mut self, block: &HirBlock, dest: Option<Place>) {
        self.bindings.push(BTreeMap::new());
        self.drop_scopes.push(Vec::new());
        for statement in &block.kind.statements {
            self.lower_statement(statement);
        }
        let tail_span = block
            .kind
            .tail
            .as_ref()
            .map_or(block.span, |tail| tail.span);
        let tail = block.kind.tail.as_ref().map(|tail| self.lower_value(tail));
        self.bindings.pop();
        let dest_is_unit = dest
            .as_ref()
            .is_some_and(|place| matches!(self.locals[place.local].ty, Ty::Unit));
        match tail {
            Some(operand) => {
                if let (Some(dest), false) = (dest, dest_is_unit) {
                    self.emit(StatementKind::Assign(dest, Rvalue::Use(operand)), tail_span);
                }
            }
            None => {
                if let Some(dest) = dest
                    && !dest_is_unit
                {
                    let unit = self.unit_operand();
                    self.emit(StatementKind::Assign(dest, Rvalue::Use(unit)), block.span);
                }
            }
        }
        self.pop_drop_scope(tail_span);
    }

    fn lower_statement(&mut self, statement: &HirStmt) {
        match &statement.kind {
            HirStmtKind::Empty | HirStmtKind::InnerAttribute(_) => {}
            HirStmtKind::Let {
                pattern, ty, init, ..
            } => {
                let local = self.lower_let(pattern, ty, init);
                if let (Some(local), Some(ty)) = (local, ty)
                    && let Some(clause) = &ty.kind.tag_clause
                {
                    let tag = if clause.positive {
                        clause.tag.clone()
                    } else {
                        negated_tag(&clause.tag)
                    };
                    self.emit(
                        StatementKind::TagCheck {
                            place: Place::local(local),
                            tag,
                        },
                        ty.span,
                    );
                }
            }
            HirStmtKind::Expr { expr, semi, .. } => {
                if *semi && let HirExprKind::TagCheck { expr: inner, tag } = &expr.kind {
                    self.lower_tag_check_statement(expr, inner, tag);
                } else {
                    self.lower_value(expr);
                }
            }
            HirStmtKind::Trust { place, tag } => {
                if let Some(place) = self.lower_hir_place(place) {
                    self.emit(
                        StatementKind::Trust {
                            place,
                            tag: tag.clone(),
                        },
                        statement.span,
                    );
                }
            }
            HirStmtKind::CompileAssert(_) | HirStmtKind::Item(_) => {}
        }
    }

    fn lower_let(
        &mut self,
        pattern: &Pattern,
        annotation: &Option<coralc_ast::types::Type>,
        init: &coralc_hir::hir::HirLetInitializer,
    ) -> Option<Local> {
        // The declared array length survives onto the local so the verifier can
        // compare it against what the initializer actually builds.
        let init_ty = self.ty(&init.value);
        let declared = annotation
            .as_ref()
            .and_then(|ty| declared_array_length(&ty.kind.base));
        let local_ty = match (&init_ty, declared) {
            (Ty::Array(element, _), Some(length)) if length >= 0 => {
                Ty::Array(element.clone(), ConstArgTy::Literal(length.to_string()))
            }
            _ => init_ty,
        };
        let (name, mutable) = pattern_binding(pattern);
        let local = self.new_local(
            local_ty,
            Storage::Local,
            name.clone(),
            mutable,
            init.value.span,
        );
        let rvalue = match init.op {
            coralc_ast::statements::LetOp::Move => {
                if let Some(source) = self.lower_place(&init.value) {
                    Rvalue::Move(source)
                } else {
                    Rvalue::Use(self.lower_value(&init.value))
                }
            }
            coralc_ast::statements::LetOp::Copy => Rvalue::Use(self.lower_value(&init.value)),
        };
        self.emit(
            StatementKind::Assign(Place::local(local), rvalue),
            init.value.span,
        );
        self.mark_initialized(&Place::local(local), init.value.span);
        if let Some(name) = name {
            self.bind(name, local);
        }
        Some(local)
    }

    fn lower_hir_place(&mut self, place: &HirPlace) -> Option<Place> {
        match &place.kind {
            HirPlaceKind::Path(path) => {
                let segments = plain_segments(path);
                if let [name] = segments.as_slice() {
                    return self.lookup(name).map(Place::local);
                }
                None
            }
            HirPlaceKind::Field { base, field } => {
                let mut place = self.lower_hir_place(base)?;
                place
                    .projections
                    .push(Projection::Field(field.kind.name.clone()));
                Some(place)
            }
            HirPlaceKind::Index { base, index } => {
                let mut place = self.lower_hir_place(base)?;
                let index = self.lower_value(index);
                place.projections.push(Projection::Index(Box::new(index)));
                Some(place)
            }
            HirPlaceKind::Deref(base) => {
                let mut place = self.lower_hir_place(base)?;
                place.projections.push(Projection::Deref);
                Some(place)
            }
        }
    }

    /// Lowers the checked operand of `e#tag` into a place for the tag check.
    fn lower_tag_check_statement(&mut self, expr: &HirExpr, inner: &HirExpr, tag: &TagExpr) {
        if let Some(place) = self.lower_place(inner) {
            self.emit(
                StatementKind::TagCheck {
                    place,
                    tag: tag.clone(),
                },
                expr.span,
            );
            return;
        }
        let operand = self.lower_value(inner);
        let place = self.materialize_operand(inner, operand);
        self.emit(
            StatementKind::TagCheck {
                place,
                tag: tag.clone(),
            },
            expr.span,
        );
    }

    fn lower_tag_check(&mut self, expr: &HirExpr, inner: &HirExpr, tag: &TagExpr) -> Operand {
        if let Some(place) = self.lower_place(inner) {
            self.emit(
                StatementKind::TagCheck {
                    place: place.clone(),
                    tag: tag.clone(),
                },
                expr.span,
            );
            return self.load_place_with_class(place, inner);
        }
        let operand = self.lower_value(inner);
        let place = self.materialize_operand(inner, operand.clone());
        self.emit(
            StatementKind::TagCheck {
                place,
                tag: tag.clone(),
            },
            expr.span,
        );
        operand
    }

    /// Stores an operand in a fresh temporary so it has a place to check.
    fn materialize_operand(&mut self, expr: &HirExpr, operand: Operand) -> Place {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => place,
            other => {
                let local = self.new_temp(self.ty(expr), expr.span);
                self.emit(
                    StatementKind::Assign(Place::local(local), Rvalue::Use(other)),
                    expr.span,
                );
                Place::local(local)
            }
        }
    }

    fn lower_value(&mut self, expr: &HirExpr) -> Operand {
        match &expr.kind {
            HirExprKind::Literal(literal) => Operand::Constant(literal.kind.text.clone()),
            HirExprKind::Path(path) => self.lower_path(path, expr),
            HirExprKind::Paren(inner) => self.lower_value(inner),
            HirExprKind::Struct { path, fields } => {
                let mut operands = Vec::new();
                for field in fields {
                    match &field.kind.field {
                        HirStructExprFieldValue::Shorthand(name) => {
                            if let Some(local) = self.lookup(&name.kind.name) {
                                operands.push(self.load_place(Place::local(local)));
                            }
                        }
                        HirStructExprFieldValue::Explicit { value, .. } => {
                            operands.push(self.lower_value(value));
                        }
                    }
                }
                let ty = self.ty(expr);
                let local = self.assign_temp(
                    ty,
                    Rvalue::Aggregate(AggregateKind::Struct(expr_path_name(path)), operands),
                    expr.span,
                );
                self.temp_operand(local)
            }
            HirExprKind::Tuple { items, .. } => {
                let operands = self.lower_operands(items);
                let ty = self.ty(expr);
                let local = self.assign_temp(
                    ty,
                    Rvalue::Aggregate(AggregateKind::Tuple, operands),
                    expr.span,
                );
                self.temp_operand(local)
            }
            HirExprKind::Array { items, .. } => {
                let operands = self.lower_operands(items);
                let ty = self.ty(expr);
                let local = self.assign_temp(
                    ty,
                    Rvalue::Aggregate(AggregateKind::Array, operands),
                    expr.span,
                );
                self.temp_operand(local)
            }
            HirExprKind::Repeat { value, count } => {
                // One folded node: the element lowers once and the count becomes
                // a decimal, so cost stays linear in the source, not the length.
                let value = self.lower_value(value);
                let ty = self.ty(expr);
                let count = self.repeat_count(count);
                let local = self.assign_temp(ty, Rvalue::Repeat(value, count), expr.span);
                self.temp_operand(local)
            }
            HirExprKind::Block(block) => {
                let ty = self.ty(expr);
                if matches!(ty, Ty::Unit | Ty::Never) {
                    self.lower_block_to(block, None);
                    self.unit_operand()
                } else {
                    let local = self.new_temp(ty, expr.span);
                    self.lower_block_to(block, Some(Place::local(local)));
                    self.temp_operand(local)
                }
            }
            HirExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => self.lower_if(expr, condition, then_branch, else_branch.as_ref()),
            HirExprKind::Loop { label, body } => self.lower_loop(expr, label, body),
            HirExprKind::While {
                label,
                condition,
                body,
            } => self.lower_while(expr, label, condition, body),
            HirExprKind::Unary { op, operand } => self.lower_unary(expr, *op, operand),
            HirExprKind::Binary { op, left, right } => self.lower_binary(expr, *op, left, right),
            HirExprKind::Cast { expr: inner, .. } => {
                let operand = self.lower_value(inner);
                let ty = self.ty(expr);
                let local = self.assign_temp(ty.clone(), Rvalue::Cast(operand, ty), expr.span);
                self.temp_operand(local)
            }
            HirExprKind::Assign { op, left, right } => {
                self.lower_assign(*op, left, right);
                self.unit_operand()
            }
            HirExprKind::Field { base, field } => {
                let Some(mut place) = self.lower_place(base) else {
                    return self.unsupported(expr);
                };
                place
                    .projections
                    .push(Projection::Field(field.kind.name.clone()));
                self.load_place_with_class(place, expr)
            }
            HirExprKind::TupleField { base, index } => {
                let Some(mut place) = self.lower_place(base) else {
                    return self.unsupported(expr);
                };
                place
                    .projections
                    .push(Projection::TupleField(literal_index(index)));
                self.load_place_with_class(place, expr)
            }
            HirExprKind::Index { base, index } => {
                let Some(mut place) = self.lower_place(base) else {
                    return self.unsupported(expr);
                };
                let index = self.lower_value(index);
                place.projections.push(Projection::Index(Box::new(index)));
                self.load_place_with_class(place, expr)
            }
            HirExprKind::Call { callee, args } => self.lower_call(expr, callee, args),
            HirExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } => self.lower_method_call(expr, receiver, method, args),
            HirExprKind::Return(value) => {
                if let Some(value) = value {
                    let operand = self.lower_value(value);
                    self.emit(
                        StatementKind::Assign(
                            Place::local(self.return_local),
                            Rvalue::Use(operand),
                        ),
                        value.span,
                    );
                }
                let entries: Vec<DropEntry> = self.drop_scopes.iter().flatten().copied().collect();
                self.emit_drop_scope(&entries, expr.span);
                self.terminate(TerminatorKind::Return, expr.span);
                self.current = self.new_block();
                Operand::Constant("!".to_owned())
            }
            HirExprKind::Break { label, value } => {
                let chosen = self.loop_index(label).map(|index| {
                    let info = &self.loops[index];
                    (info.break_target, info.drop_depth, info.result.clone())
                });
                if let (Some(value), Some((_, _, result))) = (value, &chosen) {
                    let operand = self.lower_value(value);
                    if let Some(target) = result.clone() {
                        self.emit(
                            StatementKind::Assign(target, Rvalue::Use(operand)),
                            value.span,
                        );
                    }
                }
                if let Some((break_target, depth, _)) = chosen {
                    self.emit_drops_above(depth, expr.span);
                    self.goto(break_target, expr.span);
                } else {
                    self.terminate(TerminatorKind::Unreachable, expr.span);
                }
                self.current = self.new_block();
                Operand::Constant("!".to_owned())
            }
            HirExprKind::Continue { label } => {
                let chosen = self.loop_index(label).map(|index| {
                    let info = &self.loops[index];
                    (info.continue_target, info.drop_depth)
                });
                if let Some((target, depth)) = chosen {
                    self.emit_drops_above(depth, expr.span);
                    self.goto(target, expr.span);
                } else {
                    self.terminate(TerminatorKind::Unreachable, expr.span);
                }
                self.current = self.new_block();
                Operand::Constant("!".to_owned())
            }
            HirExprKind::Unsafe(block) | HirExprKind::TryBlock(block) => {
                let ty = self.ty(expr);
                if matches!(ty, Ty::Unit | Ty::Never) {
                    self.lower_block_to(block, None);
                    self.unit_operand()
                } else {
                    let local = self.new_temp(ty, expr.span);
                    self.lower_block_to(block, Some(Place::local(local)));
                    self.temp_operand(local)
                }
            }
            HirExprKind::Await { base } => {
                self.lower_value(base);
                let state = self.await_state;
                self.await_state = self.await_state.saturating_add(1);
                let local = self.new_temp(self.ty(expr), expr.span);
                self.emit(StatementKind::Await(state), expr.span);
                self.temp_operand(local)
            }
            HirExprKind::Propagate { base } => {
                self.lower_value(base);
                self.unsupported(expr)
            }
            HirExprKind::TagCheck { expr: inner, tag } => self.lower_tag_check(expr, inner, tag),
            HirExprKind::Launch { args, .. } => {
                let operands = self.lower_operands(args);
                let dest_local = self.new_temp(self.ty(expr), expr.span);
                let target = self.new_block();
                self.terminate(
                    TerminatorKind::Call {
                        callee: Callee::Intrinsic("gpu_launch".to_owned()),
                        args: operands,
                        dest: Place::local(dest_local),
                        target,
                        unwind: None,
                    },
                    expr.span,
                );
                self.current = target;
                self.temp_operand(dest_local)
            }
            HirExprKind::MacroCall { name, tree } => self.lower_macro_call(expr, name, tree),
            HirExprKind::Match { scrutinee, arms } => self.lower_match(expr, scrutinee, arms),
            HirExprKind::For {
                label,
                pattern,
                iterator,
                body,
            } => self.lower_for(expr, label, pattern, iterator, body),
            HirExprKind::Closure {
                is_move,
                params,
                body,
            } => self.lower_closure(expr, *is_move, params, body),
            HirExprKind::Range { .. } => self.unsupported(expr),
        }
    }

    fn lower_operands(&mut self, exprs: &[HirExpr]) -> Vec<Operand> {
        exprs.iter().map(|expr| self.lower_value(expr)).collect()
    }

    fn unsupported(&mut self, expr: &HirExpr) -> Operand {
        let local = self.new_temp(self.ty(expr), expr.span);
        self.emit(StatementKind::Nop, expr.span);
        self.temp_operand(local)
    }

    /// Lowers a built-in macro call.
    ///
    /// `asm!` becomes a call to the `asm::` device intrinsic carrying the
    /// template (hex-encoded so the intrinsic name stays delimiter-safe).
    /// `print!` and `println!` with a literal-only payload become a call to
    /// the `print::print`/`print::println` intrinsic, which the backend turns
    /// into a call that writes the literal to standard output. Every other
    /// built-in macro is opaque at this stage, so the value is a typed `Nop`,
    /// but arguments named by bare identifiers are read so borrow checking
    /// sees them (for example the operands of `println!`).
    fn lower_macro_call(&mut self, expr: &HirExpr, name: &MacroName, tree: &TokenTree) -> Operand {
        if let Some(invocation) = asm_invocation(name, tree, self.sources) {
            return self.lower_inline_asm(expr, &invocation);
        }
        let local = self.new_temp(self.ty(expr), expr.span);
        if let Some((intrinsic, text)) = print_intrinsic(name, tree, self.sources) {
            let target = self.new_block();
            self.terminate(
                TerminatorKind::Call {
                    callee: Callee::Intrinsic(intrinsic.to_owned()),
                    args: vec![Operand::Constant(text)],
                    dest: Place::local(local),
                    target,
                    unwind: None,
                },
                expr.span,
            );
            self.current = target;
            return self.temp_operand(local);
        }
        for name in macro_local_reads(tree, self.sources) {
            if let Some(place) = self.lookup(&name) {
                self.emit(
                    StatementKind::Assign(
                        Place::local(local),
                        Rvalue::Use(Operand::Copy(Place::local(place))),
                    ),
                    expr.span,
                );
            }
        }
        self.emit(StatementKind::Nop, expr.span);
        self.temp_operand(local)
    }

    /// Renders an array repeat count: folded to a decimal when the count is a
    /// compile-time constant, otherwise left as the literal text.
    fn repeat_count(&self, count: &HirExpr) -> String {
        match fold_hir_const(count, self.consts) {
            Some(value) => value.to_string(),
            None => literal_text(count),
        }
    }

    fn temp_operand(&self, local: Local) -> Operand {
        match self.locals[local].drop_kind {
            DropKind::Copy => Operand::Copy(Place::local(local)),
            DropKind::Drop => Operand::Move(Place::local(local)),
        }
    }

    /// Lowers one `asm!` invocation into a call of the `asm::` device
    /// intrinsic: the inputs become call arguments and the single `out`
    /// operand becomes the call destination (draft §10.6).
    fn lower_inline_asm(&mut self, expr: &HirExpr, invocation: &AsmInvocation) -> Operand {
        let mut args = Vec::new();
        for operand in invocation.inputs() {
            match self.lookup(&operand.local) {
                Some(local) => args.push(Operand::Copy(Place::local(local))),
                None => {
                    // The type checker reports unknown operands; nothing to
                    // lower if one slipped through.
                    let local = self.new_temp(self.ty(expr), expr.span);
                    self.emit(StatementKind::Nop, expr.span);
                    return self.temp_operand(local);
                }
            }
        }
        let output = invocation
            .outputs()
            .next()
            .and_then(|operand| self.lookup(&operand.local));
        let kind = if output.is_some() { "out" } else { "none" };
        let (dest_local, dest) = match output {
            Some(local) => (local, Place::local(local)),
            None => {
                let local = self.new_temp(Ty::Unit, expr.span);
                (local, Place::local(local))
            }
        };
        let callee = Callee::Intrinsic(format!(
            "asm::{kind}::{}",
            hex_encode(invocation.template.as_bytes())
        ));
        let target = self.new_block();
        self.terminate(
            TerminatorKind::Call {
                callee,
                args,
                dest,
                target,
                unwind: None,
            },
            expr.span,
        );
        self.current = target;
        self.temp_operand(dest_local)
    }

    fn load_place(&mut self, place: Place) -> Operand {
        match self.locals[place.local].drop_kind {
            DropKind::Copy => Operand::Copy(place),
            DropKind::Drop => Operand::Move(place),
        }
    }

    fn load_place_with_class(&mut self, place: Place, expr: &HirExpr) -> Operand {
        match self.class(expr) {
            CopyClass::Copy => Operand::Copy(place),
            CopyClass::Clone => {
                let local = self.clone_place(place, expr.span);
                self.temp_operand(local)
            }
            CopyClass::Move => Operand::Move(place),
        }
    }

    fn clone_place(&mut self, place: Place, span: Span) -> Local {
        let ty = self.locals[place.local].ty.clone();
        let local = self.new_temp(ty, span);
        let target = self.new_block();
        self.terminate(
            TerminatorKind::Call {
                callee: Callee::Intrinsic("Clone::clone".to_owned()),
                args: vec![Operand::Copy(place)],
                dest: Place::local(local),
                target,
                unwind: None,
            },
            span,
        );
        self.current = target;
        local
    }

    fn lower_path(&mut self, path: &ExprPath, expr: &HirExpr) -> Operand {
        let segments = plain_segments(path);
        if let [name] = segments.as_slice()
            && let Some(local) = self.lookup(name)
        {
            let place = Place::local(local);
            return match self.class(expr) {
                CopyClass::Copy => Operand::Copy(place),
                CopyClass::Clone => {
                    let local = self.clone_place(place, expr.span);
                    self.temp_operand(local)
                }
                CopyClass::Move => Operand::Move(place),
            };
        }
        let text = segments.join("::");
        if self.resolve_function(&segments).is_some() {
            return Operand::FnRef(text);
        }
        Operand::Constant(text)
    }

    fn resolve_function(&self, segments: &[String]) -> Option<(Vec<String>, String, usize)> {
        let name = segments.last()?.clone();
        let module = if segments.len() > 1 {
            segments[..segments.len() - 1].to_vec()
        } else {
            self.module.clone()
        };
        self.checked
            .signatures
            .iter()
            .find(|signature| {
                signature.name == name && (signature.module == module || segments.len() == 1)
            })
            .map(|signature| {
                (
                    signature.module.clone(),
                    signature.name.clone(),
                    signature.params.len(),
                )
            })
    }

    fn lower_place(&mut self, expr: &HirExpr) -> Option<Place> {
        match &expr.kind {
            HirExprKind::Path(path) => {
                let segments = plain_segments(path);
                if let [name] = segments.as_slice() {
                    return self.lookup(name).map(Place::local);
                }
                None
            }
            HirExprKind::Paren(inner) => self.lower_place(inner),
            HirExprKind::Field { base, field } => {
                let mut place = self.lower_place(base)?;
                place
                    .projections
                    .push(Projection::Field(field.kind.name.clone()));
                Some(place)
            }
            HirExprKind::TupleField { base, index } => {
                let mut place = self.lower_place(base)?;
                place
                    .projections
                    .push(Projection::TupleField(literal_index(index)));
                Some(place)
            }
            HirExprKind::Index { base, index } => {
                let mut place = self.lower_place(base)?;
                let index = self.lower_value(index);
                place.projections.push(Projection::Index(Box::new(index)));
                Some(place)
            }
            HirExprKind::Unary {
                op: UnaryOpKind::Deref,
                operand,
            } => {
                let mut place = self.lower_place(operand)?;
                place.projections.push(Projection::Deref);
                Some(place)
            }
            _ => None,
        }
    }

    fn lower_unary(&mut self, expr: &HirExpr, op: UnaryOpKind, operand: &HirExpr) -> Operand {
        match op {
            UnaryOpKind::Move => {
                if let Some(place) = self.lower_place(operand) {
                    Operand::Move(place)
                } else {
                    self.lower_value(operand)
                }
            }
            UnaryOpKind::Ref { mutable } => {
                let Some(place) = self.lower_place(operand) else {
                    return self.unsupported(expr);
                };
                let ty = self.ty(expr);
                let mutability = if mutable {
                    Mutability::Mutable
                } else {
                    Mutability::Shared
                };
                let local = self.assign_temp(ty, Rvalue::Ref(place, mutability), expr.span);
                self.temp_operand(local)
            }
            UnaryOpKind::Deref => {
                let Some(mut place) = self.lower_place(operand) else {
                    return self.unsupported(expr);
                };
                place.projections.push(Projection::Deref);
                self.load_place_with_class(place, expr)
            }
            UnaryOpKind::Neg | UnaryOpKind::Not => {
                let operand = self.lower_value(operand);
                let local =
                    self.assign_temp(self.ty(expr), Rvalue::UnaryOp(op, operand), expr.span);
                self.temp_operand(local)
            }
        }
    }

    fn lower_binary(
        &mut self,
        expr: &HirExpr,
        op: BinaryOpKind,
        left: &HirExpr,
        right: &HirExpr,
    ) -> Operand {
        if matches!(op, BinaryOpKind::And | BinaryOpKind::Or) {
            return self.lower_short_circuit(expr, op, left, right);
        }
        let left = self.lower_value(left);
        let right = self.lower_value(right);
        let rvalue = if op == BinaryOpKind::MatMul {
            Rvalue::TensorOp(TensorOpKind::MatMul, vec![left, right])
        } else {
            Rvalue::BinaryOp(op, left, right)
        };
        let local = self.assign_temp(self.ty(expr), rvalue, expr.span);
        self.temp_operand(local)
    }

    fn lower_short_circuit(
        &mut self,
        expr: &HirExpr,
        op: BinaryOpKind,
        left: &HirExpr,
        right: &HirExpr,
    ) -> Operand {
        let local = self.new_temp(self.ty(expr), expr.span);
        let left_operand = self.lower_value(left);
        let rhs_block = self.new_block();
        let short_block = self.new_block();
        let join = self.new_block();
        let (when_zero, otherwise) = if op == BinaryOpKind::And {
            (short_block, rhs_block)
        } else {
            (rhs_block, short_block)
        };
        self.terminate(
            TerminatorKind::SwitchInt {
                operand: left_operand,
                targets: vec![(0, when_zero)],
                otherwise,
            },
            expr.span,
        );
        self.current = short_block;
        let value = Operand::Constant(if op == BinaryOpKind::And {
            "false".to_owned()
        } else {
            "true".to_owned()
        });
        self.emit(
            StatementKind::Assign(Place::local(local), Rvalue::Use(value)),
            expr.span,
        );
        self.goto(join, expr.span);
        self.current = rhs_block;
        let right_operand = self.lower_value(right);
        self.emit(
            StatementKind::Assign(Place::local(local), Rvalue::Use(right_operand)),
            expr.span,
        );
        self.goto(join, expr.span);
        self.current = join;
        self.temp_operand(local)
    }

    fn lower_assign(&mut self, op: AssignOpKind, left: &HirExpr, right: &HirExpr) {
        let Some(place) = self.lower_place(left) else {
            self.lower_value(right);
            self.emit(StatementKind::Nop, left.span);
            return;
        };
        match op {
            AssignOpKind::Assign => {
                let operand = self.lower_value(right);
                self.emit(
                    StatementKind::Assign(place.clone(), Rvalue::Use(operand)),
                    left.span,
                );
                self.mark_initialized(&place, left.span);
            }
            AssignOpKind::Move => {
                if let Some(source) = self.lower_place(right) {
                    self.emit(
                        StatementKind::Assign(place.clone(), Rvalue::Move(source)),
                        left.span,
                    );
                } else {
                    let operand = self.lower_value(right);
                    self.emit(
                        StatementKind::Assign(place.clone(), Rvalue::Use(operand)),
                        left.span,
                    );
                }
                self.mark_initialized(&place, left.span);
            }
            _ => {
                let rhs = self.lower_value(right);
                let lhs = self.load_place_per_copy(place.clone(), left.span);
                let binary = compound_binary(op);
                self.emit(
                    StatementKind::Assign(place.clone(), Rvalue::BinaryOp(binary, lhs, rhs)),
                    left.span,
                );
                self.mark_initialized(&place, left.span);
            }
        }
    }

    fn load_place_per_copy(&mut self, place: Place, span: Span) -> Operand {
        let ty = self.locals[place.local].ty.clone();
        if copy_ty(&ty) {
            Operand::Copy(place)
        } else {
            let local = self.clone_place(place, span);
            self.temp_operand(local)
        }
    }

    fn lower_if(
        &mut self,
        expr: &HirExpr,
        condition: &HirExpr,
        then_branch: &HirBlock,
        else_branch: Option<&coralc_hir::hir::HirElseBranch>,
    ) -> Operand {
        let ty = self.ty(expr);
        let result = if matches!(ty, Ty::Unit | Ty::Never) {
            None
        } else {
            Some(self.new_temp(ty, expr.span))
        };
        let condition_span = condition.span;
        let condition = self.lower_value(condition);
        let then_id = self.new_block();
        let else_id = self.new_block();
        let join = self.new_block();
        self.terminate(
            TerminatorKind::SwitchInt {
                operand: condition,
                targets: vec![(0, else_id)],
                otherwise: then_id,
            },
            condition_span,
        );
        self.current = then_id;
        self.lower_block_to(then_branch, result.map(Place::local));
        if self.blocks[self.current].terminator.is_none() {
            self.goto(join, expr.span);
        }
        self.current = else_id;
        match else_branch {
            Some(coralc_hir::hir::HirNode {
                kind: HirElseBranchKind::If(inner),
                ..
            }) => {
                let operand = self.lower_value(inner);
                if let Some(result) = &result {
                    self.emit(
                        StatementKind::Assign(Place::local(*result), Rvalue::Use(operand)),
                        inner.span,
                    );
                }
            }
            Some(coralc_hir::hir::HirNode {
                kind: HirElseBranchKind::Block(block),
                ..
            }) => self.lower_block_to(block, result.map(Place::local)),
            None => {}
        }
        if self.blocks[self.current].terminator.is_none() {
            self.goto(join, expr.span);
        }
        self.current = join;
        if let Some(result) = result {
            self.temp_operand(result)
        } else {
            self.unit_operand()
        }
    }

    /// Index of the innermost loop matching `label`, or the innermost loop when
    /// no label is written.
    fn loop_index(&self, label: &Option<coralc_ast::node::Lifetime>) -> Option<usize> {
        match label {
            None => self.loops.len().checked_sub(1),
            Some(label) => self
                .loops
                .iter()
                .rposition(|info| info.label.as_deref() == Some(label.kind.name.as_str())),
        }
    }

    fn lower_loop(
        &mut self,
        expr: &HirExpr,
        label: &Option<coralc_ast::node::Lifetime>,
        body: &HirBlock,
    ) -> Operand {
        let ty = self.ty(expr);
        let result = if matches!(ty, Ty::Unit | Ty::Never) {
            None
        } else {
            Some(self.new_temp(ty, expr.span))
        };
        let body_id = self.new_block();
        let exit = self.new_block();
        self.goto(body_id, expr.span);
        self.current = body_id;
        self.loops.push(LoopInfo {
            label: label.as_ref().map(|label| label.kind.name.clone()),
            break_target: exit,
            continue_target: body_id,
            result: result.map(Place::local),
            drop_depth: self.drop_scopes.len(),
        });
        self.lower_block_to(body, None);
        if self.blocks[self.current].terminator.is_none() {
            self.goto(body_id, expr.span);
        }
        self.loops.pop();
        self.current = exit;
        if let Some(result) = result {
            self.temp_operand(result)
        } else {
            self.unit_operand()
        }
    }

    fn lower_while(
        &mut self,
        expr: &HirExpr,
        label: &Option<coralc_ast::node::Lifetime>,
        condition: &HirExpr,
        body: &HirBlock,
    ) -> Operand {
        let header = self.new_block();
        let body_id = self.new_block();
        let exit = self.new_block();
        self.goto(header, expr.span);
        self.current = header;
        // The loop is entered before the condition is lowered, so `break`
        // and `continue` are legal inside it.
        self.loops.push(LoopInfo {
            label: label.as_ref().map(|label| label.kind.name.clone()),
            break_target: exit,
            continue_target: header,
            result: None,
            drop_depth: self.drop_scopes.len(),
        });
        let condition_span = condition.span;
        let condition = self.lower_value(condition);
        self.terminate(
            TerminatorKind::SwitchInt {
                operand: condition,
                targets: vec![(0, exit)],
                otherwise: body_id,
            },
            condition_span,
        );
        self.current = body_id;
        self.lower_block_to(body, None);
        if self.blocks[self.current].terminator.is_none() {
            self.goto(header, expr.span);
        }
        self.loops.pop();
        self.current = exit;
        self.unit_operand()
    }

    /// Lowers a closure to an environment aggregate plus an anonymous body.
    /// Capture is whole-variable (type system §6.3): `move` closures pass
    /// values (copying `Copy` types, moving the rest), others pass shared or
    /// mutable references depending on whether the body writes the variable.
    fn lower_closure(
        &mut self,
        expr: &HirExpr,
        is_move: bool,
        params: &[ClosureParam],
        body: &HirClosureBody,
    ) -> Operand {
        let (param_tys, ret_ty) = match self.ty(expr) {
            Ty::Fn { params, ret } => (
                params.into_iter().map(unit_on_error).collect(),
                unit_on_error(*ret),
            ),
            _ => (Vec::new(), Ty::Unit),
        };
        let mut uses = ClosureUses::default();
        let mut scopes = vec![BTreeSet::new()];
        for param in params {
            add_pattern_names(&param.kind.pattern, scopes.last_mut().expect("scope"));
        }
        walk_closure_body(body, &mut scopes, &mut uses, self.sources);
        let mut captures = Vec::new();
        let mut operands = Vec::new();
        for name in &uses.free {
            let Some(local) = self.lookup(name) else {
                continue;
            };
            let ty = self.locals[local].ty.clone();
            let drop_kind = self.locals[local].drop_kind;
            let written = uses.written.contains(name);
            if is_move {
                let operand = if drop_kind == DropKind::Copy {
                    Operand::Copy(Place::local(local))
                } else {
                    Operand::Move(Place::local(local))
                };
                operands.push(operand);
                captures.push(Capture {
                    name: name.clone(),
                    ty,
                    drop_kind,
                    written,
                });
            } else {
                let mutability = if written {
                    Mutability::Mutable
                } else {
                    Mutability::Shared
                };
                let ref_ty = Ty::Ref {
                    region: Region::Static,
                    mutable: written,
                    inner: Box::new(ty.clone()),
                };
                let ref_local = self.assign_temp(
                    ref_ty,
                    Rvalue::Ref(Place::local(local), mutability),
                    expr.span,
                );
                operands.push(self.temp_operand(ref_local));
                captures.push(Capture {
                    name: name.clone(),
                    ty,
                    drop_kind: DropKind::Copy,
                    written,
                });
            }
        }
        let ordinal = self.closure_ordinal;
        self.closure_ordinal = self.closure_ordinal.saturating_add(1);
        let name = format!("{}::{{closure#{ordinal}}}", self.name);
        let builder = Builder::new_closure(
            expr.id,
            &self.module,
            name,
            expr.span,
            ret_ty,
            self.typed,
            self.checked,
            self.enums,
            self.consts,
            self.sources,
            &captures,
            params,
            &param_tys,
        );
        if let Some((closure_body, deeper)) = builder.build_closure(body) {
            self.nested.push(closure_body);
            self.nested.extend(deeper);
        }
        let local = self.assign_temp(
            self.ty(expr),
            Rvalue::Aggregate(AggregateKind::Closure, operands),
            expr.span,
        );
        self.temp_operand(local)
    }

    fn lower_call(&mut self, expr: &HirExpr, callee: &HirExpr, args: &[HirExpr]) -> Operand {
        if let HirExprKind::Path(path) = &callee.kind {
            let segments = plain_segments(path);
            if let Some(intrinsic) = device_intrinsic(&segments, args) {
                return self.emit_call(expr, Callee::Intrinsic(intrinsic), &[]);
            }
            // A call whose count disagrees with the resolved signature would put
            // the operands in the wrong `1 + index` slots, so it lowers to a
            // typed Nop instead of emitting the call.
            if self
                .declared_arity(&segments, callee.id)
                .is_some_and(|declared| declared != args.len())
            {
                self.lower_operands(args);
                return self.unsupported(expr);
            }
            let callee = self.call_target(&segments, callee.id);
            if let Callee::External(name) = &callee
                && (name == "Ok" || name == "Err")
                && args.len() == 1
            {
                let operands = self.lower_operands(args);
                let ty = self.ty(expr);
                let variant = u32::from(name == "Err");
                let local = self.assign_temp(
                    ty,
                    Rvalue::Aggregate(AggregateKind::Enum(name.clone(), variant), operands),
                    expr.span,
                );
                return self.temp_operand(local);
            }
            // A one-segment path naming a live local calls the value in it, so
            // the target is a closure or function pointer, never an item.
            if callee.as_indirect().is_none()
                && matches!(callee, Callee::External(_))
                && segments.len() == 1
                && self.lookup(&segments[0]).is_some()
            {
                return self.lower_indirect_call(expr, &segments[0], args);
            }
            return self.emit_call(expr, callee, args);
        }
        let name = format!("<expr@{}>", callee.span.start);
        self.lower_indirect_call(expr, &name, args)
    }

    /// Lowers a call through a function value. The environment of a captured
    /// closure has no operand form, so the callee stays a marker the verifier
    /// reports instead of a symbol the backend can silently call.
    fn lower_indirect_call(&mut self, expr: &HirExpr, name: &str, args: &[HirExpr]) -> Operand {
        self.emit_call(expr, Callee::indirect(name), args)
    }

    /// Lowers a `match` to ordered pattern-test chains. Each arm owns an entry
    /// block; a failed test falls through to the next arm, and falling off the
    /// last arm calls `core::panic` so the decision tree is total at the MIR
    /// level. Guards re-test into the same fallthrough chain because their
    /// pattern bindings are copies, so a failed guard never moves the
    /// scrutinee. Exhaustiveness is not checked here.
    fn lower_match(
        &mut self,
        expr: &HirExpr,
        scrutinee: &HirExpr,
        arms: &[HirMatchArm],
    ) -> Operand {
        if !arms.iter().all(|arm| pattern_supported(&arm.kind.pattern)) {
            self.lower_value(scrutinee);
            return self.unsupported(expr);
        }
        let ty = self.ty(expr);
        let result = if matches!(ty, Ty::Unit | Ty::Never) {
            None
        } else {
            Some(self.new_temp(ty, expr.span))
        };
        let scrutinee_place = match self.lower_place(scrutinee) {
            Some(place) => place,
            None => {
                let operand = self.lower_value(scrutinee);
                let scrutinee_ty = self.ty(scrutinee);
                let local = self.assign_temp(scrutinee_ty, Rvalue::Use(operand), scrutinee.span);
                Place::local(local)
            }
        };
        let join = self.new_block();
        let panic_block = self.new_block();
        let entries: Vec<BlockId> = arms.iter().map(|_| self.new_block()).collect();
        match entries.first() {
            Some(&first) => self.goto(first, expr.span),
            None => self.goto(panic_block, expr.span),
        }
        for (index, arm) in arms.iter().enumerate() {
            self.current = entries[index];
            let failure = entries.get(index + 1).copied().unwrap_or(panic_block);
            let bind_block = self.new_block();
            self.lower_pattern_test(
                &scrutinee_place,
                &arm.kind.pattern,
                bind_block,
                failure,
                arm.kind.pattern.span,
            );
            self.current = bind_block;
            self.bindings.push(BTreeMap::new());
            self.drop_scopes.push(Vec::new());
            let guarded = arm.kind.guard.is_some();
            self.lower_pattern_bindings(&scrutinee_place, &arm.kind.pattern, guarded);
            if let Some(guard) = &arm.kind.guard {
                let body_block = self.new_block();
                let condition = self.lower_value(guard);
                let local = self.assign_temp(Ty::Bool, Rvalue::Use(condition), guard.span);
                self.branch_on(local, body_block, failure, guard.span);
                self.current = body_block;
            }
            let operand = self.lower_value(&arm.kind.body);
            if let Some(result) = result {
                self.emit(
                    StatementKind::Assign(Place::local(result), Rvalue::Use(operand)),
                    arm.kind.body.span,
                );
            }
            self.pop_drop_scope(arm.kind.body.span);
            if self.blocks[self.current].terminator.is_none() {
                self.goto(join, expr.span);
            }
            self.bindings.pop();
        }
        self.current = panic_block;
        let dest = self.new_temp(Ty::Unit, expr.span);
        let target = self.new_block();
        self.terminate(
            TerminatorKind::Call {
                callee: Callee::Intrinsic("core::panic".to_owned()),
                args: vec![Operand::Constant("\"non-exhaustive match\"".to_owned())],
                dest: Place::local(dest),
                target,
                unwind: None,
            },
            expr.span,
        );
        self.current = target;
        self.terminate(TerminatorKind::Unreachable, expr.span);
        self.current = join;
        if let Some(result) = result {
            self.temp_operand(result)
        } else {
            self.unit_operand()
        }
    }

    /// Lowers `for` over a bounded integer range to a counted loop. The cursor
    /// and limit are evaluated once, the header compares them, `continue`
    /// jumps to the step block and `break` to the exit. Other iterators await
    /// the iterator protocol and stay typed `Nop`s.
    fn lower_for(
        &mut self,
        expr: &HirExpr,
        label: &Option<coralc_ast::node::Lifetime>,
        pattern: &Pattern,
        iterator: &HirExpr,
        body: &HirBlock,
    ) -> Operand {
        let HirExprKind::Range {
            start: Some(start),
            end: Some(end),
            inclusive,
        } = &iterator.kind
        else {
            self.lower_value(iterator);
            return self.unsupported(expr);
        };
        if !loop_pattern_supported(pattern) {
            self.lower_value(iterator);
            return self.unsupported(expr);
        }
        let elem_ty = self.range_element_ty(iterator, start);
        if !matches!(elem_ty, Ty::Int(_) | Ty::Uint(_)) {
            self.lower_value(iterator);
            return self.unsupported(expr);
        }
        let start_operand = self.lower_value(start);
        let cursor = self.assign_temp(elem_ty.clone(), Rvalue::Use(start_operand), expr.span);
        let end_operand = self.lower_value(end);
        let limit = self.assign_temp(elem_ty, Rvalue::Use(end_operand), expr.span);
        let header = self.new_block();
        let body_id = self.new_block();
        let step = self.new_block();
        let exit = self.new_block();
        self.goto(header, expr.span);
        self.current = header;
        let comparison = if *inclusive {
            BinaryOpKind::Le
        } else {
            BinaryOpKind::Lt
        };
        let condition = self.assign_temp(
            Ty::Bool,
            Rvalue::BinaryOp(
                comparison,
                Operand::Copy(Place::local(cursor)),
                Operand::Copy(Place::local(limit)),
            ),
            iterator.span,
        );
        self.branch_on(condition, body_id, exit, iterator.span);
        self.current = body_id;
        self.bindings.push(BTreeMap::new());
        self.drop_scopes.push(Vec::new());
        self.bind_for_pattern(cursor, pattern);
        self.loops.push(LoopInfo {
            label: label.as_ref().map(|label| label.kind.name.clone()),
            break_target: exit,
            continue_target: step,
            result: None,
            drop_depth: self.drop_scopes.len() - 1,
        });
        self.lower_block_to(body, None);
        self.loops.pop();
        self.bindings.pop();
        if self.blocks[self.current].terminator.is_none() {
            self.goto(step, expr.span);
        }
        self.current = step;
        let one = Operand::Constant("1".to_owned());
        self.emit(
            StatementKind::Assign(
                Place::local(cursor),
                Rvalue::BinaryOp(BinaryOpKind::Add, Operand::Copy(Place::local(cursor)), one),
            ),
            expr.span,
        );
        self.goto(header, expr.span);
        self.current = exit;
        self.pop_drop_scope(expr.span);
        self.unit_operand()
    }

    fn range_element_ty(&self, iterator: &HirExpr, start: &HirExpr) -> Ty {
        if let Ty::External { args, .. } = self.ty(iterator) {
            for arg in args {
                if let GenericArgTy::Type(ty) = arg {
                    return ty;
                }
            }
        }
        self.ty(start)
    }

    fn bind_for_pattern(&mut self, cursor: Local, pattern: &Pattern) {
        match &pattern.kind {
            PatternKind::Ident {
                name,
                mutable,
                subpattern: None,
            } => {
                let ty = self.locals[cursor].ty.clone();
                let local = self.new_local(
                    ty,
                    Storage::Local,
                    Some(name.kind.name.clone()),
                    *mutable,
                    name.span,
                );
                self.emit(
                    StatementKind::Assign(
                        Place::local(local),
                        Rvalue::Use(Operand::Copy(Place::local(cursor))),
                    ),
                    name.span,
                );
                self.mark_initialized(&Place::local(local), name.span);
                self.bind(name.kind.name.clone(), local);
            }
            PatternKind::Paren(inner) => self.bind_for_pattern(cursor, inner),
            _ => {}
        }
    }

    /// Emits tests for one pattern against `place`; the current block always
    /// receives a terminator that reaches `success` or `failure`, possibly
    /// through intermediate blocks owned by compound patterns.
    fn lower_pattern_test(
        &mut self,
        place: &Place,
        pattern: &Pattern,
        success: BlockId,
        failure: BlockId,
        span: Span,
    ) {
        match &pattern.kind {
            PatternKind::Wildcard | PatternKind::Rest => self.goto(success, span),
            PatternKind::Ident { subpattern, .. } => match subpattern {
                Some(inner) => self.lower_pattern_test(place, inner, success, failure, span),
                None => self.goto(success, span),
            },
            PatternKind::Paren(inner) => {
                self.lower_pattern_test(place, inner, success, failure, span);
            }
            PatternKind::Literal { negative, literal } => {
                let text = literal_pattern_text(*negative, literal);
                let condition = self.assign_temp(
                    Ty::Bool,
                    Rvalue::BinaryOp(
                        BinaryOpKind::Eq,
                        Operand::Copy(place.clone()),
                        Operand::Constant(text),
                    ),
                    span,
                );
                self.branch_on(condition, success, failure, span);
            }
            PatternKind::Range {
                start,
                end,
                inclusive,
            } => {
                let midpoint = self.new_block();
                let start_text = range_bound_text(start);
                let lower = self.assign_temp(
                    Ty::Bool,
                    Rvalue::BinaryOp(
                        BinaryOpKind::Ge,
                        Operand::Copy(place.clone()),
                        Operand::Constant(start_text),
                    ),
                    span,
                );
                self.branch_on(lower, midpoint, failure, span);
                self.current = midpoint;
                let end_text = range_bound_text(end);
                let comparison = if *inclusive {
                    BinaryOpKind::Le
                } else {
                    BinaryOpKind::Lt
                };
                let upper = self.assign_temp(
                    Ty::Bool,
                    Rvalue::BinaryOp(
                        comparison,
                        Operand::Copy(place.clone()),
                        Operand::Constant(end_text),
                    ),
                    span,
                );
                self.branch_on(upper, success, failure, span);
            }
            PatternKind::Tuple { items, .. } => {
                let entries: Vec<(Projection, &Pattern)> = items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| (Projection::TupleField(index as u32), item))
                    .collect();
                self.lower_projected_tests(place, &entries, success, failure, span);
            }
            PatternKind::TupleStruct { path, items, .. } => {
                let ty = self.place_ty(place);
                let base = self.payload_place(place, &ty, path, failure, span);
                let entries: Vec<(Projection, &Pattern)> = items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| (Projection::TupleField(index as u32), item))
                    .collect();
                self.lower_projected_tests(&base, &entries, success, failure, span);
            }
            PatternKind::Struct { path, fields } => {
                let ty = self.place_ty(place);
                let base = self.payload_place(place, &ty, path, failure, span);
                let entries: Vec<(Projection, &Pattern)> = fields
                    .iter()
                    .filter_map(|field| match &field.kind.field {
                        StructPatternFieldValue::Named {
                            name,
                            pattern: Some(pattern),
                        } => Some((Projection::Field(name.kind.name.clone()), pattern.as_ref())),
                        _ => None,
                    })
                    .collect();
                self.lower_projected_tests(&base, &entries, success, failure, span);
            }
            PatternKind::Path(path) => {
                let ty = self.place_ty(place);
                match self.path_pattern_variant(&ty, path) {
                    Some(index) => self.test_discriminant(place, index, success, failure, span),
                    None => {
                        let text = path_pattern_text(path);
                        let condition = self.assign_temp(
                            Ty::Bool,
                            Rvalue::BinaryOp(
                                BinaryOpKind::Eq,
                                Operand::Copy(place.clone()),
                                Operand::Constant(text),
                            ),
                            span,
                        );
                        self.branch_on(condition, success, failure, span);
                    }
                }
            }
            PatternKind::Or { patterns, .. } => {
                if patterns.is_empty() {
                    self.goto(failure, span);
                    return;
                }
                for (index, alternative) in patterns.iter().enumerate() {
                    let next_failure = if index + 1 == patterns.len() {
                        failure
                    } else {
                        self.new_block()
                    };
                    self.lower_pattern_test(place, alternative, success, next_failure, span);
                    if index + 1 != patterns.len() {
                        self.current = next_failure;
                    }
                }
            }
            PatternKind::Slice { .. } => self.goto(success, span),
        }
    }

    fn lower_projected_tests(
        &mut self,
        base: &Place,
        entries: &[(Projection, &Pattern)],
        success: BlockId,
        failure: BlockId,
        span: Span,
    ) {
        if entries.is_empty() {
            self.goto(success, span);
            return;
        }
        for (index, (projection, pattern)) in entries.iter().enumerate() {
            let next_success = if index + 1 == entries.len() {
                success
            } else {
                self.new_block()
            };
            let mut place = base.clone();
            place.projections.push(projection.clone());
            self.lower_pattern_test(&place, pattern, next_success, failure, span);
            if index + 1 != entries.len() {
                self.current = next_success;
            }
        }
    }

    /// For enum variants covered by a struct or tuple-struct pattern: tests the
    /// discriminant and returns the payload place with a `Downcast` appended.
    /// Plain structs resolve no variant and are returned unchanged.
    fn payload_place(
        &mut self,
        place: &Place,
        ty: &Ty,
        path: &TypePath,
        failure: BlockId,
        span: Span,
    ) -> Place {
        let Some(index) = self.type_path_variant(ty, path) else {
            return place.clone();
        };
        let payload_block = self.new_block();
        self.test_discriminant(place, index, payload_block, failure, span);
        self.current = payload_block;
        let mut payload = place.clone();
        payload.projections.push(Projection::Downcast(index));
        payload
    }

    fn test_discriminant(
        &mut self,
        place: &Place,
        index: u32,
        success: BlockId,
        failure: BlockId,
        span: Span,
    ) {
        let discriminant = self.assign_temp(
            Ty::Uint(UintTy::U32),
            Rvalue::Discriminant(place.clone()),
            span,
        );
        self.terminate(
            TerminatorKind::SwitchInt {
                operand: Operand::Copy(Place::local(discriminant)),
                targets: vec![(i128::from(index), success)],
                otherwise: failure,
            },
            span,
        );
    }

    fn branch_on(&mut self, condition: Local, success: BlockId, failure: BlockId, span: Span) {
        self.terminate(
            TerminatorKind::SwitchInt {
                operand: Operand::Copy(Place::local(condition)),
                targets: vec![(0, failure)],
                otherwise: success,
            },
            span,
        );
    }

    /// Binds every name a pattern introduces. Bindings copy when the arm is
    /// guarded (a failed guard must not consume the scrutinee), every other
    /// binding moves non-`Copy` places.
    fn lower_pattern_bindings(&mut self, place: &Place, pattern: &Pattern, copy_only: bool) {
        match &pattern.kind {
            PatternKind::Ident {
                name,
                mutable,
                subpattern,
            } => {
                self.bind_at(name, *mutable, place, copy_only);
                if let Some(subpattern) = subpattern {
                    self.lower_pattern_bindings(place, subpattern, copy_only);
                }
            }
            PatternKind::Paren(inner) => self.lower_pattern_bindings(place, inner, copy_only),
            PatternKind::Tuple { items, .. } => {
                for (index, item) in items.iter().enumerate() {
                    let mut element = place.clone();
                    element
                        .projections
                        .push(Projection::TupleField(index as u32));
                    self.lower_pattern_bindings(&element, item, copy_only);
                }
            }
            PatternKind::TupleStruct { path, items, .. } => {
                let ty = self.place_ty(place);
                let base = self.downcast(place, &ty, path);
                for (index, item) in items.iter().enumerate() {
                    let mut element = base.clone();
                    element
                        .projections
                        .push(Projection::TupleField(index as u32));
                    self.lower_pattern_bindings(&element, item, copy_only);
                }
            }
            PatternKind::Struct { path, fields } => {
                let ty = self.place_ty(place);
                let base = self.downcast(place, &ty, path);
                for field in fields {
                    match &field.kind.field {
                        StructPatternFieldValue::Rest => {}
                        StructPatternFieldValue::Named { name, pattern } => {
                            let mut field_place = base.clone();
                            field_place
                                .projections
                                .push(Projection::Field(name.kind.name.clone()));
                            match pattern {
                                Some(pattern) => {
                                    self.lower_pattern_bindings(&field_place, pattern, copy_only);
                                }
                                None => self.bind_at(name, false, &field_place, copy_only),
                            }
                        }
                    }
                }
            }
            PatternKind::Or { patterns, .. } => {
                if let Some(first) = patterns.first() {
                    self.lower_pattern_bindings(place, first, copy_only);
                }
            }
            PatternKind::Literal { .. }
            | PatternKind::Wildcard
            | PatternKind::Rest
            | PatternKind::Range { .. }
            | PatternKind::Path(_)
            | PatternKind::Slice { .. } => {}
        }
    }

    fn bind_at(&mut self, name: &Ident, mutable: bool, place: &Place, copy_only: bool) {
        let ty = self.place_ty(place);
        let copyable = match &ty {
            Ty::Infer(_) => self.locals[place.local].drop_kind == DropKind::Copy,
            ty => copy_ty(ty),
        };
        let local = self.new_local(
            ty,
            Storage::Local,
            Some(name.kind.name.clone()),
            mutable,
            name.span,
        );
        let operand = if copy_only || copyable {
            Operand::Copy(place.clone())
        } else {
            Operand::Move(place.clone())
        };
        self.emit(
            StatementKind::Assign(Place::local(local), Rvalue::Use(operand)),
            name.span,
        );
        self.mark_initialized(&Place::local(local), name.span);
        self.bind(name.kind.name.clone(), local);
    }

    fn downcast(&self, place: &Place, ty: &Ty, path: &TypePath) -> Place {
        let mut place = place.clone();
        if let Some(index) = self.type_path_variant(ty, path) {
            place.projections.push(Projection::Downcast(index));
        }
        place
    }

    fn place_ty(&self, place: &Place) -> Ty {
        let mut ty = self.locals[place.local].ty.clone();
        for projection in &place.projections {
            ty = match (projection, ty) {
                (Projection::TupleField(index), Ty::Tuple(items)) => {
                    items.get(*index as usize).cloned().unwrap_or(Ty::Infer(0))
                }
                (Projection::Index(_), Ty::Array(inner, _))
                | (Projection::Index(_), Ty::Vec(inner))
                | (Projection::Index(_), Ty::Slice(inner))
                | (Projection::Deref, Ty::Ref { inner, .. }) => *inner,
                _ => Ty::Infer(0),
            };
        }
        ty
    }

    fn type_path_variant(&self, ty: &Ty, path: &TypePath) -> Option<u32> {
        let variant = type_path_name(path)?;
        self.variant_index(ty, &variant)
    }

    fn path_pattern_variant(&self, ty: &Ty, path: &PathPattern) -> Option<u32> {
        let last = path.kind.segments.last()?;
        let PathIdentKind::Ident(name) = &last.kind else {
            return None;
        };
        self.variant_index(ty, name)
    }

    fn variant_index(&self, ty: &Ty, variant: &str) -> Option<u32> {
        let Ty::Adt { def, .. } = ty else {
            return None;
        };
        let name = self.checked.def_names.get(def)?;
        let variants = self.enums.get(name)?;
        variants
            .iter()
            .position(|candidate| candidate == variant)
            .map(|index| index as u32)
    }

    fn lower_method_call(
        &mut self,
        expr: &HirExpr,
        receiver: &HirExpr,
        method: &Ident,
        args: &[HirExpr],
    ) -> Operand {
        if method.kind.name == "len"
            && let Some(place) = self.lower_place(receiver)
        {
            let dest = self.new_temp(self.ty(expr), expr.span);
            self.emit(
                StatementKind::Assign(Place::local(dest), Rvalue::Len(place)),
                expr.span,
            );
            return self.temp_operand(dest);
        }
        if method.kind.name == "is_finite" {
            // A float finiteness probe: MIR carries it as a device intrinsic
            // the backends expand to a comparison (no method table yet).
            return self.emit_call(
                expr,
                Callee::Intrinsic("f32::is_finite".to_owned()),
                std::slice::from_ref(receiver),
            );
        }
        let receiver_operand = if let Some(place) = self.lower_place(receiver) {
            Operand::Copy(place)
        } else {
            self.lower_value(receiver)
        };
        let mut operands = vec![receiver_operand];
        operands.extend(self.lower_operands(args));
        let dest_local = self.new_temp(self.ty(expr), expr.span);
        let target = self.new_block();
        self.terminate(
            TerminatorKind::Call {
                callee: Callee::Method(method.kind.name.clone()),
                args: operands,
                dest: Place::local(dest_local),
                target,
                unwind: None,
            },
            expr.span,
        );
        self.current = target;
        self.temp_operand(dest_local)
    }

    fn emit_call(&mut self, expr: &HirExpr, callee: Callee, args: &[HirExpr]) -> Operand {
        let operands = self.lower_operands(args);
        let dest_local = self.new_temp(self.ty(expr), expr.span);
        let target = self.new_block();
        self.terminate(
            TerminatorKind::Call {
                callee,
                args: operands,
                dest: Place::local(dest_local),
                target,
                unwind: None,
            },
            expr.span,
        );
        self.current = target;
        self.temp_operand(dest_local)
    }

    /// Declared parameter count of the callee this call site resolves to, when
    /// the target is a known item.
    fn declared_arity(&self, segments: &[String], callee: HirId) -> Option<usize> {
        if let Some(instantiation) = self.typed.call_instantiations.get(&callee)
            && let Some(signature) = self.checked.signatures.get(instantiation.signature)
        {
            return Some(signature.params.len());
        }
        self.resolve_function(segments).map(|(_, _, arity)| arity)
    }

    fn call_target(&self, segments: &[String], callee: HirId) -> Callee {
        let params = self.typed.proc_instantiations.get(&callee).cloned();
        if let Some(instantiation) = self.typed.call_instantiations.get(&callee)
            && let Some(signature) = self.checked.signatures.get(instantiation.signature)
        {
            return Callee::Function {
                module: signature.module.clone(),
                name: signature.name.clone(),
                type_args: instantiation.types.clone(),
                params,
            };
        }
        if let Some((module, name, _)) = self.resolve_function(segments) {
            return Callee::Function {
                module,
                name,
                type_args: Vec::new(),
                params,
            };
        }
        Callee::External(segments.join("::"))
    }
}

fn negated_tag(tag: &TagExpr) -> TagExpr {
    TagExpr::new(tag.id, tag.span, TagExprKind::Not(Box::new(tag.clone())))
}

fn pattern_binding(pattern: &Pattern) -> (Option<String>, bool) {
    match &pattern.kind {
        PatternKind::Ident { name, mutable, .. } => (Some(name.kind.name.clone()), *mutable),
        PatternKind::Wildcard => (None, false),
        PatternKind::Paren(inner) => pattern_binding(inner),
        _ => (None, false),
    }
}

fn pattern_supported(pattern: &Pattern) -> bool {
    match &pattern.kind {
        PatternKind::Literal { .. }
        | PatternKind::Wildcard
        | PatternKind::Rest
        | PatternKind::Range { .. }
        | PatternKind::Path(_) => true,
        PatternKind::Ident { subpattern, .. } => {
            subpattern.as_deref().is_none_or(pattern_supported)
        }
        PatternKind::Paren(inner) => pattern_supported(inner),
        PatternKind::Tuple { items, .. } | PatternKind::TupleStruct { items, .. } => {
            items.iter().all(pattern_supported)
        }
        PatternKind::Struct { fields, .. } => fields.iter().all(|field| match &field.kind.field {
            StructPatternFieldValue::Rest => true,
            StructPatternFieldValue::Named { pattern, .. } => {
                pattern.as_deref().is_none_or(pattern_supported)
            }
        }),
        PatternKind::Or { patterns, .. } => patterns.iter().all(pattern_supported),
        PatternKind::Slice { .. } => false,
    }
}

fn loop_pattern_supported(pattern: &Pattern) -> bool {
    match &pattern.kind {
        PatternKind::Ident { subpattern, .. } => subpattern.is_none(),
        PatternKind::Wildcard => true,
        PatternKind::Paren(inner) => loop_pattern_supported(inner),
        _ => false,
    }
}

fn literal_pattern_text(negative: bool, literal: &Literal) -> String {
    if negative {
        format!("-{}", literal.kind.text)
    } else {
        literal.kind.text.clone()
    }
}

fn range_bound_text(bound: &RangeBound) -> String {
    match &bound.kind {
        RangeBoundKind::Literal { negative, literal } => literal_pattern_text(*negative, literal),
        RangeBoundKind::Path(path) => plain_segments(path).join("::"),
    }
}

fn path_pattern_text(path: &PathPattern) -> String {
    path.kind
        .segments
        .iter()
        .map(|segment| match &segment.kind {
            PathIdentKind::Ident(name) => name.clone(),
            PathIdentKind::SelfValue => "self".to_owned(),
            PathIdentKind::SelfType => "Self".to_owned(),
            PathIdentKind::Super => "super".to_owned(),
            PathIdentKind::Crate => "crate".to_owned(),
        })
        .collect::<Vec<_>>()
        .join("::")
}

fn type_path_name(path: &TypePath) -> Option<String> {
    let segments = match &path.kind {
        TypePathKind::Plain { segments, .. } => segments,
        TypePathKind::Qualified { segments, .. } => segments,
    };
    let last = segments.last()?;
    match &last.kind.ident.kind {
        PathIdentKind::Ident(name) => Some(name.clone()),
        PathIdentKind::SelfType => Some("Self".to_owned()),
        _ => None,
    }
}

fn plain_segments(path: &ExprPath) -> Vec<String> {
    let segments = match &path.kind {
        ExprPathKind::Plain { segments, .. } => segments,
        ExprPathKind::Qualified { segments, .. } => segments,
    };
    segments
        .iter()
        .map(|segment| match &segment.kind.ident.kind {
            PathIdentKind::Ident(name) => name.clone(),
            PathIdentKind::SelfValue => "self".to_owned(),
            PathIdentKind::SelfType => "Self".to_owned(),
            PathIdentKind::Super => "super".to_owned(),
            PathIdentKind::Crate => "crate".to_owned(),
        })
        .collect()
}

/// Encodes a `thread::*` execution-model builtin call as its MIR intrinsic.
///
/// The type checker validated the argument shapes; the axis, scope and order
/// are immediates with no machine operand, so they fold into the intrinsic
/// name and the call carries no lowered arguments.
fn device_intrinsic(segments: &[String], args: &[HirExpr]) -> Option<String> {
    if matches!(
        segments.join("::").as_str(),
        "gpu::shared" | "std::gpu::shared" | "core::gpu::shared"
    ) {
        return Some("gpu::shared".to_owned());
    }
    let builtin = ThreadBuiltin::from_segments(segments)?;
    Some(match builtin {
        ThreadBuiltin::Sync => "thread::sync".to_owned(),
        ThreadBuiltin::Fence => {
            let scope = immediate_path(args.first()?)?;
            let order = immediate_path(args.get(1)?)?;
            format!("thread::fence:{scope}:{order}")
        }
        axis => {
            let index = axis_literal(args.first()?)?;
            format!("thread::{}:{index}", axis.name())
        }
    })
}

/// The validated integer literal of an axis builtin argument.
fn axis_literal(expr: &HirExpr) -> Option<u32> {
    let HirExprKind::Literal(literal) = &expr.kind else {
        return None;
    };
    literal
        .kind
        .text
        .trim_end_matches(|c: char| c.is_ascii_alphabetic())
        .parse::<u32>()
        .ok()
}

/// The final path segment of a builtin argument such as `Scope::Device`.
fn immediate_path(expr: &HirExpr) -> Option<String> {
    let HirExprKind::Path(path) = &expr.kind else {
        return None;
    };
    plain_segments(path).pop()
}

fn expr_path_name(path: &ExprPath) -> String {
    plain_segments(path)
        .last()
        .cloned()
        .unwrap_or_else(|| "?".to_owned())
}

/// The parser-level shape of one `asm!` invocation, when `name` is `asm`.
fn asm_invocation(
    name: &MacroName,
    tree: &TokenTree,
    sources: Sources<'_>,
) -> Option<AsmInvocation> {
    let MacroName::Path(path) = name else {
        return None;
    };
    if plain_segments(path).last().map(String::as_str) != Some("asm") {
        return None;
    }
    let file = sources.file_of(tree.span())?;
    inline_asm::parse_invocation(tree, file).ok()
}

/// Lowercase hex encoding; intrinsic names carry no delimiters of their own,
/// so the `asm!` template travels hex-encoded inside the name.
fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Identifier arguments of an opaque macro invocation, skipping field names,
/// path segments and named-argument labels.
/// Recognizes `print!`/`println!` invocations whose payload is a single string
/// literal, or nothing at all.
fn print_intrinsic(
    name: &MacroName,
    tree: &TokenTree,
    sources: Sources<'_>,
) -> Option<(&'static str, String)> {
    let MacroName::Path(path) = name else {
        return None;
    };
    let segments = plain_segments(path);
    let intrinsic = match segments.last().map(String::as_str) {
        Some("print") => "print::print",
        Some("println") => "print::println",
        _ => return None,
    };
    let TokenTree::Delimited {
        delimiter: Delimiter::Parenthesis,
        children,
        ..
    } = tree
    else {
        return None;
    };
    let mut tokens = children.iter();
    let Some(first) = tokens.next() else {
        return Some((intrinsic, "\"\"".to_owned()));
    };
    let TokenTree::Token(token) = first else {
        return None;
    };
    if !matches!(
        token.kind,
        TokenKind::Literal(LiteralKind::String | LiteralKind::RawString)
    ) {
        return None;
    }
    let trailing_ok = match tokens.next() {
        None => true,
        Some(TokenTree::Token(comma)) => {
            matches!(comma.kind, TokenKind::Punct(Punct::Comma)) && tokens.next().is_none()
        }
        Some(_) => false,
    };
    trailing_ok.then(|| (intrinsic, sources.text(token.span).to_owned()))
}

fn macro_local_reads(tree: &TokenTree, sources: Sources<'_>) -> Vec<String> {
    let mut tokens = Vec::new();
    flatten_tokens(tree, &mut tokens);
    let mut reads = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if !matches!(token.kind, TokenKind::Ident) {
            continue;
        }
        let after_separator = index.checked_sub(1).is_some_and(|previous| {
            matches!(
                tokens[previous].kind,
                TokenKind::Punct(Punct::Dot | Punct::ColonColon)
            )
        });
        let before_separator = tokens.get(index + 1).is_some_and(|next| {
            matches!(
                next.kind,
                TokenKind::Punct(Punct::Colon | Punct::ColonColon)
            )
        });
        if after_separator || before_separator {
            continue;
        }
        let name = sources.text(token.span);
        if !name.is_empty() {
            reads.push(name.to_owned());
        }
    }
    reads
}

fn flatten_tokens<'a>(tree: &'a TokenTree, out: &mut Vec<&'a Token>) {
    match tree {
        TokenTree::Token(token) => out.push(token),
        TokenTree::Delimited { children, .. } => {
            for child in children {
                flatten_tokens(child, out);
            }
        }
        TokenTree::Fragment(_) | TokenTree::Repetition(_) => {}
    }
}

/// Constant length of a declared `[T; N]`, folded through the shared
/// array-length evaluator; `None` when it is not a literal expression.
fn declared_array_length(base: &BaseType) -> Option<i128> {
    let BaseType::Array { length, .. } = base else {
        return None;
    };
    match eval_array_length(length) {
        Outcome::Value(value) => Some(value),
        _ => None,
    }
}

/// Folds an integer constant expression used as an array length, resolving paths
/// against the crate-level constants; `None` when the value is not constant.
fn fold_hir_const(expr: &HirExpr, consts: &ConstValues) -> Option<i128> {
    match &expr.kind {
        HirExprKind::Literal(literal) => int_literal_value(&literal.kind.text),
        HirExprKind::Paren(inner) => fold_hir_const(inner, consts),
        HirExprKind::Path(path) => consts.get(plain_segments(path).last()?.as_str()).copied(),
        HirExprKind::Unary { op, operand } => {
            let value = fold_hir_const(operand, consts)?;
            match op {
                UnaryOpKind::Neg => value.checked_neg(),
                UnaryOpKind::Not => Some(!value),
                _ => None,
            }
        }
        HirExprKind::Binary { op, left, right } => {
            let left = fold_hir_const(left, consts)?;
            let right = fold_hir_const(right, consts)?;
            match op {
                BinaryOpKind::Add => left.checked_add(right),
                BinaryOpKind::Sub => left.checked_sub(right),
                BinaryOpKind::Mul => left.checked_mul(right),
                BinaryOpKind::Div => left.checked_div(right),
                BinaryOpKind::Rem => left.checked_rem(right),
                BinaryOpKind::BitAnd => Some(left & right),
                BinaryOpKind::BitOr => Some(left | right),
                BinaryOpKind::BitXor => Some(left ^ right),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Decimal value of an integer literal with an optional integral type suffix.
fn int_literal_value(text: &str) -> Option<i128> {
    let cut = text
        .find(|ch: char| !ch.is_ascii_digit() && ch != '_')
        .unwrap_or(text.len());
    let (digits, suffix) = text.split_at(cut);
    let suffixed = matches!(
        suffix,
        "u8" | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
    );
    if !suffix.is_empty() && !suffixed {
        return None;
    }
    digits
        .chars()
        .filter(|ch| *ch != '_')
        .collect::<String>()
        .parse()
        .ok()
}

fn literal_text(expr: &HirExpr) -> String {
    match &expr.kind {
        HirExprKind::Literal(Literal { kind, .. }) => kind.text.clone(),
        _ => "?".to_owned(),
    }
}

fn literal_index(literal: &Literal) -> u32 {
    literal.kind.text.parse().unwrap_or(0)
}

fn compound_binary(op: AssignOpKind) -> BinaryOpKind {
    match op {
        AssignOpKind::Add => BinaryOpKind::Add,
        AssignOpKind::Sub => BinaryOpKind::Sub,
        AssignOpKind::Mul => BinaryOpKind::Mul,
        AssignOpKind::Div => BinaryOpKind::Div,
        AssignOpKind::Rem => BinaryOpKind::Rem,
        AssignOpKind::Pow => BinaryOpKind::Pow,
        AssignOpKind::MatMul => BinaryOpKind::MatMul,
        AssignOpKind::BitAnd => BinaryOpKind::BitAnd,
        AssignOpKind::BitOr => BinaryOpKind::BitOr,
        AssignOpKind::BitXor => BinaryOpKind::BitXor,
        AssignOpKind::Shl => BinaryOpKind::Shl,
        AssignOpKind::Shr => BinaryOpKind::Shr,
        AssignOpKind::Assign | AssignOpKind::Move => BinaryOpKind::Add,
    }
}

fn drop_kind_of(ty: &Ty) -> DropKind {
    if copy_ty(ty) {
        DropKind::Copy
    } else {
        DropKind::Drop
    }
}

fn copy_ty(ty: &Ty) -> bool {
    match ty {
        Ty::Unit
        | Ty::Never
        | Ty::Bool
        | Ty::Char
        | Ty::Int(_)
        | Ty::Uint(_)
        | Ty::Float(_)
        | Ty::Ref { .. }
        | Ty::Ptr { .. }
        | Ty::Fn { .. }
        | Ty::Infer(_)
        | Ty::Error => true,
        Ty::Array(inner, _) => copy_ty(inner),
        Ty::Tuple(items) => items.iter().all(copy_ty),
        Ty::Str | Ty::String | Ty::Vec(_) | Ty::Slice(_) | Ty::Dyn(_) | Ty::ImplTrait(_) => false,
        Ty::SelfType | Ty::Param { .. } | Ty::External { .. } | Ty::Projection { .. } => false,
        Ty::Adt { .. } => false,
    }
}

fn collect_moved_locals(rvalue: &Rvalue, out: &mut BTreeSet<Local>) {
    match rvalue {
        Rvalue::Move(place) => {
            out.insert(place.local);
        }
        Rvalue::Use(operand)
        | Rvalue::Cast(operand, _)
        | Rvalue::Repeat(operand, _)
        | Rvalue::UnaryOp(_, operand) => collect_moved_operand(operand, out),
        Rvalue::BinaryOp(_, left, right) => {
            collect_moved_operand(left, out);
            collect_moved_operand(right, out);
        }
        Rvalue::Aggregate(_, operands) | Rvalue::TensorOp(_, operands) => {
            for operand in operands {
                collect_moved_operand(operand, out);
            }
        }
        Rvalue::Ref(..)
        | Rvalue::Copy(_)
        | Rvalue::Len(_)
        | Rvalue::Discriminant(_)
        | Rvalue::DropFlag(_) => {}
    }
}

fn collect_moved_operand(operand: &Operand, out: &mut BTreeSet<Local>) {
    if let Operand::Move(place) = operand {
        out.insert(place.local);
    }
}

/// Closure signatures can carry opaque error types when a closure is passed to
/// a foreign combinator (for example `map`); the skeleton body treats those as
/// unit because their real types only matter once calls are resolved.
fn unit_on_error(ty: Ty) -> Ty {
    if matches!(ty, Ty::Error) {
        Ty::Unit
    } else {
        ty
    }
}

/// Free variables and written names of a closure body, used to build the
/// closure environment under whole-variable capture.
#[derive(Default)]
struct ClosureUses {
    free: BTreeSet<String>,
    written: BTreeSet<String>,
}

fn add_pattern_names(pattern: &Pattern, scope: &mut BTreeSet<String>) {
    match &pattern.kind {
        PatternKind::Ident {
            name, subpattern, ..
        } => {
            scope.insert(name.kind.name.clone());
            if let Some(subpattern) = subpattern {
                add_pattern_names(subpattern, scope);
            }
        }
        PatternKind::Paren(inner) => add_pattern_names(inner, scope),
        PatternKind::Tuple { items, .. }
        | PatternKind::TupleStruct { items, .. }
        | PatternKind::Slice { items, .. } => {
            for item in items {
                add_pattern_names(item, scope);
            }
        }
        PatternKind::Struct { fields, .. } => {
            for field in fields {
                match &field.kind.field {
                    StructPatternFieldValue::Named { name, pattern } => match pattern {
                        Some(pattern) => add_pattern_names(pattern, scope),
                        None => {
                            scope.insert(name.kind.name.clone());
                        }
                    },
                    StructPatternFieldValue::Rest => {}
                }
            }
        }
        PatternKind::Or { patterns, .. } => {
            for pattern in patterns {
                add_pattern_names(pattern, scope);
            }
        }
        PatternKind::Literal { .. }
        | PatternKind::Wildcard
        | PatternKind::Rest
        | PatternKind::Range { .. }
        | PatternKind::Path(_) => {}
    }
}

fn is_bound(scopes: &[BTreeSet<String>], name: &str) -> bool {
    scopes.iter().rev().any(|scope| scope.contains(name))
}

fn note_read(name: &str, scopes: &[BTreeSet<String>], uses: &mut ClosureUses) {
    if !name.is_empty() && !is_bound(scopes, name) {
        uses.free.insert(name.to_owned());
    }
}

fn note_write(name: &str, scopes: &[BTreeSet<String>], uses: &mut ClosureUses) {
    if !name.is_empty() && !is_bound(scopes, name) {
        uses.free.insert(name.to_owned());
        uses.written.insert(name.to_owned());
    }
}

fn note_path_read(path: &ExprPath, scopes: &[BTreeSet<String>], uses: &mut ClosureUses) {
    let segments = plain_segments(path);
    if let [name] = segments.as_slice() {
        note_read(name, scopes, uses);
    }
}

fn expr_root_name(expr: &HirExpr) -> Option<String> {
    match &expr.kind {
        HirExprKind::Path(path) => {
            let segments = plain_segments(path);
            match segments.as_slice() {
                [name] => Some(name.clone()),
                _ => None,
            }
        }
        HirExprKind::Paren(inner)
        | HirExprKind::Field { base: inner, .. }
        | HirExprKind::TupleField { base: inner, .. }
        | HirExprKind::Index { base: inner, .. }
        | HirExprKind::Unary {
            op: UnaryOpKind::Deref,
            operand: inner,
        } => expr_root_name(inner),
        _ => None,
    }
}

fn walk_closure_body(
    body: &HirClosureBody,
    scopes: &mut Vec<BTreeSet<String>>,
    uses: &mut ClosureUses,
    sources: Sources<'_>,
) {
    match body {
        HirClosureBody::Expr(expr) => walk_expr(expr, scopes, uses, sources),
        HirClosureBody::Block { block, .. } => walk_block(block, scopes, uses, sources),
    }
}

fn walk_block(
    block: &HirBlock,
    scopes: &mut Vec<BTreeSet<String>>,
    uses: &mut ClosureUses,
    sources: Sources<'_>,
) {
    scopes.push(BTreeSet::new());
    for statement in &block.kind.statements {
        walk_stmt(statement, scopes, uses, sources);
    }
    if let Some(tail) = &block.kind.tail {
        walk_expr(tail, scopes, uses, sources);
    }
    scopes.pop();
}

fn walk_stmt(
    statement: &HirStmt,
    scopes: &mut Vec<BTreeSet<String>>,
    uses: &mut ClosureUses,
    sources: Sources<'_>,
) {
    match &statement.kind {
        HirStmtKind::Empty | HirStmtKind::InnerAttribute(_) | HirStmtKind::Item(_) => {}
        HirStmtKind::Let { pattern, init, .. } => {
            walk_expr(&init.value, scopes, uses, sources);
            add_pattern_names(pattern, scopes.last_mut().expect("scope"));
        }
        HirStmtKind::CompileAssert(expr) => walk_expr(expr, scopes, uses, sources),
        HirStmtKind::Trust { place, .. } => walk_hir_place(place, scopes, uses, sources),
        HirStmtKind::Expr { expr, .. } => walk_expr(expr, scopes, uses, sources),
    }
}

fn walk_hir_place(
    place: &HirPlace,
    scopes: &mut Vec<BTreeSet<String>>,
    uses: &mut ClosureUses,
    sources: Sources<'_>,
) {
    match &place.kind {
        HirPlaceKind::Path(path) => note_path_read(path, scopes, uses),
        HirPlaceKind::Field { base, .. } => walk_hir_place(base, scopes, uses, sources),
        HirPlaceKind::Index { base, index } => {
            walk_hir_place(base, scopes, uses, sources);
            walk_expr(index, scopes, uses, sources);
        }
        HirPlaceKind::Deref(inner) => walk_hir_place(inner, scopes, uses, sources),
    }
}

fn walk_expr(
    expr: &HirExpr,
    scopes: &mut Vec<BTreeSet<String>>,
    uses: &mut ClosureUses,
    sources: Sources<'_>,
) {
    match &expr.kind {
        HirExprKind::Literal(_) => {}
        HirExprKind::Path(path) => note_path_read(path, scopes, uses),
        HirExprKind::Struct { fields, .. } => {
            for field in fields {
                match &field.kind.field {
                    HirStructExprFieldValue::Shorthand(name) => {
                        note_read(&name.kind.name, scopes, uses);
                    }
                    HirStructExprFieldValue::Explicit { value, .. } => {
                        walk_expr(value, scopes, uses, sources);
                    }
                }
            }
        }
        HirExprKind::Paren(inner) => walk_expr(inner, scopes, uses, sources),
        HirExprKind::Tuple { items, .. } | HirExprKind::Array { items, .. } => {
            for item in items {
                walk_expr(item, scopes, uses, sources);
            }
        }
        HirExprKind::Repeat { value, count } => {
            walk_expr(value, scopes, uses, sources);
            walk_expr(count, scopes, uses, sources);
        }
        HirExprKind::Block(block) | HirExprKind::Unsafe(block) | HirExprKind::TryBlock(block) => {
            walk_block(block, scopes, uses, sources);
        }
        HirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            walk_expr(condition, scopes, uses, sources);
            walk_block(then_branch, scopes, uses, sources);
            if let Some(else_branch) = else_branch {
                match &else_branch.kind {
                    HirElseBranchKind::If(expr) => walk_expr(expr, scopes, uses, sources),
                    HirElseBranchKind::Block(block) => walk_block(block, scopes, uses, sources),
                }
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            walk_expr(scrutinee, scopes, uses, sources);
            for arm in arms {
                scopes.push(BTreeSet::new());
                add_pattern_names(&arm.kind.pattern, scopes.last_mut().expect("scope"));
                if let Some(guard) = &arm.kind.guard {
                    walk_expr(guard, scopes, uses, sources);
                }
                walk_expr(&arm.kind.body, scopes, uses, sources);
                scopes.pop();
            }
        }
        HirExprKind::Loop { body, .. } => walk_block(body, scopes, uses, sources),
        HirExprKind::While {
            condition, body, ..
        } => {
            walk_expr(condition, scopes, uses, sources);
            walk_block(body, scopes, uses, sources);
        }
        HirExprKind::For {
            pattern,
            iterator,
            body,
            ..
        } => {
            walk_expr(iterator, scopes, uses, sources);
            scopes.push(BTreeSet::new());
            add_pattern_names(pattern, scopes.last_mut().expect("scope"));
            walk_block(body, scopes, uses, sources);
            scopes.pop();
        }
        HirExprKind::Closure { params, body, .. } => {
            scopes.push(BTreeSet::new());
            for param in params {
                add_pattern_names(&param.kind.pattern, scopes.last_mut().expect("scope"));
            }
            walk_closure_body(body, scopes, uses, sources);
            scopes.pop();
        }
        HirExprKind::Launch {
            grid, block, args, ..
        } => {
            walk_expr(grid, scopes, uses, sources);
            walk_expr(block, scopes, uses, sources);
            for arg in args {
                walk_expr(arg, scopes, uses, sources);
            }
        }
        HirExprKind::MacroCall { tree, .. } => {
            for name in macro_local_reads(tree, sources) {
                note_read(&name, scopes, uses);
            }
        }
        HirExprKind::Return(value) => {
            if let Some(value) = value {
                walk_expr(value, scopes, uses, sources);
            }
        }
        HirExprKind::Break { value, .. } => {
            if let Some(value) = value {
                walk_expr(value, scopes, uses, sources);
            }
        }
        HirExprKind::Continue { .. } => {}
        HirExprKind::Unary { op, operand } => {
            walk_expr(operand, scopes, uses, sources);
            if matches!(op, UnaryOpKind::Ref { mutable: true })
                && let Some(name) = expr_root_name(operand)
            {
                note_write(&name, scopes, uses);
            }
        }
        HirExprKind::Binary { left, right, .. } => {
            walk_expr(left, scopes, uses, sources);
            walk_expr(right, scopes, uses, sources);
        }
        HirExprKind::Cast { expr: inner, .. } => walk_expr(inner, scopes, uses, sources),
        HirExprKind::Assign { left, right, .. } => {
            walk_expr(right, scopes, uses, sources);
            walk_expr(left, scopes, uses, sources);
            if let Some(name) = expr_root_name(left) {
                note_write(&name, scopes, uses);
            }
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(start) = start {
                walk_expr(start, scopes, uses, sources);
            }
            if let Some(end) = end {
                walk_expr(end, scopes, uses, sources);
            }
        }
        HirExprKind::Field { base, .. } | HirExprKind::TupleField { base, .. } => {
            walk_expr(base, scopes, uses, sources);
        }
        HirExprKind::Index { base, index } => {
            walk_expr(base, scopes, uses, sources);
            walk_expr(index, scopes, uses, sources);
        }
        HirExprKind::Call { callee, args } => {
            walk_expr(callee, scopes, uses, sources);
            for arg in args {
                walk_expr(arg, scopes, uses, sources);
            }
        }
        HirExprKind::MethodCall { receiver, args, .. } => {
            walk_expr(receiver, scopes, uses, sources);
            for arg in args {
                walk_expr(arg, scopes, uses, sources);
            }
        }
        HirExprKind::Await { base } | HirExprKind::Propagate { base } => {
            walk_expr(base, scopes, uses, sources);
        }
        HirExprKind::TagCheck { expr: inner, .. } => walk_expr(inner, scopes, uses, sources),
    }
}
