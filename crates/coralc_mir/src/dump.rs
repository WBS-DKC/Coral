//! Deterministic textual MIR dump for debugging and golden tests.
//!
//! The format is intentionally unstable and mirrors the data model one
//! statement or terminator per line.

use std::collections::BTreeMap;

use coralc_typeck::{LocalDefId, Ty};

use crate::model::{
    AggregateKind, BasicBlock, Body, Callee, LocalDecl, Mutability, Operand, Place, Projection,
    Rvalue, Statement, StatementKind, Storage, TensorOpKind, Terminator, TerminatorKind,
};

/// Renders every body in order.
#[must_use]
pub fn dump(bodies: &[Body], def_names: &BTreeMap<LocalDefId, String>) -> String {
    let mut out = String::new();
    for body in bodies {
        render_body(&mut out, body, def_names);
        out.push('\n');
    }
    out
}

/// Renders a single body.
#[must_use]
pub fn dump_body(body: &Body, def_names: &BTreeMap<LocalDefId, String>) -> String {
    let mut out = String::new();
    render_body(&mut out, body, def_names);
    out
}

fn render_body(out: &mut String, body: &Body, def_names: &BTreeMap<LocalDefId, String>) {
    let ret = render_ty(&body.locals[body.return_local].ty, def_names);
    let keyword = if body.is_async { "async fn" } else { "fn" };
    out.push_str(&format!("{keyword} {} -> {ret}\n", body.name));
    out.push_str("  locals:\n");
    for (index, local) in body.locals.iter().enumerate() {
        out.push_str(&format!("    _{index}: {}", render_local(local, def_names)));
        out.push('\n');
    }
    for (index, block) in body.blocks.iter().enumerate() {
        render_block(out, index, block, def_names);
    }
}

fn render_local(local: &LocalDecl, def_names: &BTreeMap<LocalDefId, String>) -> String {
    let ty = render_ty(&local.ty, def_names);
    let mut text = ty;
    if let Some(name) = &local.name {
        text.push(' ');
        text.push_str(name);
    }
    if local.mutable {
        text.push_str(" mut");
    }
    let storage = match local.storage {
        Storage::Param => " param",
        Storage::Local => " local",
        Storage::Temp => " temp",
        Storage::Return => " return",
    };
    text.push_str(storage);
    text
}

fn render_block(
    out: &mut String,
    index: usize,
    block: &BasicBlock,
    def_names: &BTreeMap<LocalDefId, String>,
) {
    out.push_str(&format!("  bb{index}:\n"));
    for statement in &block.statements {
        out.push_str("    ");
        out.push_str(&render_statement(statement, def_names));
        out.push('\n');
    }
    out.push_str("    ");
    match &block.terminator {
        Some(terminator) => out.push_str(&render_terminator(terminator, def_names)),
        None => out.push_str("(unterminated)"),
    }
    out.push('\n');
}

fn render_statement(statement: &Statement, def_names: &BTreeMap<LocalDefId, String>) -> String {
    match &statement.kind {
        StatementKind::StorageLive(local) => format!("storage_live(_{local})"),
        StatementKind::StorageDead(local) => format!("storage_dead(_{local})"),
        StatementKind::Assign(place, rvalue) => {
            format!(
                "{} = {}",
                render_place(place, def_names),
                render_rvalue(rvalue, def_names)
            )
        }
        StatementKind::SetDropFlag(flag, value) => format!("set_drop_flag {flag} = {value}"),
        StatementKind::Await(state) => format!("await #{state}"),
        StatementKind::TagCheck { place, tag } => {
            format!(
                "tagcheck {} # {}",
                render_place(place, def_names),
                render_tag_expr(tag)
            )
        }
        StatementKind::Trust { place, tag } => {
            format!(
                "trust {} : {}",
                render_place(place, def_names),
                render_tag_expr(tag)
            )
        }
        StatementKind::Nop => "nop".to_owned(),
    }
}

