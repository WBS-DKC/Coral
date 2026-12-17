//! Macro expansion tests.

use coralc_ast::expressions::{AssignOpKind, Expr, ExprKind};
use coralc_ast::items::{File, Function, ItemKind};
use coralc_ast::path::{ExprPathKind, PathIdentKind};
use coralc_ast::statements::{Block, StmtKind};
use coralc_diag::Diagnostic;
use coralc_hir::cfg::CfgSet;
use coralc_hir::expand::{ExpansionTrace, MAX_DEPTH, MAX_EXPANSIONS, expand};
use coralc_span::SourceMap;

const E35: &str = r#"macro sum_squares {
    ($($x:expr),*) => {
        let mut total = 0i64;
        $( total += ($x) * ($x); )*
        total
    };
}

fn main() {
    let total = 100i64;
    let result = sum_squares!(1, 2, 3);
    let empty = sum_squares!();
    println!("{} {} {}", result, total, empty);
}
"#;

fn expand_source(source: &str, cfg: &CfgSet) -> (File, Vec<Diagnostic>, Vec<ExpansionTrace>) {
    let mut map = SourceMap::new();
    let id = map.add_file("test.coral", source);
    let file = map.file(id).expect("registered file");
    let lexed = coralc_lexer::lex(file);
    assert!(
        !lexed.has_errors(),
        "unexpected lex errors: {:?}",
        lexed.diagnostics
    );
    let parsed = coralc_parser::parse(file, &lexed.tokens);
    assert!(
        !parsed.has_errors(),
        "unexpected parse errors: {:?}",
        parsed.diagnostics
    );
    let expanded = expand(&parsed.file, cfg, file);
    (expanded.file, expanded.diagnostics, expanded.trace)
}

fn function<'a>(file: &'a File, name: &str) -> &'a Function {
    file.kind
        .items
        .iter()
        .find_map(|item| match &item.kind {
            ItemKind::Function(function) if function.name.kind.name == name => Some(function),
            _ => None,
        })
        .expect("lowered function")
}

fn body(function: &Function) -> &Block {
    function.body.as_ref().expect("function body")
}

fn let_value(block: &Block, index: usize) -> &Expr {
    match &block.kind.statements[index].kind {
        StmtKind::Let { init, .. } => &init.value,
        other => panic!("expected let statement at {index}, found {other:?}"),
    }
}

fn messages(diagnostics: &[Diagnostic]) -> Vec<&str> {
    diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message_id.as_str())
        .collect()
}

#[test]
fn sum_squares_expands_repetition_and_keeps_hygiene() {
    let (file, diagnostics, trace) = expand_source(E35, &CfgSet::new());
    assert!(diagnostics.is_empty(), "{diagnostics:?}");

    let main = function(&file, "main");
    let block = body(main);
    assert_eq!(block.kind.statements.len(), 4);
    assert_eq!(trace.len(), 2);
    assert_eq!(trace[0].name, "sum_squares");
    assert_eq!(trace[1].name, "sum_squares");
    assert_eq!(trace[0].rule, 0);
    assert_eq!(trace[0].depth, 0);

    let ExprKind::Block(result) = &let_value(block, 1).kind else {
        panic!("expected block expansion for result");
    };
    assert_eq!(result.kind.statements.len(), 4);
    assert!(matches!(
        result.kind.statements[0].kind,
        StmtKind::Let { .. }
    ));
    for statement in &result.kind.statements[1..] {
        let StmtKind::Expr { expr, .. } = &statement.kind else {
            panic!("expected assignment statement");
        };
        assert!(matches!(
            expr.kind,
            ExprKind::Assign { ref op, .. } if op.kind == AssignOpKind::Add
        ));
    }
    let Some(tail) = &result.kind.tail else {
        panic!("expected tail expression");
    };
    assert!(matches!(tail.kind, ExprKind::Path(_)));

    let ExprKind::Block(empty) = &let_value(block, 2).kind else {
        panic!("expected block expansion for empty");
    };
    assert_eq!(empty.kind.statements.len(), 1);
    assert!(matches!(
        empty.kind.statements[0].kind,
        StmtKind::Let { .. }
    ));
}

#[test]
fn rules_are_tried_in_order() {
    let (_, diagnostics, trace) = expand_source(
        r#"macro pick {
    (1) => { 11 };
    ($x:expr) => { 22 };
}

fn main() {
    let a = pick!(1);
    let b = pick!(2);
}
"#,
        &CfgSet::new(),
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(trace.len(), 2);
    assert_eq!(trace[0].rule, 0);
    assert_eq!(trace[1].rule, 1);
}

