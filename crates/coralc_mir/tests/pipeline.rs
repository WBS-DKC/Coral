//! End-to-end tests for HIR-to-MIR lowering, verification and dumping.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use coralc_ast::expressions::BinaryOpKind;
use coralc_diag::Severity;
use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::{expand, hir};
use coralc_lexer::lex;
use coralc_mir::{Callee, Operand, Rvalue, StatementKind, Storage, Terminator, TerminatorKind};
use coralc_span::{FileId, SourceMap, Span};
use coralc_typeck::{ConstArgTy, LocalDefId, Ty, UintTy, check_crate};

type Compiled = (Vec<coralc_mir::Body>, BTreeMap<LocalDefId, String>);

/// Runs the front end and MIR construction; `None` means a stage rejected the
/// source or the type checker reported errors, mirroring the driver.
fn try_compile(text: &str) -> Option<Compiled> {
    let mut map = SourceMap::new();
    let id = map.add_file("mir-test.coral", text);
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
    Some((
        coralc_mir::build(&lowered.krate, &checked, source),
        checked.def_names,
    ))
}

const REPRESENTATIVE: &str = r#"
#[derive(Clone)]
struct Frame {
    pixels: Vec<u8>,
    timestamp: u64,
}

struct Point {
    x: i32,
    y: i32,
}

fn forward(p: Point) -> i32 {
    p.x + p.y
}

fn clamp01(x: f32) -> f32 {
    if x < 0.0 { 0.0 } else if x > 1.0 { 1.0 } else { x }
}

fn adjust(flag: bool) -> i32 {
    let mut total = 0i32;
    let mut i = 0i32;
    while i < 4 {
        total = total + i;
        i = i + 1;
    }
    if flag {
        total = total ** 2;
    }
    total
}

fn main() {
    let p = Point { x: 1, y: 2 };
    let q = p;
    let sum = forward(q);
    let f1 = Frame { pixels: vec![0u8; 4], timestamp: 0 };
    let f2 = f1;
    let f3 <- f2;
    let px <- f3.pixels;
    let first = px[0];
    let arr = [1i32, 2, 3];
    let second = arr[1];
    let zeros = [0u8; 4];
    let wide = sum as i64;
}
"#;

#[test]
fn mir_dump_matches_snapshot() {
    let (bodies, def_names) = try_compile(REPRESENTATIVE).expect("representative source compiles");
    for body in &bodies {
        let errors = coralc_mir::verify(body);
        assert!(errors.is_empty(), "body {} failed: {errors:?}", body.name);
    }
    insta::assert_snapshot!(coralc_mir::dump(&bodies, &def_names));
}

/// Lowers `let m: [u8; N] = [0u8; N];` for two sizes and checks the repeat stays
/// one folded node regardless of the length.
#[test]
fn array_repeat_lowers_to_one_folded_node() {
    for length in [1024_usize, 65536] {
        let text = format!("fn main() {{ let m: [u8; {length}] = [0u8; {length}]; }}");
        let started = Instant::now();
        let (bodies, _) = try_compile(&text).expect("array repeat lowers");
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(800),
            "{length} elements lowered in {elapsed:?}"
        );
        let body = bodies
            .iter()
            .find(|body| body.name == "main")
            .expect("main body");
        let errors = coralc_mir::verify(body);
        assert!(errors.is_empty(), "body failed: {errors:?}");
        let statements = body
            .blocks
            .iter()
            .map(|block| block.statements.len())
            .sum::<usize>();
        let repeats = body
            .blocks
            .iter()
            .flat_map(|block| &block.statements)
            .filter(|statement| {
                matches!(
                    &statement.kind,
                    StatementKind::Assign(_, Rvalue::Repeat(_, count))
                        if count == &length.to_string()
                )
            })
            .count();
        assert_eq!(repeats, 1, "expected one folded repeat node");
        assert!(
            statements <= 8,
            "per-element lowering produced {statements} statements for {length} elements"
        );
    }
}

/// A count naming a `const` item folds to its value instead of staying opaque.
#[test]
fn repeat_count_folds_constant_item_length() {
    let (bodies, def_names) = try_compile(
        "const N: usize = 6;\nfn main() { let m = [0u8; N]; }\nfn six() -> usize { N }",
    )
    .expect("constant count lowers");
    let dump = coralc_mir::dump(&bodies, &def_names);
    assert!(dump.contains("repeat const 0u8 x 6"), "{dump}");
}

/// The annotation's length stays on the lowered local, so a construction that
/// disagrees with it is caught instead of silently accepted.
#[test]
fn declared_array_length_is_kept_on_the_local() {
    let (bodies, _) =
        try_compile("fn main() { let m: [u8; 3] = [0u8; 3]; }").expect("matching lengths lower");
    let body = bodies
        .iter()
        .find(|body| body.name == "main")
        .expect("main body");
    let declared = body
        .locals
        .iter()
        .find(|local| local.name.as_deref() == Some("m"))
        .expect("local m");
    assert!(
        matches!(&declared.ty, Ty::Array(_, ConstArgTy::Literal(text)) if text == "3"),
        "{:?}",
        declared.ty
    );
    assert!(coralc_mir::verify(body).is_empty());
}

