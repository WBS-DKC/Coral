//! End-to-end tests for monomorphization and codegen-unit partitioning.

use coralc_diag::{DiagnosticArg, Severity, messages};
use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::{expand, hir};
use coralc_lexer::lex;
use coralc_span::SourceMap;
use coralc_typeck::{CheckOutput, GenericArgTy, IntTy, Region, Ty, check_crate};

struct Compiled {
    mono: coralc_mono::MonoOutput,
    checked: CheckOutput,
    bodies: Vec<coralc_mir::Body>,
}

/// Runs the front end, MIR construction and monomorphization.
fn compile(text: &str) -> Option<Compiled> {
    let mut map = SourceMap::new();
    let id = map.add_file("mono-test.coral", text);
    let source = map.file(id)?;
    let lexed = lex(source);
    if !lexed.diagnostics.is_empty() {
        return None;
    }
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    if parsed.has_errors() {
        return None;
    }
    let cfg_set = CfgSet::new();
    let file_cfg = cfg::cfg_for_file(&cfg_set, &parsed.file, source).ok()?;
    let expanded = expand::expand(&parsed.file, &file_cfg, source);
    if !expanded.diagnostics.is_empty() {
        return None;
    }
    let lowered = hir::lower(&expanded.file, &file_cfg, source);
    if !lowered.diagnostics.is_empty() {
        return None;
    }
    let checked = check_crate(&lowered.krate, source);
    if checked
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        return None;
    }
    let bodies = coralc_mir::build(&lowered.krate, &checked, source);
    let mono = coralc_mono::monomorphize(&bodies, &checked);
    Some(Compiled {
        mono,
        checked,
        bodies,
    })
}

fn ty_mentions_param(ty: &Ty) -> bool {
    match ty {
        Ty::Param { .. } => true,
        Ty::Vec(inner) | Ty::Slice(inner) | Ty::Array(inner, _) => ty_mentions_param(inner),
        Ty::Tuple(items) => items.iter().any(ty_mentions_param),
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => ty_mentions_param(inner),
        Ty::Fn { params, ret } => params.iter().any(ty_mentions_param) || ty_mentions_param(ret),
        Ty::Adt { args, .. } | Ty::External { args, .. } => args.iter().any(|arg| match arg {
            GenericArgTy::Type(ty) => ty_mentions_param(ty),
            GenericArgTy::Assoc { ty, .. } => ty_mentions_param(ty),
            GenericArgTy::Region(_) | GenericArgTy::Const(_) => false,
        }),
        Ty::Projection { self_ty, .. } => ty_mentions_param(self_ty),
        Ty::Unit
        | Ty::Never
        | Ty::Bool
        | Ty::Char
        | Ty::Int(_)
        | Ty::Uint(_)
        | Ty::Float(_)
        | Ty::Str
        | Ty::String
        | Ty::Dyn(_)
        | Ty::ImplTrait(_)
        | Ty::SelfType
        | Ty::Infer(_)
        | Ty::Error => false,
    }
}

fn ref_regions(ty: &Ty, out: &mut Vec<Region>) {
    match ty {
        Ty::Ref { region, inner, .. } => {
            out.push(region.clone());
            ref_regions(inner, out);
        }
        Ty::Vec(inner) | Ty::Slice(inner) | Ty::Array(inner, _) => ref_regions(inner, out),
        Ty::Tuple(items) => {
            for item in items {
                ref_regions(item, out);
            }
        }
        Ty::Ptr { inner, .. } => ref_regions(inner, out),
        Ty::Fn { params, ret } => {
            for param in params {
                ref_regions(param, out);
            }
            ref_regions(ret, out);
        }
        Ty::Adt { args, .. } | Ty::External { args, .. } => {
            for arg in args {
                match arg {
                    GenericArgTy::Type(ty) => ref_regions(ty, out),
                    GenericArgTy::Assoc { ty, .. } => ref_regions(ty, out),
                    GenericArgTy::Region(_) | GenericArgTy::Const(_) => {}
                }
            }
        }
        Ty::Projection { self_ty, .. } => ref_regions(self_ty, out),
        Ty::Unit
        | Ty::Never
        | Ty::Bool
        | Ty::Char
        | Ty::Int(_)
        | Ty::Uint(_)
        | Ty::Float(_)
        | Ty::Str
        | Ty::String
        | Ty::Dyn(_)
        | Ty::ImplTrait(_)
        | Ty::Param { .. }
        | Ty::SelfType
        | Ty::Infer(_)
        | Ty::Error => {}
    }
}

const DEDUPE: &str = r#"
fn identity<T>(x: T) -> T {
    x
}

fn main() -> i32 {
    let a = identity(1i32);
    let b = identity(2i32);
    let c = identity(3.5);
    a
}
"#;