/// Renders a tag expression in source-like notation.
#[must_use]
pub fn render_tag_expr(expr: &coralc_ast::tags::TagExpr) -> String {
    use coralc_ast::tags::TagExprKind;
    match &expr.kind {
        TagExprKind::Atom(name) => name.kind.name.clone(),
        TagExprKind::Not(inner) => format!("!{}", render_tag_expr(inner)),
        TagExprKind::Diff(left, right) => {
            format!("({} - {})", render_tag_expr(left), render_tag_expr(right))
        }
        TagExprKind::And(left, right) => {
            format!("({} & {})", render_tag_expr(left), render_tag_expr(right))
        }
        TagExprKind::Or(left, right) => {
            format!("({} | {})", render_tag_expr(left), render_tag_expr(right))
        }
        TagExprKind::Paren(inner) => format!("({})", render_tag_expr(inner)),
    }
}

fn render_rvalue(rvalue: &Rvalue, def_names: &BTreeMap<LocalDefId, String>) -> String {
    match rvalue {
        Rvalue::Use(operand) => format!("use {}", render_operand(operand, def_names)),
        Rvalue::Ref(place, mutability) => {
            let keyword = match mutability {
                Mutability::Shared => "shared",
                Mutability::Mutable => "mut",
            };
            format!("ref {keyword} {}", render_place(place, def_names))
        }
        Rvalue::Copy(place) => format!("copy {}", render_place(place, def_names)),
        Rvalue::Move(place) => format!("move {}", render_place(place, def_names)),
        Rvalue::BinaryOp(op, left, right) => format!(
            "binary {op:?}({}, {})",
            render_operand(left, def_names),
            render_operand(right, def_names)
        ),
        Rvalue::UnaryOp(op, operand) => {
            format!("unary {op:?}({})", render_operand(operand, def_names))
        }
        Rvalue::Aggregate(kind, operands) => {
            let kind = match kind {
                AggregateKind::Tuple => "tuple".to_owned(),
                AggregateKind::Array => "array".to_owned(),
                AggregateKind::Struct(name) => format!("struct {name}"),
                AggregateKind::Enum(name, variant) => format!("enum {name}#{variant}"),
                AggregateKind::Closure => "closure".to_owned(),
            };
            let items: Vec<String> = operands
                .iter()
                .map(|operand| render_operand(operand, def_names))
                .collect();
            format!("aggregate {kind} [{}]", items.join(", "))
        }
        Rvalue::Cast(operand, ty) => format!(
            "cast {} as {}",
            render_operand(operand, def_names),
            render_ty(ty, def_names)
        ),
        Rvalue::Len(place) => format!("len {}", render_place(place, def_names)),
        Rvalue::Discriminant(place) => format!("discriminant {}", render_place(place, def_names)),
        Rvalue::DropFlag(flag) => format!("drop_flag #{flag}"),
        Rvalue::Repeat(operand, count) => {
            format!("repeat {} x {count}", render_operand(operand, def_names))
        }
        Rvalue::TensorOp(kind, operands) => {
            let kind = match kind {
                TensorOpKind::MatMul => "matmul",
            };
            let items: Vec<String> = operands
                .iter()
                .map(|operand| render_operand(operand, def_names))
                .collect();
            format!("tensor {kind} [{}]", items.join(", "))
        }
    }
}

fn render_terminator(terminator: &Terminator, def_names: &BTreeMap<LocalDefId, String>) -> String {
    match &terminator.kind {
        TerminatorKind::Goto(target) => format!("goto bb{target}"),
        TerminatorKind::SwitchInt {
            operand,
            targets,
            otherwise,
        } => {
            let pairs: Vec<String> = targets
                .iter()
                .map(|(value, target)| format!("{value}: bb{target}"))
                .collect();
            format!(
                "switchInt {} -> [{} otherwise: bb{otherwise}]",
                render_operand(operand, def_names),
                pairs.join(", ")
            )
        }
        TerminatorKind::Call {
            callee,
            args,
            dest,
            target,
            unwind,
        } => {
            let args: Vec<String> = args
                .iter()
                .map(|arg| render_operand(arg, def_names))
                .collect();
            let unwind = unwind.map_or_else(String::new, |block| format!(" unwind bb{block}"));
            format!(
                "call {}({}) -> {} bb{target}{unwind}",
                render_callee(callee, def_names),
                args.join(", "),
                render_place(dest, def_names)
            )
        }
        TerminatorKind::Drop { place, target } => {
            format!("drop {} -> bb{target}", render_place(place, def_names))
        }
        TerminatorKind::Return => "return".to_owned(),
        TerminatorKind::Unreachable => "unreachable".to_owned(),
    }
}