#[test]
fn verifier_reports_array_length_mismatch() {
    let span = Span::new(FileId::new(0), 0, 0);
    let array = |length: &str| {
        Ty::Array(
            Box::new(Ty::Uint(UintTy::U8)),
            ConstArgTy::Literal(length.to_owned()),
        )
    };
    let body = |count: &str| {
        assemble(
            span,
            vec![
                declarator(Ty::Unit, Storage::Return, span),
                declarator(array("3"), Storage::Local, span),
            ],
            vec![ended(
                vec![
                    statement(StatementKind::StorageLive(1), span),
                    statement(
                        StatementKind::Assign(
                            coralc_mir::Place::local(1),
                            Rvalue::Repeat(Operand::Constant("0".to_owned()), count.to_owned()),
                        ),
                        span,
                    ),
                ],
                TerminatorKind::Return,
                span,
            )],
        )
    };
    assert!(
        coralc_mir::verify(&body("3")).is_empty(),
        "matching lengths are accepted"
    );
    let errors = coralc_mir::verify(&body("4"));
    assert_eq!(errors.len(), 1, "errors: {errors:?}");
    assert!(
        errors[0].message.contains("declares an array of 3"),
        "{errors:?}"
    );
    let aggregate = assemble(
        span,
        vec![
            declarator(Ty::Unit, Storage::Return, span),
            declarator(array("3"), Storage::Local, span),
        ],
        vec![ended(
            vec![
                statement(StatementKind::StorageLive(1), span),
                statement(
                    StatementKind::Assign(
                        coralc_mir::Place::local(1),
                        Rvalue::Aggregate(
                            coralc_mir::AggregateKind::Array,
                            (0..4).map(|_| Operand::Constant("0".to_owned())).collect(),
                        ),
                    ),
                    span,
                ),
            ],
            TerminatorKind::Return,
            span,
        )],
    );
    let errors = coralc_mir::verify(&aggregate);
    assert_eq!(errors.len(), 1, "errors: {errors:?}");
}

/// Every lowered body keeps parameters at locals `1..=arg_count`, and every call
/// of a known callee passes exactly that many operands.
#[test]
fn lowered_calls_keep_the_parameter_slot_convention() {
    let sources = [
        REPRESENTATIVE,
        "fn helper(a: i32) -> i32 { a }\nfn apply(g: fn(i32) -> i32, v: i32) -> i32 { 1 }\n\
         fn main() { let z = apply(helper, 4); let w = helper(z); }",
    ];
    for text in sources {
        let (bodies, _) = try_compile(text).expect("source lowers");
        for body in &bodies {
            let params = body
                .locals
                .iter()
                .skip(1)
                .take_while(|local| local.storage == Storage::Param)
                .count();
            assert_eq!(body.arg_count, params, "body {}", body.name);
            assert_eq!(body.param_flags.len(), params, "body {}", body.name);
        }
        for body in &bodies {
            for block in &body.blocks {
                let Some(Terminator {
                    kind: TerminatorKind::Call { callee, args, .. },
                    ..
                }) = &block.terminator
                else {
                    continue;
                };
                let Callee::Function { name, .. } = callee else {
                    continue;
                };
                let Some(callee) = bodies.iter().find(|callee| &callee.name == name) else {
                    continue;
                };
                assert_eq!(
                    args.len(),
                    callee.arg_count,
                    "call of {name} in {} shifts the parameter slots",
                    body.name
                );
            }
        }
    }
}

#[test]
fn corpus_examples_lower_and_verify() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("coralc_parser")
        .join("tests")
        .join("corpus")
        .join("examples");
    let mut files: Vec<_> = fs::read_dir(&root)
        .expect("examples directory")
        .map(|entry| entry.expect("directory entry").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "coral")
        })
        .collect();
    files.sort();
    assert!(files.len() >= 30, "corpus shrank unexpectedly: {files:?}");
    let mut compiled = 0;
    for path in &files {
        let text = fs::read_to_string(path).expect("read example");
        let Some((bodies, def_names)) = try_compile(&text) else {
            continue;
        };
        compiled += 1;
        for body in &bodies {
            let errors: Vec<String> = coralc_mir::verify(body)
                .into_iter()
                // Calls through a function value cannot name their callee here,
                // so they are reported on purpose; anything else is a defect.
                .filter(|error| !error.message.contains("indirect call of"))
                .map(|error| error.to_string())
                .collect();
            assert!(
                errors.is_empty(),
                "{}: body {} failed: {errors:?}",
                path.display(),
                body.name
            );
        }
        let dump = coralc_mir::dump(&bodies, &def_names);
        assert_eq!(
            dump,
            coralc_mir::dump(&bodies, &def_names),
            "{}: dump is not deterministic",
            path.display()
        );
        assert!(
            !dump.contains(&root.to_string_lossy().into_owned()),
            "{}: dump leaked an absolute path",
            path.display()
        );
    }
    assert!(
        compiled >= 30,
        "expected most examples to lower, got {compiled}"
    );
}