#[test]
fn instances_dedupe_and_substitute_type_arguments() {
    let compiled = compile(DEDUPE).expect("source compiles");
    let mono = &compiled.mono;
    assert!(mono.diagnostics.is_empty(), "{:?}", mono.diagnostics);

    let mut symbols: Vec<&str> = mono.instances.iter().map(|i| i.symbol.as_str()).collect();
    symbols.sort_unstable();
    assert_eq!(
        symbols,
        vec!["identity::<f64>", "identity::<i32>", "main"],
        "distinct calls of identity must share instances"
    );

    let int_instance = mono
        .instances
        .iter()
        .find(|instance| instance.symbol == "identity::<i32>")
        .expect("i32 instance");
    assert_eq!(int_instance.body.locals[0].ty, Ty::Int(IntTy::I32));
    assert_eq!(int_instance.body.locals[1].ty, Ty::Int(IntTy::I32));

    for instance in &mono.instances {
        for local in &instance.body.locals {
            assert!(
                !ty_mentions_param(&local.ty),
                "{}: unresolved type parameter in {:?}",
                instance.symbol,
                local.ty
            );
        }
        let errors = coralc_mir::verify(&instance.body);
        assert!(
            errors.is_empty(),
            "{}: instance body failed verification: {errors:?}",
            instance.symbol
        );
    }

    assert_eq!(mono.units.len(), 1, "all instances live in the crate unit");
    assert_eq!(mono.units[0].name, "crate");
    assert_eq!(mono.units[0].instances.len(), mono.instances.len());
}

const LIFETIMES: &str = r#"
fn first<'a, T>(x: &'a T) -> &'a T {
    x
}

fn main() -> i32 {
    let value = 7;
    let r = first(&value);
    *r
}
"#;

#[test]
fn lifetime_arguments_are_erased_from_instances() {
    let compiled = compile(LIFETIMES).expect("source compiles");
    let mono = &compiled.mono;
    assert!(mono.diagnostics.is_empty(), "{:?}", mono.diagnostics);

    let instance = mono
        .instances
        .iter()
        .find(|instance| instance.symbol == "first::<i32>")
        .expect("first::<i32> instance");
    assert_eq!(
        instance.body.locals[0].ty,
        Ty::Ref {
            region: Region::Static,
            mutable: false,
            inner: Box::new(Ty::Int(IntTy::I32)),
        }
    );
    let mut regions = Vec::new();
    for local in &instance.body.locals {
        ref_regions(&local.ty, &mut regions);
    }
    assert!(!regions.is_empty(), "expected reference locals");
    assert!(
        regions.iter().all(|region| *region == Region::Static),
        "MonoMIR must erase every lifetime: {regions:?}"
    );
    assert!(
        instance
            .symbol
            .find('<')
            .is_some_and(|open| !instance.symbol[open..].contains('\'')),
        "instance symbols must not mention lifetimes: {}",
        instance.symbol
    );
}

const RECURSIVE: &str = r#"
struct Wrap<T> {
    inner: T,
}

fn grow<T>(x: T) {
    grow(Wrap { inner: x });
}

fn main() {
    grow(1i32);
}
"#;

#[test]
fn non_terminating_instantiation_reports_e_ty_010() {
    let compiled = compile(RECURSIVE).expect("source type-checks");
    let mono = &compiled.mono;
    assert_eq!(mono.diagnostics.len(), 1, "{:?}", mono.diagnostics);
    let diagnostic = &mono.diagnostics[0];
    assert_eq!(diagnostic.message_id.as_str(), messages::TY_MONO_RECURSION);
    assert_eq!(diagnostic.code.as_str(), messages::TY_MONO_CODE);
    assert_eq!(
        diagnostic.args.get("name"),
        Some(&DiagnosticArg::String("grow".to_owned()))
    );
    assert_eq!(
        diagnostic.args.get("limit"),
        Some(&DiagnosticArg::Number(i64::from(
            coralc_mono::INSTANCE_DEPTH_LIMIT
        )))
    );
    let chain = match diagnostic.args.get("chain") {
        Some(DiagnosticArg::String(chain)) => chain.clone(),
        other => panic!("expected chain string, found {other:?}"),
    };
    assert!(chain.starts_with("main -> grow::<i32> -> grow::<Wrap<i32>>"));
    assert!(chain.contains("..."), "long chains are elided: {chain}");
    assert!(
        chain.ends_with('>'),
        "chain ends with the last instance: {chain}"
    );
    // Every collected instance before the cutoff is still a real body.
    assert!(mono.instances.len() < usize::try_from(coralc_mono::INSTANCE_DEPTH_LIMIT).unwrap() + 2);
    for instance in &mono.instances {
        assert!(
            coralc_mir::verify(&instance.body).is_empty(),
            "{} failed verification",
            instance.symbol
        );
    }
}

