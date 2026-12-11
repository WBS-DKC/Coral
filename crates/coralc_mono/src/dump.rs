//! Deterministic MonoMIR dump for debugging and golden tests.
//!
//! The format is intentionally unstable; one instance header precedes the
//! body rendered by the MIR dumper, and codegen units follow the bodies.

use std::collections::BTreeMap;

use coralc_mir::opt::EffectSummary;
use coralc_typeck::{ConstArgTy, GenericArgTy, LocalDefId, Ty};

use crate::MonoOutput;

/// Renders every instance and the codegen unit partition.
#[must_use]
pub fn dump(output: &MonoOutput, def_names: &BTreeMap<LocalDefId, String>) -> String {
    let mut out = String::new();
    for instance in &output.instances {
        out.push_str(&format!(
            "instance {} | effects {}\n",
            instance.symbol,
            render_effects(instance.effects)
        ));
        out.push_str(&coralc_mir::dump_body(&instance.body, def_names));
        out.push('\n');
    }
    out.push_str("units:\n");
    for unit in &output.units {
        let symbols: Vec<&str> = unit
            .instances
            .iter()
            .map(|index| output.instances[*index].symbol.as_str())
            .collect();
        out.push_str(&format!("  {}: [{}]\n", unit.name, symbols.join(", ")));
    }
    out
}

fn render_effects(effects: EffectSummary) -> String {
    let mut parts = Vec::new();
    if effects.reads {
        parts.push("read");
    }
    if effects.writes {
        parts.push("write");
    }
    if effects.may_panic {
        parts.push("panic");
    }
    if effects.calls {
        parts.push("call");
    }
    if parts.is_empty() {
        "none".to_owned()
    } else {
        parts.join(",")
    }
}

pub(crate) fn render_ty(ty: &Ty, def_names: &BTreeMap<LocalDefId, String>) -> String {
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
        Ty::Array(inner, length) => format!("[{}; {length:?}]", render_ty(inner, def_names)),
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
        Ty::Fn { params, ret } => {
            let parts: Vec<String> = params
                .iter()
                .map(|param| render_ty(param, def_names))
                .collect();
            format!("fn({}) -> {}", parts.join(", "), render_ty(ret, def_names))
        }
        Ty::Dyn(_) => "dyn Trait".to_owned(),
        Ty::ImplTrait(_) => "impl Trait".to_owned(),
        Ty::Param { name, .. } => name.clone(),
        Ty::SelfType => "Self".to_owned(),
        Ty::Adt { def, args } => {
            let name = def_names
                .get(def)
                .cloned()
                .unwrap_or_else(|| format!("adt#{}", def.get()));
            render_args(&name, args, def_names)
        }
        Ty::External { path, args } => render_args(&path.join("::"), args, def_names),
        Ty::Projection { assoc, .. } => assoc.clone(),
        Ty::Infer(_) => "?".to_owned(),
        Ty::Error => "!err".to_owned(),
    }
}

/// Renders `name<arg, ...>`, skipping lifetimes because MonoMIR erases them.
fn render_args(
    name: &str,
    args: &[GenericArgTy],
    def_names: &BTreeMap<LocalDefId, String>,
) -> String {
    let parts: Vec<String> = args
        .iter()
        .filter_map(|arg| match arg {
            GenericArgTy::Type(ty) => Some(render_ty(ty, def_names)),
            GenericArgTy::Region(_) => None,
            GenericArgTy::Const(constant) => Some(render_const(constant)),
            GenericArgTy::Assoc { name, ty } => {
                Some(format!("{name} = {}", render_ty(ty, def_names)))
            }
        })
        .collect();
    if parts.is_empty() {
        name.to_owned()
    } else {
        format!("{name}<{}>", parts.join(", "))
    }
}

fn render_const(constant: &ConstArgTy) -> String {
    match constant {
        ConstArgTy::Literal(text) => text.clone(),
        ConstArgTy::Param { name, .. } => name.clone(),
        ConstArgTy::Path(path) => path.join("::"),
        other => format!("{other:?}"),
    }
}
