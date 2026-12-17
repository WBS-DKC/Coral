//! Signature lowering and type-level name resolution tests.

use coralc_diag::diagnostic::{Diagnostic, DiagnosticArg};
use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::expand;
use coralc_hir::hir;
use coralc_lexer::lex;
use coralc_span::SourceMap;
use coralc_typeck::{
    CallableKind, CheckOutput, ConstArgTy, FloatTy, GenericArgTy, IntTy, ParamSig, ParamSignature,
    Region, Ty, UintTy, check_crate,
};

fn check_source(text: &str) -> CheckOutput {
    let mut map = SourceMap::new();
    let id = map.add_file("test.coral", text);
    let source = map.file(id).expect("registered file");
    let lexed = lex(source);
    assert!(
        lexed.diagnostics.is_empty(),
        "unexpected lex diagnostics: {:?}",
        lexed.diagnostics
    );
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    assert!(
        !parsed.has_errors(),
        "unexpected parse errors: {:?}",
        parsed.diagnostics
    );
    let cfg_set = CfgSet::new();
    let cfg = cfg::cfg_for_file(&cfg_set, &parsed.file, source).expect("valid cfg");
    let expanded = expand::expand(&parsed.file, &cfg, source);
    assert!(
        expanded.diagnostics.is_empty(),
        "unexpected expansion diagnostics: {:?}",
        expanded.diagnostics
    );
    let lowered = hir::lower(&expanded.file, &cfg, source);
    assert!(
        lowered.diagnostics.is_empty(),
        "unexpected lowering diagnostics: {:?}",
        lowered.diagnostics
    );
    check_crate(&lowered.krate, source)
}

fn messages(output: &CheckOutput) -> Vec<&str> {
    output
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message_id.as_str())
        .collect()
}

fn arg<'a>(diagnostic: &'a Diagnostic, key: &str) -> Option<&'a str> {
    match diagnostic.args.get(key) {
        Some(DiagnosticArg::String(value)) => Some(value),
        _ => None,
    }
}

fn signature<'a>(output: &'a CheckOutput, name: &str) -> &'a coralc_typeck::ItemSignature {
    output
        .signatures
        .iter()
        .find(|signature| signature.name == name)
        .unwrap_or_else(|| panic!("missing signature {name}"))
}

fn param_kind(signature: &coralc_typeck::ItemSignature, index: usize) -> &ParamSig {
    &signature.params[index].kind
}

#[test]
fn signatures_lower_primitive_and_reference_types() {
    let output = check_source(
        r#"
fn first(x: &str) -> &str { x }
fn add(a: i32, b: i32) -> i32 { a + b }
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);

    let first = signature(&output, "first");
    assert_eq!(first.kind, CallableKind::Function);
    assert_eq!(first.params.len(), 1);
    assert!(matches!(
        param_kind(first, 0),
        ParamSig::Typed(Ty::Ref {
            region: Region::Anonymous(0),
            mutable: false,
            inner,
        }) if **inner == Ty::Str
    ));
    assert_eq!(
        first.ret,
        Some(Ty::Ref {
            region: Region::Anonymous(0),
            mutable: false,
            inner: Box::new(Ty::Str),
        })
    );

    let add = signature(&output, "add");
    assert_eq!(add.ret, Some(Ty::Int(IntTy::I32)));
    assert!(matches!(
        param_kind(add, 0),
        ParamSig::Typed(Ty::Int(IntTy::I32))
    ));
}

#[test]
fn fn_parameters_require_annotations() {
    let output = check_source("fn bad(x) -> f64 { x as f64 }\n");
    assert_eq!(messages(&output), ["ty.missing_annotation"]);
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-003");
    assert_eq!(arg(&output.diagnostics[0], "position"), Some("parameter"));

    let bad = signature(&output, "bad");
    assert!(matches!(param_kind(bad, 0), ParamSig::Omitted));
    assert_eq!(bad.ret, Some(Ty::Float(FloatTy::F64)));
}

#[test]
fn inference_placeholder_is_rejected_in_signatures() {
    let output = check_source("fn bad(items: Vec<_>) -> i32 { 0 }\n");
    assert_eq!(messages(&output), ["ty.infer_in_signature"]);
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-003");
    assert!(matches!(
        param_kind(signature(&output, "bad"), 0),
        ParamSig::Typed(Ty::Vec(inner)) if **inner == Ty::Error
    ));
}