fn render_callee(callee: &Callee, def_names: &BTreeMap<LocalDefId, String>) -> String {
    match callee {
        Callee::Function {
            module,
            name,
            type_args,
            ..
        } => {
            let mut text = if module.is_empty() {
                format!("fn {name}")
            } else {
                format!("fn {}::{name}", module.join("::"))
            };
            if !type_args.is_empty() {
                let rendered: Vec<String> = type_args
                    .iter()
                    .map(|ty| render_ty(ty, def_names))
                    .collect();
                text.push_str(&format!("::<{}>", rendered.join(", ")));
            }
            text
        }
        Callee::External(path) => format!("extern {path}"),
        Callee::Method(name) => format!("method {name}"),
        Callee::Intrinsic(name) => format!("intrinsic {name}"),
    }
}

fn render_operand(operand: &Operand, def_names: &BTreeMap<LocalDefId, String>) -> String {
    match operand {
        Operand::Copy(place) => format!("copy {}", render_place(place, def_names)),
        Operand::Move(place) => format!("move {}", render_place(place, def_names)),
        Operand::Constant(text) => format!("const {text}"),
        Operand::FnRef(path) => format!("fnref {path}"),
    }
}

fn render_place(place: &Place, def_names: &BTreeMap<LocalDefId, String>) -> String {
    let mut text = format!("_{}", place.local);
    for projection in &place.projections {
        match projection {
            Projection::Field(name) => {
                text.push('.');
                text.push_str(name);
            }
            Projection::TupleField(index) => {
                text.push('.');
                text.push_str(&index.to_string());
            }
            Projection::Index(operand) => {
                text.push('[');
                text.push_str(&render_operand(operand, def_names));
                text.push(']');
            }
            Projection::Deref => {
                text.push_str(".*");
            }
            Projection::Downcast(variant) => {
                text.push_str(&format!(" as #{variant}"));
            }
        }
    }
    text
}

fn render_ty(ty: &Ty, def_names: &BTreeMap<LocalDefId, String>) -> String {
    match ty {
        Ty::Unit => "()".to_owned(),
        Ty::Never => "!".to_owned(),
        Ty::Bool => "bool".to_owned(),
        Ty::Char => "char".to_owned(),
        Ty::Int(int) => format!("{int:?}").to_lowercase(),
        Ty::Uint(uint) => format!("{uint:?}").to_lowercase(),
        Ty::Float(float) => format!("{float:?}").to_lowercase(),
        Ty::Str => "str".to_owned(),
        Ty::String => "String".to_owned(),
        Ty::Vec(inner) => format!("Vec<{}>", render_ty(inner, def_names)),
        Ty::Slice(inner) => format!("[{}]", render_ty(inner, def_names)),
        Ty::Array(inner, _) => format!("[{}; _]", render_ty(inner, def_names)),
        Ty::Tuple(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|item| render_ty(item, def_names))
                .collect();
            format!("({})", parts.join(", "))
        }
        Ty::Ref { mutable, inner, .. } => format!(
            "&{}{}",
            if *mutable { "mut " } else { "" },
            render_ty(inner, def_names)
        ),
        Ty::Ptr { mutable, inner } => format!(
            "*{} {}",
            if *mutable { "mut" } else { "const" },
            render_ty(inner, def_names)
        ),
        Ty::Fn { .. } => "fn(..)".to_owned(),
        Ty::Dyn(_) => "dyn Trait".to_owned(),
        Ty::ImplTrait(_) => "impl Trait".to_owned(),
        Ty::Param { name, .. } => name.clone(),
        Ty::SelfType => "Self".to_owned(),
        Ty::Adt { def, .. } => def_names
            .get(def)
            .cloned()
            .unwrap_or_else(|| format!("adt#{}", def.get())),
        Ty::External { path, .. } => path.join("::"),
        Ty::Projection { assoc, .. } => assoc.clone(),
        Ty::Infer(_) => "?".to_owned(),
        Ty::Error => "!err".to_owned(),
    }
}