#[test]
fn verifier_reports_structural_defects() {
    let span = Span::new(FileId::new(0), 0, 0);
    let body = coralc_mir::Body {
        hir: hir::HirId::new(0),
        name: "broken".to_owned(),
        module: Vec::new(),
        span,
        locals: vec![coralc_mir::LocalDecl {
            ty: coralc_typeck::Ty::Unit,
            name: None,
            mutable: false,
            storage: Storage::Return,
            drop_kind: coralc_mir::DropKind::Copy,
            span,
        }],
        blocks: vec![coralc_mir::BasicBlock {
            statements: vec![coralc_mir::Statement {
                kind: StatementKind::StorageLive(3),
                span,
            }],
            terminator: Some(Terminator {
                kind: TerminatorKind::Goto(7),
                span,
            }),
        }],
        is_async: false,
        arg_count: 0,
        return_local: 0,
        param_flags: Vec::new(),
    };
    let errors = coralc_mir::verify(&body);
    assert_eq!(errors.len(), 2, "errors: {errors:?}");
    assert!(errors[0].message.contains("local _3"), "{errors:?}");
    assert!(errors[1].message.contains("bb7"), "{errors:?}");
}

fn declarator(ty: coralc_typeck::Ty, storage: Storage, span: Span) -> coralc_mir::LocalDecl {
    coralc_mir::LocalDecl {
        ty,
        name: None,
        mutable: true,
        storage,
        drop_kind: coralc_mir::DropKind::Copy,
        span,
    }
}

fn statement(kind: StatementKind, span: Span) -> coralc_mir::Statement {
    coralc_mir::Statement { kind, span }
}

fn ended(
    statements: Vec<coralc_mir::Statement>,
    kind: TerminatorKind,
    span: Span,
) -> coralc_mir::BasicBlock {
    coralc_mir::BasicBlock {
        statements,
        terminator: Some(Terminator { kind, span }),
    }
}

fn assemble(
    span: Span,
    locals: Vec<coralc_mir::LocalDecl>,
    blocks: Vec<coralc_mir::BasicBlock>,
) -> coralc_mir::Body {
    coralc_mir::Body {
        hir: hir::HirId::new(0),
        name: "synthetic".to_owned(),
        module: Vec::new(),
        span,
        locals,
        blocks,
        is_async: false,
        arg_count: 0,
        return_local: 0,
        param_flags: Vec::new(),
    }
}

fn copy_into_temp(local: usize, span: Span) -> coralc_mir::Statement {
    statement(
        StatementKind::Assign(
            coralc_mir::Place::local(2),
            Rvalue::Use(Operand::Copy(coralc_mir::Place::local(local))),
        ),
        span,
    )
}

#[test]
fn verifier_requires_dominating_storage_live() {
    let span = Span::new(FileId::new(0), 0, 0);
    let body = assemble(
        span,
        vec![
            declarator(coralc_typeck::Ty::Unit, Storage::Return, span),
            declarator(coralc_typeck::Ty::Unit, Storage::Local, span),
        ],
        vec![ended(
            vec![statement(
                StatementKind::Assign(
                    coralc_mir::Place::local(1),
                    Rvalue::Use(Operand::Constant("0".to_owned())),
                ),
                span,
            )],
            TerminatorKind::Return,
            span,
        )],
    );
    let errors = coralc_mir::verify(&body);
    assert_eq!(errors.len(), 1, "errors: {errors:?}");
    assert!(
        errors[0].message.contains("local _1")
            && errors[0].message.contains("dominating StorageLive"),
        "{errors:?}"
    );
}

#[test]
fn verifier_reports_use_before_initialization() {
    let span = Span::new(FileId::new(0), 0, 0);
    let body = assemble(
        span,
        vec![
            declarator(coralc_typeck::Ty::Unit, Storage::Return, span),
            declarator(coralc_typeck::Ty::Unit, Storage::Local, span),
            declarator(coralc_typeck::Ty::Unit, Storage::Temp, span),
        ],
        vec![ended(
            vec![
                statement(StatementKind::StorageLive(1), span),
                copy_into_temp(1, span),
            ],
            TerminatorKind::Return,
            span,
        )],
    );
    let errors = coralc_mir::verify(&body);
    assert_eq!(errors.len(), 1, "errors: {errors:?}");
    assert!(
        errors[0].message.contains("local _1") && errors[0].message.contains("uninitialized"),
        "{errors:?}"
    );
}

#[test]
fn verifier_reports_reads_after_a_whole_local_move() {
    let span = Span::new(FileId::new(0), 0, 0);
    let body = assemble(
        span,
        vec![
            declarator(coralc_typeck::Ty::Unit, Storage::Return, span),
            declarator(coralc_typeck::Ty::Unit, Storage::Local, span),
            declarator(coralc_typeck::Ty::Unit, Storage::Temp, span),
        ],
        vec![ended(
            vec![
                statement(StatementKind::StorageLive(1), span),
                statement(
                    StatementKind::Assign(
                        coralc_mir::Place::local(1),
                        Rvalue::Use(Operand::Constant("1".to_owned())),
                    ),
                    span,
                ),
                statement(
                    StatementKind::Assign(
                        coralc_mir::Place::local(2),
                        Rvalue::Move(coralc_mir::Place::local(1)),
                    ),
                    span,
                ),
                copy_into_temp(1, span),
            ],
            TerminatorKind::Return,
            span,
        )],
    );
    let errors = coralc_mir::verify(&body);
    assert_eq!(errors.len(), 1, "errors: {errors:?}");
    assert!(
        errors[0].message.contains("local _1") && errors[0].message.contains("uninitialized"),
        "{errors:?}"
    );
}