#[test]
fn proc_parameters_and_return_may_be_omitted() {
    let output = check_source("proc square(x) { x * x }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);

    let square = signature(&output, "square");
    assert_eq!(square.kind, CallableKind::Proc);
    assert!(matches!(param_kind(square, 0), ParamSig::Omitted));
    assert_eq!(square.ret, None);
}

#[test]
fn unknown_type_is_reported() {
    let output = check_source("fn f(x: Missing) -> i32 { 0 }\n");
    assert_eq!(messages(&output), ["ty.unknown_type"]);
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-001");
    assert_eq!(arg(&output.diagnostics[0], "name"), Some("Missing"));
}

#[test]
fn external_imports_are_opaque() {
    let output = check_source(
        r#"
use core::float::{Float, f8e4m3};
fn cast(x: Float<f8e4m3>) -> Float<f8e4m3> { x }
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);

    let cast = signature(&output, "cast");
    let ParamSig::Typed(Ty::External { path, args }) = param_kind(cast, 0) else {
        panic!("expected external type, found {:?}", param_kind(cast, 0));
    };
    assert_eq!(path, &["Float"]);
    assert_eq!(
        args,
        &[GenericArgTy::Type(Ty::External {
            path: vec!["f8e4m3".to_owned()],
            args: Vec::new(),
        })]
    );
}

#[test]
fn local_types_resolve_with_forward_references() {
    let output = check_source(
        r#"
struct Node<T> { next: Vec<T>, value: T }
fn wrap(n: Node<i32>) -> Node<i32> { return <- n; }
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    assert_eq!(output.type_definitions, ["Node"]);

    let wrap = signature(&output, "wrap");
    let ParamSig::Typed(Ty::Adt { def, args }) = param_kind(wrap, 0) else {
        panic!("expected local type, found {:?}", param_kind(wrap, 0));
    };
    assert_eq!(def.get(), 0);
    assert_eq!(args, &[GenericArgTy::Type(Ty::Int(IntTy::I32))]);
}

#[test]
fn unknown_lifetime_is_reported() {
    let output = check_source("fn f(x: &'a str) -> &'a str { x }\n");
    assert_eq!(
        messages(&output),
        ["ty.unknown_lifetime", "ty.unknown_lifetime"]
    );
    assert_eq!(arg(&output.diagnostics[0], "name"), Some("a"));

    let checked = check_source("fn g<'a>(x: &'a str) -> &'a str { x }\n");
    assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
    assert!(matches!(
        param_kind(signature(&checked, "g"), 0),
        ParamSig::Typed(Ty::Ref {
            region: Region::Named(name),
            mutable: false,
            ..
        }) if name == "a"
    ));
}

#[test]
fn duplicate_generic_parameters_are_reported() {
    let output = check_source("fn f<'a, T, T>(x: T) -> T { x }\n");
    assert_eq!(messages(&output), ["ty.duplicate_generic"]);
    assert_eq!(arg(&output.diagnostics[0], "name"), Some("T"));

    let f = signature(&output, "f");
    assert_eq!(f.generics.lifetimes, ["a"]);
    assert_eq!(f.generics.types.len(), 1);
}

#[test]
fn generic_parameters_shadow_type_names() {
    let output = check_source("fn f<Vec>(x: Vec) -> Vec { x }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    assert!(matches!(
        param_kind(signature(&output, "f"), 0),
        ParamSig::Typed(Ty::Param { index: 0, name }) if name == "Vec"
    ));
}

#[test]
fn qualified_module_paths_resolve() {
    let output = check_source(
        r#"
mod math {
    struct Vec2 { x: f32, y: f32 }
    fn origin() -> Vec2 { Vec2 { x: 0.0, y: 0.0 } }
}
fn scaled(v: crate::math::Vec2) -> math::Vec2 { v }
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);

    let scaled = signature(&output, "scaled");
    assert!(matches!(
        param_kind(scaled, 0),
        ParamSig::Typed(Ty::Adt { .. })
    ));
    assert_eq!(scaled.module, Vec::<String>::new());

    let origin = signature(&output, "origin");
    assert_eq!(origin.module, ["math"]);
    assert!(matches!(origin.ret, Some(Ty::Adt { .. })));
}

#[test]
fn array_lengths_are_recorded() {
    let output = check_source("fn buf(a: [u8; 4]) -> [u8; 4] { a }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    assert!(matches!(
        param_kind(signature(&output, "buf"), 0),
        ParamSig::Typed(Ty::Array(element, ConstArgTy::Literal(length)))
            if **element == Ty::Uint(UintTy::U8) && length == "4"
    ));
}

#[test]
fn array_length_expressions_are_evaluated() {
    let ok =
        check_source("struct S<const N: usize> { a: [u8; N], b: [u8; 2 + 2], c: [u8; 0x10] }\n");
    assert!(ok.diagnostics.is_empty(), "{:?}", ok.diagnostics);

    let zero = check_source("struct S { a: [u8; 1 / 0] }\n");
    assert_eq!(messages(&zero), ["ty.const_division_by_zero"]);
    assert_eq!(zero.diagnostics[0].code.as_str(), "E-TY-011");

    let negative = check_source("struct S { a: [u8; -1] }\n");
    assert_eq!(messages(&negative), ["ty.const_negative_length"]);
    assert_eq!(negative.diagnostics[0].code.as_str(), "E-TY-011");

    let overflow = check_source("struct S { a: [u8; 1 << 200] }\n");
    assert_eq!(messages(&overflow), ["ty.const_overflow"]);

    let float = check_source("struct S { a: [u8; 1.5] }\n");
    assert_eq!(messages(&float), ["ty.const_not_constant"]);
}

#[test]
fn array_length_fold_overflow_is_diagnosed() {
    for source in [
        "struct S { a: [u8; 170141183460469231731687303715884105727 + 1] }\n",
        "struct S { a: [u8; 0 - 170141183460469231731687303715884105728] }\n",
        "struct S { a: [u8; 9223372036854775807 * 4] }\n",
    ] {
        let output = check_source(source);
        assert_eq!(messages(&output), ["ty.const_overflow"], "{source}");
        assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-011");
    }
}

#[test]
fn int_literals_outside_their_type_are_diagnosed() {
    for source in [
        "fn f() { let a: i8 = 200; }\n",
        "fn f() { let b: i16 = 0x8000; }\n",
        "fn f() { let c: i8 = 400i8; }\n",
        "fn f() { let d: i8 = 0xFFi8 as i8; }\n",
        "fn f() { let e: i8 = 128i8; }\n",
        "fn f() { let g: i8 = -129i8; }\n",
        "fn f() { let h: u8 = 0b100000000; }\n",
        "fn f() { let i: i128 = 170141183460469231731687303715884105728; }\n",
        "const K: u8 = 300;\nfn f() {}\n",
    ] {
        let output = check_source(source);
        assert_eq!(messages(&output), ["ty.literal_out_of_range"], "{source}");
        assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-011");
    }

    let reported = check_source("fn f() { let a: i8 = 200; }\n");
    assert_eq!(arg(&reported.diagnostics[0], "value"), Some("200"));
    assert_eq!(arg(&reported.diagnostics[0], "ty"), Some("i8"));
}

#[test]
fn representable_and_modular_int_literals_still_typecheck() {
    for source in [
        "fn f() { let a: i8 = -128; let b: i8 = 127; }\n",
        "fn f() { let a: u8 = 255; let b: usize = 18446744073709551615; }\n",
        "fn f() { let a: i32 = 0x7FFFFFFF; let b: u32 = 0xFFFFFFFF; }\n",
        "fn f() { let a: i8 = 255 as i8; let b = 300u16 as u8; }\n",
        "fn f() { let a = 1_000_000i64; let b = [200u8, 1u8]; }\n",
    ] {
        let output = check_source(source);
        assert!(
            output.diagnostics.is_empty(),
            "{source}: {:?}",
            output.diagnostics
        );
    }
}