#[test]
fn mono_dump_matches_snapshot() {
    let compiled = compile(LIFETIMES).expect("source compiles");
    let dump = coralc_mono::dump(&compiled.mono, &compiled.checked.def_names);
    assert_eq!(
        dump,
        coralc_mono::dump(&compiled.mono, &compiled.checked.def_names),
        "dump must be deterministic"
    );
    insta::assert_snapshot!(dump);
}

/// A const argument that reaches a type must split instances, and repeated
/// calls of the same instantiation must still collapse into one body.
const CONST_IN_TYPE: &str = r#"
fn count<T>(_x: T) -> usize {
    0
}

fn main() {
    let small: [u8; 4] = [0; 4];
    let large: [u8; 8] = [0; 8];
    let a = count(small);
    let b = count(large);
    let c = count(1i32);
    let d = count(2i32);
}
"#;

#[test]
fn const_arguments_in_types_split_instances() {
    let compiled = compile(CONST_IN_TYPE).expect("source compiles");
    let mono = &compiled.mono;
    assert!(mono.diagnostics.is_empty(), "{:?}", mono.diagnostics);

    let mut symbols: Vec<&str> = mono.instances.iter().map(|i| i.symbol.as_str()).collect();
    symbols.sort_unstable();
    assert_eq!(
        symbols,
        vec![
            r#"count::<[u8; Literal("4")]>"#,
            r#"count::<[u8; Literal("8")]>"#,
            "count::<i32>",
            "main",
        ],
        "the array length is part of the instance identity, equal instantiations share one body"
    );

    let lengths: Vec<String> = mono
        .instances
        .iter()
        .filter(|instance| instance.symbol.starts_with("count::"))
        .map(|instance| format!("{:?}", instance.key.types))
        .collect();
    assert_eq!(
        lengths,
        vec![
            r#"[Array(Uint(U8), Literal("4"))]"#,
            r#"[Array(Uint(U8), Literal("8"))]"#,
            "[Int(I32)]",
        ],
        "the constant argument must survive in the key, not degrade to a shared body"
    );
    for instance in &mono.instances {
        assert!(
            coralc_mir::verify(&instance.body).is_empty(),
            "{} failed verification",
            instance.symbol
        );
    }
}

/// A generic whose only parameter is a const never appears in a type, so the
/// type checker records no instantiation; the call target still has to be
/// monomorphized or the emitted call points at a body that was never produced.
const CONST_ONLY_GENERIC: &str = r#"
fn width<const N: usize>() -> usize {
    0
}

fn main() {
    let a = width::<4>();
    let b = width::<8>();
}
"#;

#[test]
fn const_only_generic_callees_are_collected() {
    let compiled = compile(CONST_ONLY_GENERIC).expect("source compiles");
    let mono = &compiled.mono;
    assert!(mono.diagnostics.is_empty(), "{:?}", mono.diagnostics);

    let widths: Vec<&str> = mono
        .instances
        .iter()
        .filter(|instance| instance.symbol.starts_with("width"))
        .map(|instance| instance.symbol.as_str())
        .collect();
    assert_eq!(
        widths,
        vec!["width"],
        "every call target needs exactly one body"
    );
    assert!(
        mono.units
            .iter()
            .all(|unit| unit.instances.len() == mono.instances.len()),
        "the collected instance must be reachable from its codegen unit: {:?}",
        mono.units
    );
    let targets: Vec<&str> = mono
        .instances
        .iter()
        .flat_map(|instance| instance.body.blocks.iter())
        .filter_map(|block| block.terminator.as_ref())
        .filter_map(|terminator| match &terminator.kind {
            coralc_mir::TerminatorKind::Call {
                callee: coralc_mir::Callee::Function { name, .. },
                ..
            } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    for target in &targets {
        assert!(
            mono.instances
                .iter()
                .any(|instance| instance.symbol.starts_with(target)),
            "call to {target} has no emitted instance"
        );
    }
}

/// A long instantiation chain is collected body by body: each definition is
/// read once per instance and the chain stays inside the instance depth limit.
#[test]
fn deep_instantiation_chain_stays_bounded() {
    let mut text = String::from(
        "struct Wrap<T> {\n    inner: T,\n}\n\nfn wrap<T>(x: T) -> Wrap<T> {\n    Wrap { inner: x }\n}\n\nfn main() {\n    let t0 = wrap(1i32);\n",
    );
    for index in 1..64 {
        text.push_str(&format!("    let t{index} = wrap(t{});\n", index - 1));
    }
    text.push_str("}\n");
    let compiled = compile(&text).expect("source compiles");
    let mono = &compiled.mono;
    assert!(
        mono.diagnostics.is_empty(),
        "a chain shorter than the limit must not diagnose: {:?}",
        mono.diagnostics
    );
    assert_eq!(
        mono.instances.len(),
        65,
        "one instance per distinct type argument plus main"
    );
    let arities: Vec<usize> = mono
        .instances
        .iter()
        .map(|instance| instance.key.types.len())
        .collect();
    assert_eq!(
        arities.iter().filter(|arity| **arity == 1).count(),
        64,
        "each nested instantiation is its own instance: {arities:?}"
    );
    assert_eq!(
        arities.iter().filter(|arity| **arity == 0).count(),
        1,
        "main is the only non-generic root: {arities:?}"
    );
    for instance in &mono.instances {
        assert!(
            coralc_mir::verify(&instance.body).is_empty(),
            "{} failed verification",
            instance.symbol
        );
    }
}

/// Wide crates must not make collection quadratic in the number of definitions.
#[test]
fn wide_crate_collects_one_instance_per_definition() {
    let mut text = String::new();
    for index in 0..2000 {
        text.push_str(&format!("fn f{index}() {{}}\n"));
    }
    text.push_str("fn main() {}\n");
    let compiled = compile(&text).expect("source compiles");
    let mono = &compiled.mono;
    assert!(mono.diagnostics.is_empty(), "{:?}", mono.diagnostics);
    assert_eq!(mono.instances.len(), 2001);
    let mut seen: Vec<usize> = mono.instances.iter().map(|i| i.key.signature).collect();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), 2001, "every instance is a distinct definition");
    assert_eq!(
        mono.units
            .iter()
            .map(|unit| unit.instances.len())
            .sum::<usize>(),
        2001,
        "each instance is listed by exactly one codegen unit"
    );
    let mut ordered: Vec<usize> = mono.instances.iter().map(|i| i.key.signature).collect();
    ordered.sort_unstable();
    assert!(
        mono.instances
            .windows(2)
            .all(|pair| pair[0].key.signature <= pair[1].key.signature),
        "instances stay sorted by definition"
    );
}