#[test]
fn definite_initialization_intersects_branches() {
    let span = Span::new(FileId::new(0), 0, 0);
    let locals = || {
        vec![
            declarator(coralc_typeck::Ty::Unit, Storage::Return, span),
            declarator(coralc_typeck::Ty::Unit, Storage::Local, span),
            declarator(coralc_typeck::Ty::Bool, Storage::Param, span),
            declarator(coralc_typeck::Ty::Unit, Storage::Temp, span),
        ]
    };
    let init_assign = |value: &str| {
        statement(
            StatementKind::Assign(
                coralc_mir::Place::local(1),
                Rvalue::Use(Operand::Constant(value.to_owned())),
            ),
            span,
        )
    };
    let switch = || TerminatorKind::SwitchInt {
        operand: Operand::Copy(coralc_mir::Place::local(2)),
        targets: vec![(0, 2)],
        otherwise: 1,
    };
    let read = || {
        statement(
            StatementKind::Assign(
                coralc_mir::Place::local(0),
                Rvalue::Use(Operand::Copy(coralc_mir::Place::local(1))),
            ),
            span,
        )
    };
    let both = assemble(
        span,
        locals(),
        vec![
            ended(
                vec![statement(StatementKind::StorageLive(1), span)],
                switch(),
                span,
            ),
            ended(vec![init_assign("1")], TerminatorKind::Goto(3), span),
            ended(vec![init_assign("2")], TerminatorKind::Goto(3), span),
            ended(vec![read()], TerminatorKind::Return, span),
        ],
    );
    assert!(
        coralc_mir::verify(&both).is_empty(),
        "both arms initialize: {:?}",
        coralc_mir::verify(&both)
    );
    let one_sided = assemble(
        span,
        locals(),
        vec![
            ended(
                vec![statement(StatementKind::StorageLive(1), span)],
                switch(),
                span,
            ),
            ended(vec![init_assign("1")], TerminatorKind::Goto(3), span),
            ended(Vec::new(), TerminatorKind::Goto(3), span),
            ended(vec![read()], TerminatorKind::Return, span),
        ],
    );
    let errors = coralc_mir::verify(&one_sided);
    assert_eq!(errors.len(), 1, "errors: {errors:?}");
    assert!(
        errors[0].message.contains("local _1") && errors[0].message.contains("uninitialized"),
        "{errors:?}"
    );
}

fn body<'a>(bodies: &'a [coralc_mir::Body], name: &str) -> &'a coralc_mir::Body {
    bodies
        .iter()
        .find(|body| body.name == name)
        .unwrap_or_else(|| panic!("body {name} is missing"))
}

fn block_with_constant(body: &coralc_mir::Body, text: &str) -> usize {
    body.blocks
        .iter()
        .position(|block| {
            block
                .statements
                .iter()
                .any(|statement| match &statement.kind {
                    StatementKind::Assign(_, Rvalue::BinaryOp(_, left, right)) => {
                        matches!(left, Operand::Constant(value) if value == text)
                            || matches!(right, Operand::Constant(value) if value == text)
                    }
                    _ => false,
                })
        })
        .unwrap_or_else(|| panic!("no comparison against {text}"))
}

fn switch_otherwise(body: &coralc_mir::Body, index: usize) -> usize {
    match &body.blocks[index].terminator {
        Some(Terminator {
            kind: TerminatorKind::SwitchInt { otherwise, .. },
            ..
        }) => *otherwise,
        other => panic!("bb{index} does not end in a switch: {other:?}"),
    }
}

const LITERAL_MATCH: &str = r#"
fn classify(n: i32) -> i32 {
    match n {
        0 => 10,
        1 | 2 => 20,
        3..=9 => 30,
        _ => 40,
    }
}
"#;

#[test]
fn match_lowers_ordered_literal_or_and_range_tests() {
    let (bodies, def_names) = try_compile(LITERAL_MATCH).expect("literal match compiles");
    let classify = body(&bodies, "classify");
    assert!(coralc_mir::verify(classify).is_empty());
    let dump = coralc_mir::dump_body(classify, &def_names);
    for expected in [
        "binary Eq(copy _1, const 0)",
        "binary Eq(copy _1, const 1)",
        "binary Eq(copy _1, const 2)",
        "binary Ge(copy _1, const 3)",
        "binary Le(copy _1, const 9)",
        "intrinsic core::panic",
        "unreachable",
    ] {
        assert!(dump.contains(expected), "missing `{expected}` in:\n{dump}");
    }
    assert!(
        dump.matches("switchInt").count() >= 5,
        "expected one switch per literal, or-alternative and range bound:\n{dump}"
    );
    let result = classify
        .locals
        .iter()
        .position(|local| {
            local.storage == Storage::Temp && matches!(local.ty, coralc_typeck::Ty::Int(_))
        })
        .expect("match result temp");
    let result_place = format!("_{result} = ");
    assert!(
        dump.matches(&result_place).count() >= 4,
        "each arm must assign the join result:\n{dump}"
    );
}