#[test]
fn no_matching_rule_is_reported() {
    let (_, diagnostics, _) = expand_source(
        "macro only_one { (1) => { 0 }; }\nfn main() { let a = only_one!(2); }\n",
        &CfgSet::new(),
    );
    assert_eq!(messages(&diagnostics), ["macro.no_matching_rule"]);
    assert_eq!(
        diagnostics[0].args.get("name"),
        Some(&coralc_diag::diagnostic::DiagnosticArg::String(
            "only_one".to_owned()
        ))
    );
}

#[test]
fn unknown_macro_is_reported() {
    let (_, diagnostics, _) = expand_source("fn main() { let a = missing!(1); }\n", &CfgSet::new());
    assert_eq!(messages(&diagnostics), ["macro.unknown"]);
}

#[test]
fn builtin_shadowing_and_duplicates_are_rejected() {
    let (_, diagnostics, _) = expand_source(
        r#"macro println { () => { 0 }; }
macro twice { () => { 0 }; }
macro twice { () => { 1 }; }
fn main() {}
"#,
        &CfgSet::new(),
    );
    assert_eq!(
        messages(&diagnostics),
        ["macro.builtin_shadow", "macro.duplicate"]
    );
}

#[test]
fn invalid_follow_set_is_rejected() {
    let (_, diagnostics, _) = expand_source(
        "macro bad { ($x:expr +) => { 0 }; }\nfn main() {}\n",
        &CfgSet::new(),
    );
    assert_eq!(messages(&diagnostics), ["macro.invalid_matcher"]);
}