const GENERIC_CALLEE: &str = r#"
fn pick<T>(_x: T) -> usize {
    0
}

fn main() {
    let _ = pick(1i32);
}
"#;

/// An instantiated callee whose body the front end never produced must be
/// reported where the call is collected, naming it, instead of leaving the call
/// pointing at a symbol no instance defines.
#[test]
fn missing_callee_body_names_the_callee() {
    let compiled = compile(GENERIC_CALLEE).expect("source compiles");
    assert!(
        compiled.mono.diagnostics.is_empty(),
        "{:?}",
        compiled.mono.diagnostics
    );
    let mut bodies = compiled.bodies.clone();
    bodies.retain(|body| body.name != "pick");
    assert_eq!(bodies.len(), compiled.bodies.len() - 1, "pick owns a body");
    let without_callee = coralc_mono::monomorphize(&bodies, &compiled.checked);
    assert!(
        !without_callee
            .instances
            .iter()
            .any(|instance| instance.symbol.starts_with("pick")),
        "a bodyless definition cannot yield an instance"
    );
    let reported = without_callee
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.message_id.as_str() == messages::TY_UNKNOWN_VALUE)
        .expect("the missing body must be diagnosed at the collection point");
    assert_eq!(reported.code.as_str(), messages::TY_CODE);
    assert_eq!(
        reported.args.get("name"),
        Some(&DiagnosticArg::String("pick".to_owned())),
        "the diagnostic must name the callee: {reported:?}"
    );
}

/// An instance keyed on a type the compiler never resolved would merge every
/// unknown name into one body and hand codegen a layout to guess, so the
/// collector reports it instead of emitting that instance.
#[test]
fn unresolved_type_argument_reports_e_ty_001() {
    let mut compiled = compile(GENERIC_CALLEE).expect("source compiles");
    let mut unbound = 0;
    for body in &mut compiled.checked.bodies {
        for instantiation in body.call_instantiations.values_mut() {
            if instantiation.types.len() == 1 {
                instantiation.types = vec![Ty::Error];
                unbound += 1;
            }
        }
    }
    assert_eq!(unbound, 1, "main records exactly one instantiation");
    let mono = coralc_mono::monomorphize(&compiled.bodies, &compiled.checked);
    let diagnostic = mono
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.message_id.as_str() == messages::TY_UNKNOWN_TYPE)
        .expect("an unresolved type argument must be diagnosed");
    assert_eq!(diagnostic.code.as_str(), messages::TY_CODE);
    assert_eq!(
        diagnostic.args.get("name"),
        Some(&DiagnosticArg::String("pick".to_owned())),
        "the diagnostic must name the definition: {diagnostic:?}"
    );
    assert!(
        !mono
            .instances
            .iter()
            .any(|instance| instance.key.types.contains(&Ty::Error)),
        "no instance may be keyed on an unresolved type: {:?}",
        mono.instances.iter().map(|i| &i.symbol).collect::<Vec<_>>()
    );
}