const GUARD_MATCH: &str = r#"
fn total(pair: (i32, i32)) -> i32 {
    match pair {
        (0, y) => y,
        (x, 0) if x > 5 => x,
        (x, y) => x + y,
    }
}
"#;

#[test]
fn match_binds_tuple_fields_and_evaluates_guards() {
    let (bodies, def_names) = try_compile(GUARD_MATCH).expect("guarded match compiles");
    let total = body(&bodies, "total");
    assert!(coralc_mir::verify(total).is_empty());
    let dump = coralc_mir::dump_body(total, &def_names);
    for expected in [
        "binary Eq(copy _1.0, const 0)",
        "binary Eq(copy _1.1, const 0)",
        "binary Gt(copy _",
        "const 5",
        "i32 x local",
        "i32 y local",
        "binary Add(",
    ] {
        assert!(dump.contains(expected), "missing `{expected}` in:\n{dump}");
    }
}

const ENUM_MATCH: &str = r#"
enum Shape {
    Point,
    Line(i32),
    Rect {
        w: i32,
        h: i32,
    },
}

fn area(s: Shape) -> i32 {
    match s {
        Shape::Point => 0,
        Shape::Line(len) => 1,
        Shape::Rect { w, h } => 2,
    }
}
"#;

#[test]
fn match_resolves_enum_variants_by_discriminant() {
    let (bodies, def_names) = try_compile(ENUM_MATCH).expect("enum match compiles");
    let area = body(&bodies, "area");
    assert!(coralc_mir::verify(area).is_empty());
    let dump = coralc_mir::dump_body(area, &def_names);
    assert_eq!(
        dump.matches("discriminant _1").count(),
        3,
        "one discriminant read per variant test:\n{dump}"
    );
    for expected in [
        "0: bb",
        "1: bb",
        "2: bb",
        " as #1.0",
        " as #2.w",
        " as #2.h",
        "intrinsic core::panic",
    ] {
        assert!(dump.contains(expected), "missing `{expected}` in:\n{dump}");
    }
}

const CONTROL_FLOW: &str = r#"
fn scan(n: i32) -> i32 {
    let mut total = 0i32;
    for i in 0..n {
        if i == 3 {
            continue;
        }
        if i == 7 {
            break;
        }
        total = total + i;
    }
    total
}
"#;

#[test]
fn range_for_lowers_to_counted_loop_with_break_and_continue() {
    let (bodies, _) = try_compile(CONTROL_FLOW).expect("control flow source compiles");
    let scan = body(&bodies, "scan");
    assert!(coralc_mir::verify(scan).is_empty());
    let step = scan
        .blocks
        .iter()
        .position(|block| {
            block.statements.iter().any(|statement| {
                matches!(
                    &statement.kind,
                    StatementKind::Assign(_, Rvalue::BinaryOp(BinaryOpKind::Add, _, Operand::Constant(text)))
                        if text == "1"
                )
            })
        })
        .expect("step block incrementing the cursor");
    let (header, exit) = scan
        .blocks
        .iter()
        .enumerate()
        .find_map(|(index, block)| match &block.terminator {
            Some(Terminator {
                kind:
                    TerminatorKind::SwitchInt {
                        targets, otherwise, ..
                    },
                ..
            }) if targets.len() == 1 && targets[0].0 == 0 && *otherwise == index + 1 => {
                Some((index, targets[0].1))
            }
            _ => None,
        })
        .expect("loop header comparing cursor and limit");
    assert_eq!(header, 1);
    assert_eq!(step, header + 2);
    assert!(exit > step);
    assert!(
        matches!(&scan.blocks[step].terminator, Some(Terminator { kind: TerminatorKind::Goto(target), .. }) if *target == header),
        "the step block must loop back to the header"
    );
    assert!(
        scan.blocks[header]
            .statements
            .iter()
            .any(|statement| matches!(
                &statement.kind,
                StatementKind::Assign(_, Rvalue::BinaryOp(BinaryOpKind::Lt, _, _))
            )),
        "the header must compare the cursor with the exclusive limit"
    );
    let then_block = switch_otherwise(scan, block_with_constant(scan, "3"));
    assert!(
        matches!(&scan.blocks[then_block].terminator, Some(Terminator { kind: TerminatorKind::Goto(target), .. }) if *target == step),
        "continue must jump to the step block"
    );
    let then_block = switch_otherwise(scan, block_with_constant(scan, "7"));
    assert!(
        matches!(&scan.blocks[then_block].terminator, Some(Terminator { kind: TerminatorKind::Goto(target), .. }) if *target == exit),
        "break must jump to the exit block"
    );
}

const UNSUPPORTED_FOR: &str = r#"
fn fallback(items: [i32; 3], n: i32) -> i32 {
    let mut total = 0i32;
    for _ in items {
        total = total + 1;
    }
    for (a, b) in 0..n {
        let _ = (a, b);
    }
    total
}
"#;