#[test]
fn const_parameters_are_recorded() {
    let output = check_source("fn chunk<const N: usize>(x: &[u8]) -> [u8; N] { loop {} }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);

    let chunk = signature(&output, "chunk");
    assert_eq!(chunk.generics.consts.len(), 1);
    assert_eq!(chunk.generics.consts[0].name, "N");
    assert_eq!(chunk.generics.consts[0].ty, Ty::Uint(UintTy::Usize));
    assert!(matches!(
        chunk.ret,
        Some(Ty::Array(_, ConstArgTy::Param { index: 0, .. }))
    ));
}

#[test]
fn function_tuple_and_unit_types_lower() {
    let output = check_source(
        "fn apply(f: fn(i32) -> i32, pair: (i32, bool), unit: ()) -> (i32, bool) { pair }\n",
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);

    let apply = signature(&output, "apply");
    assert!(matches!(
        param_kind(apply, 0),
        ParamSig::Typed(Ty::Fn { params, ret })
            if params == &[Ty::Int(IntTy::I32)] && **ret == Ty::Int(IntTy::I32)
    ));
    assert!(matches!(
        param_kind(apply, 1),
        ParamSig::Typed(Ty::Tuple(items)) if items.len() == 2
    ));
    assert!(matches!(param_kind(apply, 2), ParamSig::Typed(Ty::Unit)));
}

#[test]
fn trait_and_impl_methods_are_checked() {
    let output = check_source(
        r#"
trait Area {
    fn area(&self) -> f64;
}
struct Circle { r: f64 }
impl Area for Circle {
    fn area(&self) -> f64 { self.r }
}
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);

    let areas: Vec<_> = output
        .signatures
        .iter()
        .filter(|signature| signature.name == "area")
        .collect();
    assert_eq!(areas.len(), 2);
    for area in areas {
        assert_eq!(area.kind, CallableKind::Method);
        let ParamSignature { kind, .. } = &area.params[0];
        assert_eq!(
            kind,
            &ParamSig::Receiver {
                by_ref: true,
                mutable: false,
                ty: Ty::Ref {
                    region: Region::Anonymous(0),
                    mutable: false,
                    inner: Box::new(Ty::SelfType),
                },
            }
        );
        assert_eq!(area.ret, Some(Ty::Float(FloatTy::F64)));
    }
}

#[test]
fn self_type_resolves_in_impls() {
    let output = check_source(
        r#"
struct Circle { r: f64 }
impl Circle {
    fn rebuild(&self) -> Self { *self }
}
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    assert_eq!(signature(&output, "rebuild").ret, Some(Ty::SelfType));
}

#[test]
fn extern_functions_are_checked() {
    let output = check_source("extern \"C\" { fn engine_apply(model: *const f32, dt: f32); }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);

    let function = signature(&output, "engine_apply");
    assert_eq!(function.kind, CallableKind::ExternFunction);
    assert!(matches!(
        param_kind(function, 0),
        ParamSig::Typed(Ty::Ptr {
            mutable: false,
            inner,
        }) if **inner == Ty::Float(FloatTy::F32)
    ));
    assert_eq!(function.ret, Some(Ty::Unit));
}

#[test]
fn field_types_are_checked() {
    let output = check_source("struct Broken { value: Missing }\n");
    assert_eq!(messages(&output), ["ty.unknown_type"]);
    assert_eq!(arg(&output.diagnostics[0], "name"), Some("Missing"));
}

#[test]
fn elides_output_to_the_single_input_lifetime() {
    let output = check_source("fn pick(x: &str) -> &str { x }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let pick = signature(&output, "pick");
    let ParamSig::Typed(Ty::Ref { region, .. }) = param_kind(pick, 0) else {
        panic!("expected reference parameter");
    };
    assert_eq!(region, &Region::Anonymous(0));
    assert!(matches!(
        pick.ret,
        Some(Ty::Ref {
            region: Region::Anonymous(0),
            ..
        })
    ));
}

#[test]
fn a_named_single_lifetime_propagates_to_the_output() {
    let output = check_source("fn pick<'a>(x: &'a str, y: &'a str) -> &str { x }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    assert!(matches!(
        &signature(&output, "pick").ret,
        Some(Ty::Ref {
            region: Region::Named(name),
            ..
        }) if name == "a"
    ));
}

#[test]
fn ambiguous_output_lifetimes_are_reported() {
    let output = check_source("fn pick(x: &str, y: &str) -> &str { x }\n");
    assert_eq!(messages(&output), ["ty.lifetime_elision"]);
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-018");
}

#[test]
fn receiver_lifetime_wins_over_other_inputs() {
    let output = check_source(
        r#"
struct Tag { name: String }
impl Tag {
    fn best(&self, other: &str) -> &str { other }
}
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let best = signature(&output, "best");
    let ParamSignature {
        kind: ParamSig::Receiver { ty, .. },
        ..
    } = &best.params[0]
    else {
        panic!("expected receiver");
    };
    assert!(matches!(
        ty,
        Ty::Ref {
            region: Region::Anonymous(0),
            ..
        }
    ));
    assert!(matches!(
        param_kind(best, 1),
        ParamSig::Typed(Ty::Ref {
            region: Region::Anonymous(1),
            ..
        })
    ));
    assert!(matches!(
        best.ret,
        Some(Ty::Ref {
            region: Region::Anonymous(0),
            ..
        })
    ));
}

#[test]
fn output_without_input_lifetimes_is_reported() {
    let output = check_source("fn dangling() -> &str { \"\" }\n");
    assert_eq!(messages(&output), ["ty.lifetime_elision"]);
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-018");
}

#[test]
fn tuple_outputs_share_the_single_input_lifetime() {
    let output = check_source("fn pair(x: &str) -> (&str, &str) { (x, x) }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let Some(Ty::Tuple(items)) = signature(&output, "pair").ret.clone() else {
        panic!("expected tuple return");
    };
    assert_eq!(items.len(), 2);
    for item in items {
        assert!(matches!(
            item,
            Ty::Ref {
                region: Region::Anonymous(0),
                ..
            }
        ));
    }
}

#[test]
fn where_clause_lifetimes_are_checked() {
    let output = check_source("fn f<'a, T>(x: &'a T) -> &'a T where T: 'a + Copy { x }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);

    let bad = check_source("fn g<T>(x: T) -> T where T: 'b { x }\n");
    assert_eq!(messages(&bad), ["ty.unknown_lifetime"]);
    assert_eq!(arg(&bad.diagnostics[0], "name"), Some("b"));
}

#[test]
fn body_return_type_mismatches_are_reported() {
    let output = check_source("fn f() -> i32 { true }\n");
    assert_eq!(messages(&output), ["ty.type_mismatch"]);
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-002");
    assert_eq!(arg(&output.diagnostics[0], "expected"), Some("i32"));
    assert_eq!(arg(&output.diagnostics[0], "found"), Some("bool"));
}

#[test]
fn let_annotations_are_checked_in_bodies() {
    let output = check_source("fn f() { let x: i32 = false; }\n");
    assert_eq!(messages(&output), ["ty.type_mismatch"]);
    assert_eq!(arg(&output.diagnostics[0], "expected"), Some("i32"));
    assert_eq!(arg(&output.diagnostics[0], "found"), Some("bool"));
}

#[test]
fn numeric_literals_default_to_i32_and_f64() {
    let output = check_source("fn a() -> i32 { 1 }\nfn b() -> f64 { 1.5 }\nfn c() -> u8 { 200 }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn call_arguments_are_checked() {
    let output =
        check_source("fn add(a: i32, b: i32) -> i32 { a + b }\nfn bad() -> i32 { add(1, true) }\n");
    assert_eq!(messages(&output), ["ty.type_mismatch"]);
    assert_eq!(arg(&output.diagnostics[0], "expected"), Some("i32"));
    assert_eq!(arg(&output.diagnostics[0], "found"), Some("bool"));
}

#[test]
fn call_arity_is_checked() {
    let output =
        check_source("fn add(a: i32, b: i32) -> i32 { a + b }\nfn bad() -> i32 { add(1) }\n");
    assert_eq!(messages(&output), ["ty.type_mismatch"]);
    assert_eq!(
        arg(&output.diagnostics[0], "expected"),
        Some("2 argument(s)")
    );
    assert_eq!(arg(&output.diagnostics[0], "found"), Some("1 argument(s)"));
}

#[test]
fn generic_instantiation_unifies_arguments_and_result() {
    let output = check_source("fn id<T>(x: T) -> T { x }\nfn main() -> i32 { id(1) }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn unknown_body_values_are_reported() {
    let output = check_source("fn f() -> i32 { missing }\n");
    assert_eq!(messages(&output), ["ty.unknown_value"]);
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-001");
    assert_eq!(arg(&output.diagnostics[0], "name"), Some("missing"));
}

#[test]
fn unresolvable_const_arg_path_is_reported_at_lowering() {
    let output = check_source(
        "trait Lim { fn lim(&self); }\nstruct Buf<const K: usize> { v: u8 }\nfn take(w: Buf<[<u8 as Lim>::SIZE, 2]>) {}\n",
    );
    let reported = output.diagnostics.iter().find(|diagnostic| {
        diagnostic.message_id.as_str() == "ty.unknown_value"
            && arg(diagnostic, "name") == Some("Lim::SIZE")
    });
    assert!(
        reported.is_some(),
        "no diagnostic naming the const path: {:?}",
        messages(&output)
    );
}

#[test]
fn if_conditions_must_be_bool() {
    let output = check_source("fn f(x: i32) { if x {} }\n");
    assert_eq!(messages(&output), ["ty.type_mismatch"]);
    assert_eq!(arg(&output.diagnostics[0], "expected"), Some("bool"));
    assert_eq!(arg(&output.diagnostics[0], "found"), Some("i32"));
}

#[test]
fn if_branches_must_agree() {
    let output = check_source("fn f(b: bool) -> i32 { if b { 1 } else { true } }\n");
    assert_eq!(messages(&output), ["ty.type_mismatch"]);
    assert_eq!(arg(&output.diagnostics[0], "found"), Some("bool"));
}

#[test]
fn await_outside_async_is_reported() {
    let output = check_source("async fn g() -> i32 { 1 }\nfn f() -> i32 { g().await }\n");
    assert_eq!(messages(&output), ["ty.await_outside_async"]);
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-019");
}

#[test]
fn await_inside_async_is_accepted() {
    let output = check_source("async fn g() -> i32 { 1 }\nasync fn f() -> i32 { g().await }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn await_yields_the_async_output_type() {
    let output =
        check_source("async fn g() -> i32 { 1 }\nasync fn f() -> i32 { let x = g().await; x }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn await_output_must_match_the_declared_return() {
    let output = check_source("async fn g() -> i32 { 1 }\nasync fn f() -> bool { g().await }\n");
    assert_eq!(messages(&output), ["ty.type_mismatch"]);
}

#[test]
fn await_in_a_closure_of_an_async_fn_is_outside_async() {
    let output = check_source(
        "async fn g() -> i32 { 1 }\nasync fn f() { let h = || g().await; let _ = h; }\n",
    );
    assert_eq!(messages(&output), ["ty.await_outside_async"]);
}

#[test]
fn try_requires_the_matching_result_container() {
    let output = check_source("fn f() -> i32 { let x: Result<i32, i32> = Ok(1); x? }\n");
    assert_eq!(messages(&output), ["ty.type_mismatch"]);
    assert_eq!(
        arg(&output.diagnostics[0], "expected"),
        Some("Result<_, _>")
    );
    assert_eq!(arg(&output.diagnostics[0], "found"), Some("i32"));
}

#[test]
fn struct_literals_are_checked_against_layouts() {
    let ok = check_source(
        "struct Point { x: i32, y: i32 }\nfn f() -> i32 { let p = Point { x: 1, y: 2 }; p.x }\n",
    );
    assert!(ok.diagnostics.is_empty(), "{:?}", ok.diagnostics);

    let missing = check_source("struct P { x: i32, y: i32 }\nfn f() { let p = P { x: 1 }; }\n");
    assert_eq!(messages(&missing), ["ty.missing_field"]);
    assert_eq!(arg(&missing.diagnostics[0], "name"), Some("y"));

    let unknown = check_source("struct P { x: i32 }\nfn f() { let p = P { x: 1, y: 2 }; }\n");
    assert_eq!(messages(&unknown), ["ty.unknown_field"]);
    assert_eq!(arg(&unknown.diagnostics[0], "name"), Some("y"));

    let mismatch = check_source("struct P { x: i32 }\nfn f() { let p = P { x: true }; }\n");
    assert_eq!(messages(&mismatch), ["ty.type_mismatch"]);
    assert_eq!(arg(&mismatch.diagnostics[0], "expected"), Some("i32"));
    assert_eq!(arg(&mismatch.diagnostics[0], "found"), Some("bool"));
}

#[test]
fn loop_break_values_type_the_loop() {
    let output = check_source("fn f() -> i32 { loop { break 1; } }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn casts_are_validated() {
    let ok = check_source("fn f() -> u8 { true as u8 }\n");
    assert!(ok.diagnostics.is_empty(), "{:?}", ok.diagnostics);

    let bad = check_source("fn f() -> u8 { \"x\" as u8 }\n");
    assert_eq!(messages(&bad), ["ty.type_mismatch"]);
    assert_eq!(arg(&bad.diagnostics[0], "expected"), Some("u8"));
    assert_eq!(arg(&bad.diagnostics[0], "found"), Some("&str"));
}

#[test]
fn method_calls_stay_opaque_until_trait_solving() {
    let output = check_source("fn f(x: Vec<u8>) -> usize { x.len() }\n");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn duplicate_trait_impls_are_reported() {
    let output = check_source(
        r#"
trait Area { fn area(&self) -> f64; }
struct Circle { r: f64 }
impl Area for Circle { fn area(&self) -> f64 { 3.0 } }
impl Area for Circle { fn area(&self) -> f64 { 3.0 } }
"#,
    );
    assert_eq!(messages(&output), ["ty.impl_overlap"]);
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-005");
    assert_eq!(arg(&output.diagnostics[0], "trait"), Some("Area"));
}

#[test]
fn blanket_and_concrete_impls_overlap() {
    let output = check_source(
        r#"
trait Area { fn area(&self) -> f64; }
struct Circle { r: f64 }
impl Area for Circle { fn area(&self) -> f64 { 3.0 } }
impl<T> Area for T { fn area(&self) -> f64 { 0.0 } }
"#,
    );
    assert_eq!(messages(&output), ["ty.impl_overlap"]);
    assert_eq!(arg(&output.diagnostics[0], "trait"), Some("Area"));
}

#[test]
fn distinct_impls_do_not_overlap() {
    let output = check_source(
        r#"
trait Area { fn area(&self) -> f64; }
struct Circle { r: f64 }
struct Square { side: f64 }
impl Area for Circle { fn area(&self) -> f64 { 3.0 } }
impl Area for Square { fn area(&self) -> f64 { 4.0 } }
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn impls_with_where_clauses_are_not_compared_yet() {
    let output = check_source(
        r#"
trait Area { fn area(&self) -> f64; }
trait Show { fn show(&self) -> i32; }
struct Circle { r: f64 }
impl Area for Circle { fn area(&self) -> f64 { 3.0 } }
impl<T> Show for T where T: Area { fn show(&self) -> i32 { 0 } }
impl Show for Circle { fn show(&self) -> i32 { 1 } }
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn dyn_bounds_require_object_safety() {
    let generic = check_source(
        r#"
trait Mapper { fn map<U>(&self, value: U) -> U; }
fn takes(value: &dyn Mapper) {}
"#,
    );
    assert_eq!(messages(&generic), ["ty.object_safe_generic"]);
    assert_eq!(generic.diagnostics[0].code.as_str(), "E-TY-008");
    assert_eq!(arg(&generic.diagnostics[0], "trait"), Some("Mapper"));
    assert_eq!(arg(&generic.diagnostics[0], "method"), Some("map"));

    let by_value = check_source(
        r#"
trait Consume { fn take(self) -> f64; }
fn takes(value: &dyn Consume) {}
"#,
    );
    assert_eq!(messages(&by_value), ["ty.object_safe_by_value"]);
    assert_eq!(arg(&by_value.diagnostics[0], "trait"), Some("Consume"));
    assert_eq!(arg(&by_value.diagnostics[0], "method"), Some("take"));
}

#[test]
fn dyn_object_safe_traits_are_accepted() {
    let output = check_source(
        r#"
trait Area { fn area(&self) -> f64; }
fn takes(value: &dyn Area) {}
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn call_sites_check_declared_bounds() {
    let ok = check_source(
        r#"
trait Area { fn area(&self) -> f64; }
struct Circle { r: f64 }
impl Area for Circle { fn area(&self) -> f64 { 3.0 } }
fn consume<T: Area>(value: T) {}
fn main() { consume(Circle { r: 1.0 }); }
"#,
    );
    assert!(ok.diagnostics.is_empty(), "{:?}", ok.diagnostics);

    let bad = check_source(
        r#"
trait Area { fn area(&self) -> f64; }
fn consume<T: Area>(value: T) {}
fn main() { consume(true); }
"#,
    );
    assert_eq!(messages(&bad), ["ty.trait_obligation"]);
    assert_eq!(bad.diagnostics[0].code.as_str(), "E-TY-004");
    assert_eq!(arg(&bad.diagnostics[0], "trait"), Some("Area"));
    assert_eq!(arg(&bad.diagnostics[0], "ty"), Some("bool"));
}

#[test]
fn declared_bounds_propagate_through_generic_calls() {
    let ok = check_source(
        r#"
trait Area { fn area(&self) -> f64; }
fn consume<T: Area>(value: T) {}
fn relay<T: Area>(value: T) { consume(value); }
"#,
    );
    assert!(ok.diagnostics.is_empty(), "{:?}", ok.diagnostics);

    let bad = check_source(
        r#"
trait Area { fn area(&self) -> f64; }
fn consume<T: Area>(value: T) {}
fn relay<T>(value: T) { consume(value); }
"#,
    );
    assert_eq!(messages(&bad), ["ty.trait_obligation"]);
    assert_eq!(arg(&bad.diagnostics[0], "trait"), Some("Area"));
    assert_eq!(arg(&bad.diagnostics[0], "ty"), Some("T"));
}

#[test]
fn generic_impls_satisfy_obligations() {
    let output = check_source(
        r#"
trait Area { fn area(&self) -> f64; }
struct Wrap<T> { value: T }
impl<T> Area for Wrap<T> { fn area(&self) -> f64 { 0.0 } }
fn consume<T: Area>(value: T) {}
fn main() { consume(Wrap { value: 1u8 }); }
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn complex_literals_take_their_component_type() {
    let ok = check_source("fn f() { let z = 2 + 3j; let w = 1.0f32 + 2.0f32j; }\n");
    assert!(ok.diagnostics.is_empty(), "{:?}", ok.diagnostics);

    let conflict = check_source("fn f() { let z = 1.0f32 + 2.0f64j; }\n");
    assert_eq!(messages(&conflict), ["ty.complex_suffix_conflict"]);
    assert_eq!(conflict.diagnostics[0].code.as_str(), "E-TY-016");
    assert_eq!(arg(&conflict.diagnostics[0], "left"), Some("f32"));
    assert_eq!(arg(&conflict.diagnostics[0], "right"), Some("f64"));

    let integer = check_source("fn f() { let z = 2u8j; }\n");
    assert_eq!(messages(&integer), ["ty.trait_obligation"]);
    assert_eq!(integer.diagnostics[0].code.as_str(), "E-TY-004");
    assert_eq!(arg(&integer.diagnostics[0], "trait"), Some("FloatFormat"));
    assert_eq!(arg(&integer.diagnostics[0], "ty"), Some("u8"));
}

#[test]
fn proc_calls_infer_the_omitted_signature() {
    let ok = check_source(
        r#"
proc square(x) { x * x }
fn main() { let a = square(2i32); let b = square(2.5); }
"#,
    );
    assert!(ok.diagnostics.is_empty(), "{:?}", ok.diagnostics);

    let unresolved = check_source(
        r#"
proc ignore(x) { 1 }
fn main() { ignore([]); }
"#,
    );
    assert_eq!(messages(&unresolved), ["ty.proc_inference"]);
    assert_eq!(unresolved.diagnostics[0].code.as_str(), "E-TY-012");
    assert_eq!(arg(&unresolved.diagnostics[0], "position"), Some("1"));
}

#[test]
fn proc_templates_freeze_body_constrained_slots() {
    let ok = check_source(
        r#"
proc add1(x) { x + 1 }
fn main() { let a = add1(1); }
"#,
    );
    assert!(ok.diagnostics.is_empty(), "{:?}", ok.diagnostics);

    let frozen = check_source(
        r#"
proc add1(x) { x + 1 }
fn main() { let a = add1(2.5); }
"#,
    );
    assert_eq!(messages(&frozen), ["ty.type_mismatch"]);
    assert_eq!(arg(&frozen.diagnostics[0], "expected"), Some("i32"));
}

#[test]
fn proc_calls_require_a_determined_return_type() {
    let unresolved = check_source(
        r#"
proc mk() { let v = []; v }
fn main() { let a = mk(); }
"#,
    );
    assert_eq!(messages(&unresolved), ["ty.proc_return_inference"]);
    assert_eq!(unresolved.diagnostics[0].code.as_str(), "E-TY-012");

    let resolved = check_source(
        r#"
proc id(x) { x }
fn main() { let a = id(1i32); let b = id(2.5); }
"#,
    );
    assert!(
        resolved.diagnostics.is_empty(),
        "{:?}",
        resolved.diagnostics
    );

    let chained = check_source(
        r#"
proc sq(x) { x * x }
proc quad(x) { sq(x) }
fn main() { let a = quad(2.5); let _ = a; }
"#,
    );
    assert!(chained.diagnostics.is_empty(), "{:?}", chained.diagnostics);
}

#[test]
fn recursive_procs_are_rejected() {
    let direct = check_source(
        r#"
proc fact(n: u32) -> u32 { if n == 0 { 1 } else { n * fact(n - 1) } }
fn main() { let _ = fact(3); }
"#,
    );
    assert_eq!(messages(&direct), ["ty.proc_recursion"]);
    assert_eq!(direct.diagnostics[0].code.as_str(), "E-TY-021");
    assert_eq!(arg(&direct.diagnostics[0], "name"), Some("fact"));

    let ring = check_source(
        r#"
proc ping(x: i32) -> i32 { pong(x) }
proc pong(x: i32) -> i32 { ping(x) }
fn main() { let _ = ping(1); }
"#,
    );
    assert_eq!(messages(&ring), ["ty.proc_recursion", "ty.proc_recursion"]);

    let indirect = check_source(
        r#"
proc outer(x: i32) -> i32 { helper(x) }
fn helper(x: i32) -> i32 { outer(x) }
fn main() { let _ = outer(1); }
"#,
    );
    assert_eq!(messages(&indirect), ["ty.proc_recursion"]);
    assert_eq!(arg(&indirect.diagnostics[0], "name"), Some("outer"));
}

#[test]
fn deep_copies_of_plain_structs_require_copy_or_clone() {
    let output = check_source(
        r#"
struct Frame { pixels: Vec<u8> }
fn main() {
    let a = Frame { pixels: Vec::new() };
    let b = a;
}
"#,
    );
    assert_eq!(messages(&output), ["ty.copy_required"]);
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-015");
    assert_eq!(arg(&output.diagnostics[0], "ty"), Some("Frame"));
}

#[test]
fn derive_and_structural_copies_are_allowed() {
    let output = check_source(
        r#"
#[derive(Clone)]
struct Frame { pixels: Vec<u8> }
struct Point { x: f32, y: f32 }
fn main() {
    let a = Frame { pixels: Vec::new() };
    let b = a;
    let p = Point { x: 0.0, y: 1.0 };
    let q = p;
    let moved <- b;
    let _ = (q, moved);
}
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn const_initializers_require_const_fns() {
    let output = check_source(
        r#"
fn read_runtime() -> i32 { 0 }
const fn zero() -> i32 { 0 }
static BAD: i32 = read_runtime();
static GOOD: i32 = zero();
static BASE: i32 = 1;
static DERIVED: i32 = BASE + 1;
"#,
    );
    assert_eq!(
        messages(&output),
        ["ty.initializer_not_constant", "ty.initializer_not_constant"]
    );
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-011");
    assert_eq!(arg(&output.diagnostics[0], "name"), Some("read_runtime"));
    assert_eq!(arg(&output.diagnostics[1], "name"), Some("BASE"));
}

#[test]
fn device_functions_reject_async_and_heap_types() {
    let output = check_source(
        r#"
#[device]
async fn bad_async() {}
#[device]
fn bad_alloc(n: usize) -> Vec<f32> { Vec::new() }
#[kernel]
fn bad_param(name: String) {}
"#,
    );
    assert_eq!(
        messages(&output),
        [
            "ty.device_async",
            "ty.device_heap_type",
            "ty.device_heap_type"
        ]
    );
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-013");
    assert_eq!(arg(&output.diagnostics[0], "name"), Some("bad_async"));
    assert_eq!(arg(&output.diagnostics[1], "ty"), Some("Vec<f32>"));
    assert_eq!(arg(&output.diagnostics[2], "ty"), Some("String"));
}

#[test]
fn extern_declarations_require_ffi_safe_types() {
    let output = check_source(
        r#"
#[repr(C)]
struct Mat4 { m: [f32; 16] }
extern "C" {
    fn puts(s: &str) -> i32;
    fn transform(model: *const Mat4, dt: f32) -> Mat4;
    fn sum(values: *const f32, len: usize) -> f32;
}
"#,
    );
    assert_eq!(messages(&output), ["ty.ffi_unsafe_type"]);
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-014");
    assert_eq!(arg(&output.diagnostics[0], "ty"), Some("&str"));
}

#[test]
fn repr_c_enums_with_payloads_are_reported() {
    let output = check_source(
        r#"
#[repr(C)]
enum Msg { Ping, Data(u32) }
#[repr(C)]
enum Plain { A, B }
"#,
    );
    assert_eq!(messages(&output), ["ty.ffi_unsafe_enum"]);
    assert_eq!(output.diagnostics[0].code.as_str(), "E-TY-014");
    assert_eq!(arg(&output.diagnostics[0], "name"), Some("Msg"));
}

#[test]
fn device_family_attributes_are_validated() {
    let output = check_source(
        r#"
#[kernel(family = cuda)]
fn saxpy(a: &gpu::DeviceSlice<f32>) {
    a[0] = 1.0;
}
#[device(family = metal)]
fn helper() {}
#[kernel(family = tpu)]
fn bad_family() {}
#[kernel(family = "cuda")]
fn bad_literal() {}
#[kernel]
#[device]
fn both() {}
"#,
    );
    assert_eq!(
        messages(&output),
        ["ty.device_family", "ty.device_family", "ty.device_family"]
    );
    assert!(
        output
            .diagnostics
            .iter()
            .all(|d| d.code.as_str() == "E-TY-024")
    );
    assert!(
        arg(&output.diagnostics[0], "detail")
            .unwrap()
            .contains("unknown device family")
    );
    assert!(
        arg(&output.diagnostics[1], "detail")
            .unwrap()
            .contains("expected a device family identifier")
    );
    assert!(
        arg(&output.diagnostics[2], "detail")
            .unwrap()
            .contains("cannot be combined")
    );
}

#[test]
fn device_space_rules_are_checked() {
    let output = check_source(
        r#"
#[kernel]
fn write_constant(c: &gpu::Constant<[f32; 4]>, a: &gpu::DeviceSlice<f32>) {
    a[0] = 1.0;
    c[0] = 2.0;
}
fn host_reads(a: &gpu::Buffer<f32, Device>) {
    let x = a[0];
    let _ = x;
}
fn host_shared() {
    let s = gpu::shared::<[f32; 4]>();
    let _ = s;
}
#[kernel]
fn device_shared() {
    let s = gpu::shared::<[f32; 4]>();
    let _ = s;
}
"#,
    );
    assert_eq!(
        messages(&output),
        ["ty.device_space", "ty.device_space", "ty.device_space"]
    );
    assert!(
        output
            .diagnostics
            .iter()
            .all(|d| d.code.as_str() == "E-TY-023")
    );
    assert!(
        arg(&output.diagnostics[0], "detail")
            .unwrap()
            .contains("constant memory")
    );
    assert!(
        arg(&output.diagnostics[1], "detail")
            .unwrap()
            .contains("device buffer")
    );
    assert!(
        arg(&output.diagnostics[2], "detail")
            .unwrap()
            .contains("`gpu::shared`")
    );
}

#[test]
fn host_functions_cannot_hold_shared_or_constant_references() {
    let output = check_source(
        r#"
fn hold_shared(s: &gpu::Shared<f32>) {}
fn hold_constant(c: &gpu::Constant<[f32; 4]>) {}
"#,
    );
    assert_eq!(messages(&output), ["ty.device_space", "ty.device_space"]);
    assert!(
        arg(&output.diagnostics[0], "detail")
            .unwrap()
            .contains("&gpu::Shared")
    );
    assert!(
        arg(&output.diagnostics[1], "detail")
            .unwrap()
            .contains("&gpu::Constant")
    );
}

#[test]
fn thread_builtins_are_accepted_in_device_code() {
    let output = check_source(
        r#"
#[kernel]
fn fills(out: &gpu::DeviceSlice<u32>) {
    let i = thread::global_id(0);
    let lane = thread::local_id(1);
    let block = thread::block_id(2);
    let width = thread::block_dim(0);
    let span = thread::grid_dim(0);
    thread::sync();
    thread::fence(Scope::Workgroup, Order::Relaxed);
    thread::fence(Scope::Device, Order::AcqRel);
    thread::fence(Scope::System, Order::SeqCst);
    out[i] = i + lane + block + width + span;
}
#[device]
fn barrier_helper() {
    thread::sync();
}
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn thread_builtins_reject_host_use_and_bad_arguments() {
    let output = check_source(
        r#"
fn host_ids() -> u32 { thread::global_id(0) }
#[kernel]
fn bad_axis() { let _ = thread::global_id(3); }
#[kernel]
fn bad_axis_var(axis: u32) { let _ = thread::global_id(axis); }
#[kernel]
fn bad_scope() { thread::fence(Scope::Grid, Order::AcqRel); }
#[kernel]
fn bad_order() { thread::fence(Scope::Device, Order::Sometimes); }
fn host_sync() { thread::sync(); }
"#,
    );
    assert_eq!(
        messages(&output),
        [
            "ty.device_builtin",
            "ty.device_builtin",
            "ty.device_builtin",
            "ty.device_builtin",
            "ty.device_builtin",
            "ty.device_builtin"
        ]
    );
    assert!(
        output
            .diagnostics
            .iter()
            .all(|d| d.code.as_str() == "E-TY-025")
    );
    assert!(
        arg(&output.diagnostics[0], "detail")
            .unwrap()
            .contains("device code")
    );
    assert!(
        arg(&output.diagnostics[1], "detail")
            .unwrap()
            .contains("0..=2")
    );
    assert!(
        arg(&output.diagnostics[2], "detail")
            .unwrap()
            .contains("0..=2")
    );
    assert!(
        arg(&output.diagnostics[3], "detail")
            .unwrap()
            .contains("Scope::Grid")
    );
    assert!(
        arg(&output.diagnostics[4], "detail")
            .unwrap()
            .contains("Order::Sometimes")
    );
    assert!(
        arg(&output.diagnostics[5], "detail")
            .unwrap()
            .contains("device code")
    );
}

#[test]
fn device_asm_placement_and_shape_are_checked() {
    let output = check_source(
        r#"
fn host_asm(x: u32) {
    unsafe { asm!("mov.u32 $0, $1;", out(reg) x, in(reg) x); }
}
#[kernel]
fn portable_asm(x: u32) {
    unsafe { asm!("mov.u32 $0, $1;", out(reg) x, in(reg) x); }
}
#[kernel(family = vulkan)]
fn vulkan_asm(x: u32) {
    unsafe { asm!("mov.u32 $0, $1;", out(reg) x, in(reg) x); }
}
#[kernel(family = cuda)]
fn no_unsafe_asm(x: u32) {
    asm!("mov.u32 $0, $1;", out(reg) x, in(reg) x);
}
#[kernel(family = cuda)]
fn bad_shape(x: u32) {
    unsafe { asm!(x); }
}
"#,
    );
    assert_eq!(
        messages(&output),
        [
            "ty.device_asm",
            "ty.device_asm",
            "ty.device_asm",
            "ty.device_asm",
            "ty.device_asm"
        ]
    );
    assert!(
        output
            .diagnostics
            .iter()
            .all(|d| d.code.as_str() == "E-TY-022")
    );
    assert!(
        arg(&output.diagnostics[0], "detail")
            .unwrap()
            .contains("device code")
    );
    assert!(
        arg(&output.diagnostics[1], "detail")
            .unwrap()
            .contains("family-qualified")
    );
    assert!(
        arg(&output.diagnostics[2], "detail")
            .unwrap()
            .contains("inline_asm")
    );
    assert!(
        arg(&output.diagnostics[3], "detail")
            .unwrap()
            .contains("unsafe")
    );
    assert!(
        arg(&output.diagnostics[4], "detail")
            .unwrap()
            .contains("template")
    );
}

#[test]
fn barriers_reject_thread_divergent_control_flow() {
    let output = check_source(
        r#"
#[kernel]
fn divergent_if(t: u32) {
    let id = thread::global_id(0);
    if id < t {
        thread::sync();
    }
}
#[kernel]
fn divergent_while(t: u32) {
    let mut i = thread::local_id(0);
    while i < t {
        thread::fence(Scope::Workgroup, Order::Acquire);
        i += 1;
    }
}
#[kernel]
fn divergent_local(t: u32) {
    let id = thread::local_id(0);
    let ok = id < t && id > 0;
    if ok {
        thread::sync();
    }
    let _ = ok;
}
#[kernel]
fn divergent_short_circuit(t: u32) {
    let id = thread::global_id(1);
    let ok = id < t && {
        thread::sync();
        true
    };
    let _ = ok;
}
"#,
    );
    assert_eq!(
        messages(&output),
        [
            "ty.device_builtin",
            "ty.device_builtin",
            "ty.device_builtin",
            "ty.device_builtin"
        ]
    );
    assert!(
        output
            .diagnostics
            .iter()
            .all(|d| d.code.as_str() == "E-TY-025")
    );
    for diagnostic in &output.diagnostics {
        assert!(
            arg(diagnostic, "detail")
                .unwrap()
                .contains("diverge across the workgroup"),
            "{:?}",
            diagnostic
        );
    }
}

#[test]
fn barriers_accept_unconditional_and_uniform_control_flow() {
    let output = check_source(
        r#"
#[kernel]
fn uniform_if(t: u32, out: &gpu::DeviceSlice<u32>) {
    if t < 4 {
        thread::sync();
    }
    for i in 0..t {
        out[i] = t;
        thread::sync();
    }
    thread::fence(Scope::Workgroup, Order::SeqCst);
}
#[kernel]
fn divergent_device_fence(t: u32) {
    let id = thread::global_id(0);
    if id < t {
        thread::fence(Scope::Device, Order::Release);
        thread::fence(Scope::System, Order::AcqRel);
    }
}
#[kernel]
fn workgroup_uniform_builtins(t: u32) {
    // Workgroup indices and launch dimensions are uniform across one
    // workgroup, so barriers under them cannot diverge in scope.
    let block = thread::block_id(0);
    if block < t {
        thread::sync();
    }
    let span = thread::grid_dim(1);
    let ok = span < t && {
        thread::sync();
        true
    };
    let _ = ok;
    let mut stride = thread::block_dim(0) / 2;
    while stride > 0 {
        thread::sync();
        stride = stride / 2;
    }
}
"#,
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

fn proc_chain_source(count: usize) -> String {
    let mut src = String::from("struct W<T> { v: T }\nproc r0(x: u8) -> u8 { x }\n");
    for k in 1..count {
        src.push_str(&format!("proc r{k}(x) {{ W {{ v: r{}(x) }} }}\n", k - 1));
    }
    src
}

#[test]
fn copy_struct_chain_of_forty_seven_is_accepted_without_overflow() {
    let mut src = String::from("#[derive(Copy)] struct W0 { v: u8 }\n");
    for k in 1..47 {
        src.push_str(&format!(
            "#[derive(Copy)] struct W{k} {{ v: W{} }}\n",
            k - 1
        ));
    }
    src.push_str(&format!(
        "fn probe(w: W46) -> u8 {{ w{} }}\nfn same<T>(a: T, b: T) {{ let _ = a; let _ = b; }}\nfn eq(w: W46, z: W46) {{ same(w, z); }}\n",
        ".v".repeat(47)
    ));
    let output = check_source(&src);
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn proc_chain_past_the_depth_limit_reports_type_depth() {
    let output = check_source(&proc_chain_source(140));
    assert!(
        messages(&output).contains(&"ty.type_depth_limit"),
        "{:?}",
        messages(&output)
    );
}

#[test]
fn proc_chain_within_the_depth_limit_is_accepted() {
    let output = check_source(&proc_chain_source(120));
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn nonrecursive_thirteen_level_type_dag_is_accepted() {
    let mut src = String::from("struct S0 { v: u8 }\n");
    for k in 1..13 {
        src.push_str(&format!("struct S{k} {{ v: S{} }}\n", k - 1));
    }
    let mut nested = String::from("u8");
    for _ in 0..13 {
        nested = format!("W<{nested}>");
    }
    src.push_str(&format!(
        "struct W<T> {{ v: T }}\nfn probe(w: {nested}) -> u8 {{ w{} }}\nfn chain(s: S12) -> u8 {{ s{} }}\nfn use_it(x: {nested}, s: S12) {{ let y = probe(x); let _ = y; let z = chain(s); let _ = z; }}\n",
        ".v".repeat(13),
        ".v".repeat(13)
    ));
    let output = check_source(&src);
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}