#[test]
fn privileged_syntax_cannot_be_generated() {
    let (_, diagnostics, _) = expand_source(
        r#"macro evil { () => { unsafe { 0 } }; }
macro evil_item { () => { #[trusted] fn f() {} }; }
fn main() { let x = evil!(); }
evil_item!();
"#,
        &CfgSet::new(),
    );
    assert_eq!(
        messages(&diagnostics),
        ["macro.privileged_syntax", "macro.privileged_syntax"]
    );
    assert_eq!(
        diagnostics[0].args.get("feature"),
        Some(&coralc_diag::diagnostic::DiagnosticArg::String(
            "unsafe".to_owned()
        ))
    );
    assert_eq!(
        diagnostics[1].args.get("feature"),
        Some(&coralc_diag::diagnostic::DiagnosticArg::String(
            "#[trusted]".to_owned()
        ))
    );
}

#[test]
fn expansion_depth_is_bounded() {
    let (_, diagnostics, trace) = expand_source(
        "macro rec { () => { rec!() }; }\nfn main() { let x = rec!(); }\n",
        &CfgSet::new(),
    );
    assert_eq!(messages(&diagnostics), ["macro.depth_limit"]);
    assert_eq!(trace.len(), MAX_DEPTH as usize);
}

#[test]
fn transcriber_repetition_requires_a_bound_metavariable() {
    let (_, diagnostics, _) = expand_source(
        "macro broken { ($($x:ident),*) => { $( 1 );* }; }\nfn main() { let a = broken!(x); }\n",
        &CfgSet::new(),
    );
    assert_eq!(messages(&diagnostics), ["macro.invalid_repetition"]);
}

#[test]
fn transcriber_rejects_unbound_metavariables() {
    let (_, diagnostics, _) = expand_source(
        "macro broken { () => { $x }; }\nfn main() { let a = broken!(); }\n",
        &CfgSet::new(),
    );
    assert_eq!(messages(&diagnostics), ["macro.unbound_metavariable"]);
    assert_eq!(
        diagnostics[0].args.get("name"),
        Some(&coralc_diag::diagnostic::DiagnosticArg::String(
            "x".to_owned()
        ))
    );
}

#[test]
fn expansion_count_is_bounded() {
    let arguments: Vec<String> = (0..10_001).map(|index| format!("a{index}")).collect();
    let source = format!(
        "macro many {{ ($($x:ident),*) => {{ $( one!() + $x * 0 );* }}; }}\nmacro one {{ () => {{ 1 }}; }}\nfn main() {{ let x = many!({}); }}\n",
        arguments.join(", ")
    );
    let (_, diagnostics, trace) = expand_source(&source, &CfgSet::new());
    assert_eq!(messages(&diagnostics), ["macro.expansion_limit"]);
    assert_eq!(trace.len(), MAX_EXPANSIONS as usize);
}

#[test]
fn dollar_crate_expands_to_the_crate_root() {
    let (file, diagnostics, _) = expand_source(
        r#"macro call {
    ($f:ident, $x:expr) => { $crate::$f($x) };
}
fn helper(v: i64) -> i64 { v }
fn main() { let y = call!(helper, 3); }
"#,
        &CfgSet::new(),
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let main = function(&file, "main");
    let ExprKind::Block(block) = &let_value(body(main), 0).kind else {
        panic!("expected block expansion");
    };
    let Some(tail) = &block.kind.tail else {
        panic!("expected tail expression");
    };
    let ExprKind::Call { callee, args } = &tail.kind else {
        panic!("expected call expression");
    };
    assert_eq!(args.len(), 1);
    let ExprKind::Path(path) = &callee.kind else {
        panic!("expected path callee");
    };
    let ExprPathKind::Plain { segments, .. } = &path.kind else {
        panic!("expected plain path");
    };
    assert!(matches!(segments[0].kind.ident.kind, PathIdentKind::Crate));
}

#[test]
fn nested_repetitions_produce_items() {
    let (file, diagnostics, trace) = expand_source(
        r#"macro grid {
    ($(($($x:ident)*));*) => {
        $( $( fn $x() {} )* )*
    };
}
grid!((a b);(c d e));
"#,
        &CfgSet::new(),
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(trace.len(), 1);
    let names: Vec<&str> = file
        .kind
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Function(function) => Some(function.name.kind.name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(names, ["a", "b", "c", "d", "e"]);
}

#[test]
fn block_macros_are_scoped_to_their_block() {
    let (file, diagnostics, trace) = expand_source(
        r#"fn first() {
    macro local { () => { 1 }; }
    let a = local!();
}
fn second() {
    let b = local!();
}
"#,
        &CfgSet::new(),
    );
    assert_eq!(messages(&diagnostics), ["macro.unknown"]);
    assert_eq!(trace.len(), 1);
    let first = function(&file, "first");
    assert_eq!(body(first).kind.statements.len(), 2);
}

#[test]
fn module_qualified_macros_resolve() {
    let (_, diagnostics, trace) = expand_source(
        r#"mod m {
    macro inner { () => { fn made() {} }; }
    inner!();
}
fn main() { m::inner!(); }
"#,
        &CfgSet::new(),
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(trace.len(), 2);
    assert_eq!(trace[0].name, "inner");
    assert_eq!(trace[1].name, "m::inner");
}

#[test]
fn cfg_pruning_happens_before_and_after_expansion() {
    let cfg = CfgSet::new().with_tag("target_linux");
    let (file, diagnostics, trace) = expand_source(
        r#"macro emit {
    () => {
        #[when(target_windows)] fn win() {}
        #[when(target_linux)] fn lin() {}
    };
}
#[when(target_windows)] emit!();
fn main() {
    let x = emit!();
}
"#,
        &cfg,
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(trace.len(), 1);
    let main = function(&file, "main");
    let ExprKind::Block(block) = &let_value(body(main), 0).kind else {
        panic!("expected block expansion");
    };
    assert_eq!(block.kind.statements.len(), 1);
    let StmtKind::Item(item) = &block.kind.statements[0].kind else {
        panic!("expected item statement");
    };
    match &item.kind {
        ItemKind::Function(function) => assert_eq!(function.name.kind.name, "lin"),
        other => panic!("expected function item, found {other:?}"),
    }
    assert!(
        file.kind.items.iter().all(|item| !matches!(
            &item.kind,
            ItemKind::Function(function) if function.name.kind.name == "win"
        )),
        "pruned invocation must not produce functions"
    );
}

#[test]
fn macro_nesting_beyond_the_lowering_budget_is_reported() {
    const SOURCE: &str = "macro deep { () => { if true { deep!() } else { 1 } }; }\n\
        fn main() { let value = deep!(); }\n";
    let mut map = SourceMap::new();
    let id = map.add_file("test.coral", SOURCE);
    let file = map.file(id).expect("registered file");
    let lexed = coralc_lexer::lex(file);
    let parsed = coralc_parser::parse(file, &lexed.tokens);
    assert!(!parsed.has_errors(), "unexpected parse errors");
    let cfg = CfgSet::new();
    let expanded = expand(&parsed.file, &cfg, file);
    let depth = messages(&expanded.diagnostics);
    assert!(
        depth.contains(&"macro.depth_limit"),
        "expansion stopped for another reason: {depth:?}"
    );
    if std::env::var("EXPAND_ONLY").is_ok() {
        return;
    }
    let lowered = coralc_hir::hir::lower_from(&expanded.file, &cfg, file, 0);
    let reported = messages(&lowered.diagnostics);
    assert!(
        reported.contains(&"parse.recursion_limit"),
        "lowering did not bound the expanded nesting: {reported:?}"
    );
}