#[test]
fn for_over_other_iterators_stays_a_typed_nop() {
    let (bodies, def_names) = try_compile(UNSUPPORTED_FOR).expect("fallback source compiles");
    let fallback = body(&bodies, "fallback");
    assert!(coralc_mir::verify(fallback).is_empty());
    let dump = coralc_mir::dump_body(fallback, &def_names);
    assert!(
        dump.matches("nop").count() >= 2,
        "both loops must fall back to typed Nops:\n{dump}"
    );
}

const MATCH_AND_FOR: &str = r#"
enum Token {
    Word,
    Number(i32),
}

fn size(t: Token, n: i32) -> i32 {
    let base = match t {
        Token::Word => 1,
        Token::Number(count) => 2,
    };
    let mut total = 0i32;
    for i in 0..n {
        if i == base {
            continue;
        }
        total = total + i;
    }
    total
}
"#;

#[test]
fn match_and_for_dump_matches_snapshot() {
    let (bodies, def_names) = try_compile(MATCH_AND_FOR).expect("match and for source compiles");
    for body in &bodies {
        let errors = coralc_mir::verify(body);
        assert!(errors.is_empty(), "body {} failed: {errors:?}", body.name);
    }
    insta::assert_snapshot!(coralc_mir::dump(&bodies, &def_names));
}

const DROP_PATHS: &str = r#"
struct Buffer {
    data: Vec<u8>,
    label: i64,
}

fn consume(b: Buffer) -> i64 {
    b.label
}

fn drop_paths(flag: bool) -> i64 {
    let first = Buffer { data: vec![0u8; 4], label: 1 };
    let second = Buffer { data: vec![0u8; 8], label: 2 };
    let moved <- first;
    let value = consume(<- moved);
    if flag {
        let partial <- second.data;
        let byte = partial[0];
    }
    value
}
"#;

#[test]
fn drop_flags_guard_scope_exits_and_moves_clear_them() {
    let (bodies, def_names) = try_compile(DROP_PATHS).expect("drop source compiles");
    for body in &bodies {
        assert!(
            coralc_mir::verify(body).is_empty(),
            "body {} failed: {:?}",
            body.name,
            coralc_mir::verify(body)
        );
    }
    let dump = coralc_mir::dump(&bodies, &def_names);
    for expected in [
        "storage_live(_",
        "storage_dead(_",
        "= drop_flag #",
        "drop _",
        "set_drop_flag 0 = true",
        "set_drop_flag 0 = false",
        "set_drop_flag 1 = false",
        "set_drop_flag 2 = false",
    ] {
        assert!(dump.contains(expected), "missing `{expected}` in:\n{dump}");
    }
    assert_eq!(
        dump.matches("drop _").count(),
        5,
        "every tracked local (`first`, `second`, `moved`, `partial` and the \
         parameter `b`) gets exactly one guarded drop site:\n{dump}"
    );
}

const DROP_EXITS: &str = r#"
struct Buffer {
    data: Vec<u8>,
    label: i64,
}

fn early(flag: bool) -> i64 {
    let held = Buffer { data: vec![0u8; 1], label: 9 };
    if flag {
        return held.label;
    }
    held.label
}

fn break_drops(flag: bool) -> i64 {
    let mut total = 0i64;
    for i in 0..5 {
        let scratch = Buffer { data: vec![0u8; 2], label: 1 };
        if flag {
            break;
        }
        total = total + scratch.label;
    }
    total
}
"#;

#[test]
fn return_and_break_drop_active_locals() {
    let (bodies, def_names) = try_compile(DROP_EXITS).expect("exit drop source compiles");
    for body in &bodies {
        assert!(
            coralc_mir::verify(body).is_empty(),
            "body {} failed: {:?}",
            body.name,
            coralc_mir::verify(body)
        );
    }
    let early = body(&bodies, "early");
    let early_dump = coralc_mir::dump_body(early, &def_names);
    assert_eq!(
        early_dump.matches("drop _").count(),
        2,
        "one drop on the early return path and one at function end:\n{early_dump}"
    );
    let break_drops = body(&bodies, "break_drops");
    let break_dump = coralc_mir::dump_body(break_drops, &def_names);
    assert_eq!(
        break_dump.matches("drop _").count(),
        2,
        "one drop on the break path and one at loop-body end:\n{break_dump}"
    );
}

const CLOSURES: &str = r#"
struct Buffer {
    data: Vec<u8>,
    label: i64,
}

fn borrows() -> i64 {
    let mut counter = 1i64;
    let step = 2i64;
    let add = |x: i64| x + step;
    let bump = || counter = counter + 1;
    counter
}

fn moves() -> i64 {
    let buffer = Buffer { data: vec![0u8; 2], label: 3 };
    let take = move || buffer.label;
    let total = 0i64;
    total
}
"#;

const INDIRECT_CALLS: &str = r#"
fn scale(v: i32) -> i32 {
    v * 3
}

fn captured() -> i32 {
    let k = 5i32;
    let f = |x: i32| x + k;
    f(1)
}

fn from_item() -> i32 {
    let g = scale;
    g(2)
}

fn anonymous() -> i32 {
    (|x: i32| x + 1)(3)
}

fn direct() -> i32 {
    scale(4)
}
"#;

