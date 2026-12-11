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
    Some(Compiled { mono, checked })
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