/// A call through a function value cannot carry the closure environment in this
/// MIR model, so it is marked and rejected rather than lowered to a bare symbol.
#[test]
fn indirect_calls_of_function_values_fail_loudly() {
    let (bodies, def_names) = try_compile(INDIRECT_CALLS).expect("indirect source compiles");
    for name in ["captured", "from_item", "anonymous"] {
        let errors = coralc_mir::verify(body(&bodies, name));
        assert_eq!(
            errors.len(),
            1,
            "body {name} should be rejected: {errors:?}"
        );
        assert!(
            errors[0].message.contains("indirect call of")
                && errors[0].message.contains("captured environment"),
            "body {name}: {:?}",
            errors[0].message
        );
    }
    let dump = coralc_mir::dump_body(body(&bodies, "captured"), &def_names);
    assert!(
        dump.contains("aggregate closure ["),
        "the environment is still built:\n{dump}"
    );
    assert!(
        dump.contains("call extern <indirect:f(const 1)"),
        "the callee keeps its source name and its argument slots:\n{dump}"
    );
    let captured = body(&bodies, "captured");
    let args = captured
        .blocks
        .iter()
        .filter_map(|block| match &block.terminator {
            Some(Terminator {
                kind: TerminatorKind::Call { callee, args, .. },
                ..
            }) if callee.as_indirect().is_some() => Some(args.len()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(args, vec![1], "the marked call keeps the written arguments");
    assert!(
        coralc_mir::verify(body(&bodies, "direct")).is_empty(),
        "a call of an item stays a plain direct call"
    );
    let direct = coralc_mir::dump_body(body(&bodies, "direct"), &def_names);
    assert!(direct.contains("call fn scale("), "{direct}");
}

/// The marker only labels callees the builder cannot name; opaque imports keep
/// their plain external symbol.
#[test]
fn indirect_callee_marker_is_recognisable() {
    assert_eq!(coralc_mir::Callee::indirect("f").as_indirect(), Some("f"));
    for callee in [
        coralc_mir::Callee::External("libc::puts".to_owned()),
        coralc_mir::Callee::Method("push".to_owned()),
        coralc_mir::Callee::Intrinsic("print::print".to_owned()),
        coralc_mir::Callee::Function {
            module: Vec::new(),
            name: "scale".to_owned(),
            type_args: Vec::new(),
            params: None,
        },
    ] {
        assert_eq!(callee.as_indirect(), None, "{callee:?}");
    }
}

#[test]
fn closures_lower_to_capture_aggregates_and_anonymous_bodies() {
    let (bodies, def_names) = try_compile(CLOSURES).expect("closure source compiles");
    for body in &bodies {
        let errors = coralc_mir::verify(body);
        assert!(errors.is_empty(), "body {} failed: {errors:?}", body.name);
    }
    let names: Vec<&str> = bodies.iter().map(|body| body.name.as_str()).collect();
    for expected in [
        "borrows",
        "borrows::{closure#0}",
        "borrows::{closure#1}",
        "moves",
        "moves::{closure#0}",
    ] {
        assert!(
            names.contains(&expected),
            "missing body `{expected}` in {names:?}"
        );
    }
    let borrows = coralc_mir::dump_body(body(&bodies, "borrows"), &def_names);
    assert!(
        borrows.contains("aggregate closure ["),
        "the closure value is an environment aggregate:\n{borrows}"
    );
    assert!(
        borrows.contains("ref shared _"),
        "`step` is captured by shared reference:\n{borrows}"
    );
    assert!(
        borrows.contains("ref mut _"),
        "`counter` is captured by mutable reference:\n{borrows}"
    );
    let moves = coralc_mir::dump_body(body(&bodies, "moves"), &def_names);
    assert!(
        moves.contains("aggregate closure [move _"),
        "the non-Copy buffer is moved into the environment:\n{moves}"
    );
    let taken = coralc_mir::dump_body(body(&bodies, "moves::{closure#0}"), &def_names);
    assert!(
        taken.contains("buffer"),
        "the anonymous body binds the capture under its original name:\n{taken}"
    );
}

const PROCS: &str = r#"
struct Buffer {
    data: Vec<u8>,
    label: i64,
}

proc square(x: i32) -> i32 {
    x * x
}

proc clamp(v: i32) -> i32 {
    if v < 0 {
        return 0;
    }
    v
}

proc take(b: Buffer) -> i64 {
    b.label
}

proc bump(n) -> i32 {
    n + 1
}

fn caller(v: i32) -> i32 {
    let a = square(v);
    let b = clamp(a);
    let buf = Buffer { data: vec![0u8; 2], label: 3 };
    let c = take(<- buf);
    let d = bump(b);
    d + b + c as i32
}
"#;

#[test]
fn procs_inline_into_callers_and_leave_no_bodies() {
    let (bodies, def_names) = try_compile(PROCS).expect("proc source compiles");
    assert_eq!(
        bodies
            .iter()
            .map(|body| body.name.as_str())
            .collect::<Vec<_>>(),
        ["caller"],
        "`proc` bodies are inlined and not emitted"
    );
    let caller = body(&bodies, "caller");
    let errors = coralc_mir::verify(caller);
    assert!(errors.is_empty(), "inlined caller failed: {errors:?}");
    let dump = coralc_mir::dump_body(caller, &def_names);
    for callee in ["fn square", "fn clamp", "fn take", "fn bump"] {
        assert!(
            !dump.contains(callee),
            "`{callee}` must be inlined away:\n{dump}"
        );
    }
    assert_eq!(
        dump.matches("binary Mul").count(),
        1,
        "`square`'s body appears once:\n{dump}"
    );
    assert_eq!(
        dump.matches("binary Lt").count(),
        1,
        "`clamp`'s early-return branch appears once:\n{dump}"
    );
    assert_eq!(
        dump.matches("drop _").count(),
        2,
        "the caller's buffer and `take`'s inlined parameter each keep one guarded drop:\n{dump}"
    );
    assert!(
        dump.contains("set_drop_flag 1 = true"),
        "the inlined `Buffer` parameter gets a fresh drop flag:\n{dump}"
    );
    assert!(
        !dump.contains("?"),
        "call-site inference resolves omitted `proc` annotations:\n{dump}"
    );
}

const GENERIC_PROCS: &str = r#"
proc identity<T>(x: T) -> T {
    x
}

proc relay<T>(x: T) -> T {
    identity(x)
}

fn main() {
    let a = identity(1i32);
    let b = relay(2u8);
    let _ = a;
    let _ = b;
}
"#;

#[test]
fn generic_procs_inline_with_call_site_type_arguments() {
    let (bodies, def_names) = try_compile(GENERIC_PROCS).expect("generic proc source compiles");
    assert_eq!(
        bodies
            .iter()
            .map(|body| body.name.as_str())
            .collect::<Vec<_>>(),
        ["main"]
    );
    let main = body(&bodies, "main");
    let errors = coralc_mir::verify(main);
    assert!(
        errors.is_empty(),
        "inlined generic calls failed: {errors:?}"
    );
    let dump = coralc_mir::dump_body(main, &def_names);
    assert!(
        !dump.contains(" T "),
        "type parameters are substituted at the call site:\n{dump}"
    );
    assert!(
        dump.contains(": i32"),
        "the `i32` call keeps concrete types:\n{dump}"
    );
    assert!(
        dump.contains(": u8"),
        "the `u8` call keeps concrete types:\n{dump}"
    );
}

const INFERRED_PROCS: &str = r#"
proc square(x) {
    x * x
}

proc add1(x) {
    x + 1
}

fn main() {
    let a = square(3i32);
    let b = square(2.5);
    let c = add1(1);
    let _ = a;
    let _ = b;
    let _ = c;
}
"#;

#[test]
fn free_proc_annotations_specialize_per_call_site() {
    let (bodies, def_names) = try_compile(INFERRED_PROCS).expect("inferred proc source compiles");
    assert_eq!(
        bodies
            .iter()
            .map(|body| body.name.as_str())
            .collect::<Vec<_>>(),
        ["main"]
    );
    let main = body(&bodies, "main");
    let errors = coralc_mir::verify(main);
    assert!(errors.is_empty(), "inlined calls failed: {errors:?}");
    let dump = coralc_mir::dump_body(main, &def_names);
    assert!(
        !dump.contains("?"),
        "per-call instantiation leaves no inference variables:\n{dump}"
    );
    for local in ["i32 a local", "f64 b local", "i32 c local"] {
        assert!(
            dump.contains(local),
            "`{local}` is resolved per call:\n{dump}"
        );
    }
    assert_eq!(
        dump.matches("binary Mul").count(),
        2,
        "`square` appears once per call:\n{dump}"
    );
    assert!(
        dump.contains("f64 mut return"),
        "the `f64` instance returns `f64`:\n{dump}"
    );
    assert!(
        dump.contains("i32 mut return"),
        "the integer instances return `i32`:\n{dump}"
    );
}

const ASYNC: &str = r#"
async fn ping(x: i32) -> i32 {
    x + 1
}

async fn probe(x: i32) -> i32 {
    let a = ping(x).await;
    let b = ping(a).await;
    b
}

fn main() {
    let v = 1i32;
    let _ = v;
}
"#;

#[test]
fn async_bodies_record_ordered_suspension_states() {
    let (bodies, def_names) = try_compile(ASYNC).expect("async source compiles");
    assert_eq!(
        bodies
            .iter()
            .map(|body| body.name.as_str())
            .collect::<Vec<_>>(),
        ["ping", "probe", "main"]
    );
    assert!(body(&bodies, "ping").is_async);
    assert!(body(&bodies, "probe").is_async);
    assert!(!body(&bodies, "main").is_async);
    let probe = body(&bodies, "probe");
    let errors = coralc_mir::verify(probe);
    assert!(
        errors.is_empty(),
        "async body failed verification: {errors:?}"
    );
    let dump = coralc_mir::dump_body(probe, &def_names);
    assert!(dump.starts_with("async fn probe -> i32\n"), "{dump}");
    assert_eq!(dump.matches("await #").count(), 2, "{dump}");
    assert!(dump.contains("await #0"), "{dump}");
    assert!(dump.contains("await #1"), "{dump}");
    let ping_dump = coralc_mir::dump_body(body(&bodies, "ping"), &def_names);
    assert!(!ping_dump.contains("await #"), "{ping_dump}");
}
