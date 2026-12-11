//! HIR lowering tests: configuration pruning, desugaring and determinism.

use coralc_ast::expressions::{AssignOpKind, UnaryOpKind};
use coralc_ast::items::File;
use coralc_ast::statements::LetOp;
use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::hir::{self, HirExprKind, HirFunction, HirItem, HirItemKind, HirStmtKind};
use coralc_lexer::lex;
use coralc_span::{SourceFile, SourceMap};

fn with_file<T>(text: &str, check: impl FnOnce(&SourceFile, &File) -> T) -> T {
    let mut map = SourceMap::new();
    let id = map.add_file("test.coral", text);
    let source = map.file(id).expect("registered file");
    let output = lex(source);
    assert!(output.diagnostics.is_empty(), "unexpected lex diagnostics");
    let parsed = coralc_parser::parse(source, &output.tokens);
    assert!(!parsed.has_errors(), "unexpected parse errors");
    check(source, &parsed.file)
}

fn function<'a>(items: &'a [HirItem], name: &str) -> &'a HirFunction {
    items
        .iter()
        .find_map(|item| match &item.kind {
            HirItemKind::Function(function) if function.name.kind.name == name => Some(function),
            _ => None,
        })
        .expect("lowered function")
}

fn cfg_for(source: &SourceFile, file: &File) -> CfgSet {
    let base = CfgSet::from_target(Some("x86_64-pc-windows-msvc"), false);
    cfg::cfg_for_file(&base, file, source).expect("valid cfg")
}

#[test]
fn prunes_disabled_items_and_keeps_attributes() {
    let text = r#"
#![tags(gpu)]

#[when(gpu)]
fn kept() {}

#[when(!gpu)]
fn dropped() {}
"#;
    with_file(text, |source, file| {
        let cfg = cfg_for(source, file);
        let output = hir::lower(file, &cfg, source);
        assert!(output.diagnostics.is_empty());
        assert_eq!(output.krate.items.len(), 2, "inner attribute plus one item");
        function(&output.krate.items, "kept");
        assert!(
            !output
                .krate
                .items
                .iter()
                .any(|item| matches!(&item.kind, HirItemKind::Function(function)
                    if function.name.kind.name == "dropped"))
        );
    });
}

#[test]
fn preserves_move_and_copy_distinction() {
    let text = "fn f() { let a <- b; let c = d; }";
    with_file(text, |source, file| {
        let cfg = cfg_for(source, file);
        let output = hir::lower(file, &cfg, source);
        let body = function(&output.krate.items, "f")
            .body
            .as_ref()
            .expect("body");
        let [
            HirStmtKind::Let { init: first, .. },
            HirStmtKind::Let { init: second, .. },
        ] = body
            .kind
            .statements
            .iter()
            .map(|statement| &statement.kind)
            .collect::<Vec<_>>()[..]
        else {
            panic!("expected two let statements");
        };
        assert_eq!(first.op, LetOp::Move);
        assert_eq!(second.op, LetOp::Copy);
    });
}

#[test]
fn desugars_do_while_into_loop_with_trailing_check() {
    let text = "fn spin() { do { step(); } while ready; }";
    with_file(text, |source, file| {
        let cfg = cfg_for(source, file);
        let output = hir::lower(file, &cfg, source);
        let body = function(&output.krate.items, "spin")
            .body
            .as_ref()
            .expect("body");
        let HirStmtKind::Expr {
            expr: loop_expr, ..
        } = &body.kind.statements[0].kind
        else {
            panic!("expected loop statement");
        };
        let HirExprKind::Loop {
            body: loop_body, ..
        } = &loop_expr.kind
        else {
            panic!("expected loop expression");
        };
        // `step();` followed by the trailing `if !ready { break; }`.
        assert_eq!(loop_body.kind.statements.len(), 2);
        let HirStmtKind::Expr { expr: check, .. } = &loop_body.kind.statements[1].kind else {
            panic!("expected condition check statement");
        };
        let HirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } = &check.kind
        else {
            panic!("expected if expression");
        };
        assert!(else_branch.is_none());
        // The condition is lowered at the end of the loop body, so body
        // locals stay in scope for it.
        assert!(matches!(
            condition.kind,
            HirExprKind::Unary {
                op: UnaryOpKind::Not,
                ..
            }
        ));
        assert_eq!(then_branch.kind.statements.len(), 1);
        let HirStmtKind::Expr {
            expr: break_expr, ..
        } = &then_branch.kind.statements[0].kind
        else {
            panic!("expected break statement");
        };
        assert!(matches!(break_expr.kind, HirExprKind::Break { .. }));
    });
}

#[test]
fn rewrites_do_while_continue_into_condition_check() {
    let text = "fn spin() { do { step(); continue; } while ready; }";
    with_file(text, |source, file| {
        let cfg = cfg_for(source, file);
        let output = hir::lower(file, &cfg, source);
        let body = function(&output.krate.items, "spin")
            .body
            .as_ref()
            .expect("body");
        let HirStmtKind::Expr {
            expr: loop_expr, ..
        } = &body.kind.statements[0].kind
        else {
            panic!("expected loop statement");
        };
        let HirExprKind::Loop {
            body: loop_body, ..
        } = &loop_expr.kind
        else {
            panic!("expected loop expression");
        };
        // The `continue` becomes `{ if !ready { break; } continue; }`, so a
        // `continue` still re-evaluates the condition before the next
        // iteration.
        let HirStmtKind::Expr {
            expr: rewritten, ..
        } = &loop_body.kind.statements[1].kind
        else {
            panic!("expected rewritten continue statement");
        };
        let HirExprKind::Block(check_block) = &rewritten.kind else {
            panic!("expected block for continue rewrite");
        };
        assert_eq!(check_block.kind.statements.len(), 2);
        let HirStmtKind::Expr { expr: if_expr, .. } = &check_block.kind.statements[0].kind else {
            panic!("expected condition check statement");
        };
        assert!(matches!(if_expr.kind, HirExprKind::If { .. }));
        let HirStmtKind::Expr {
            expr: continue_expr,
            ..
        } = &check_block.kind.statements[1].kind
        else {
            panic!("expected continue statement");
        };
        assert!(matches!(continue_expr.kind, HirExprKind::Continue { .. }));
    });
}

#[test]
fn prunes_statements_by_when() {
    let text = r#"
#![tags(gpu)]
fn f() {
    #[when(gpu)]
    log();
    #[when(!gpu)]
    1;
}
"#;
    with_file(text, |source, file| {
        let cfg = cfg_for(source, file);
        let output = hir::lower(file, &cfg, source);
        let body = function(&output.krate.items, "f")
            .body
            .as_ref()
            .expect("body");
        assert_eq!(body.kind.statements.len(), 1);
        assert!(matches!(
            body.kind.statements[0].kind,
            HirStmtKind::Expr { .. }
        ));
    });
}

#[test]
fn prunes_inline_module_items() {
    let text = r#"
#![tags(gpu)]
mod inner {
    #[when(!gpu)]
    fn gone() {}
    fn here() {}
}
"#;
    with_file(text, |source, file| {
        let cfg = cfg_for(source, file);
        let output = hir::lower(file, &cfg, source);
        let module = output
            .krate
            .items
            .iter()
            .find_map(|item| match &item.kind {
                HirItemKind::Module(module) => Some(module),
                _ => None,
            })
            .expect("module");
        let hir::HirModuleBody::Inline(items) = &module.body else {
            panic!("expected inline module");
        };
        assert_eq!(items.len(), 1);
        function(items, "here");
    });
}

#[test]
fn lowering_is_deterministic() {
    let text = r#"
#![tags(gpu)]
fn f() { do { a(); } while b; let x <- y; }
"#;
    with_file(text, |source, file| {
        let cfg = cfg_for(source, file);
        let first = hir::lower(file, &cfg, source);
        let second = hir::lower(file, &cfg, source);
        assert_eq!(first.krate, second.krate);
        assert!(first.diagnostics.is_empty());
    });
}

#[test]
fn cfg_toggle_changes_only_the_selected_subgraph() {
    let text = r#"
fn shared() -> i32 { 1 }
mod part {
    #[when(gpu)]
    fn run() {}
    #[when(!gpu)]
    fn fallback() {}
}
"#;
    with_file(text, |source, file| {
        let gpu =
            cfg::cfg_for_file(&CfgSet::new().with_tag("gpu"), file, source).expect("valid cfg");
        let fallback = cfg::cfg_for_file(&CfgSet::new(), file, source).expect("valid cfg");
        let with_gpu = hir::lower(file, &gpu, source);
        let without_gpu = hir::lower(file, &fallback, source);
        assert_eq!(
            function(&with_gpu.krate.items, "shared"),
            function(&without_gpu.krate.items, "shared"),
            "items outside the toggled subtree must stay identical"
        );
        let part_names = |items: &[HirItem]| -> Vec<String> {
            let module = items
                .iter()
                .find_map(|item| match &item.kind {
                    HirItemKind::Module(module) => Some(module),
                    _ => None,
                })
                .expect("module");
            let hir::HirModuleBody::Inline(items) = &module.body else {
                panic!("expected inline module");
            };
            items
                .iter()
                .filter_map(|item| match &item.kind {
                    HirItemKind::Function(function) => Some(function.name.kind.name.clone()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(part_names(&with_gpu.krate.items), ["run"]);
        assert_eq!(part_names(&without_gpu.krate.items), ["fallback"]);
    });
}

#[test]
fn preserves_assignment_operator_kinds() {
    let text = "fn f() { value = other; value <- moved; }";
    with_file(text, |source, file| {
        let cfg = cfg_for(source, file);
        let output = hir::lower(file, &cfg, source);
        let body = function(&output.krate.items, "f")
            .body
            .as_ref()
            .expect("body");
        let ops: Vec<_> = body
            .kind
            .statements
            .iter()
            .filter_map(|statement| match &statement.kind {
                HirStmtKind::Expr {
                    expr:
                        hir::HirExpr {
                            kind: HirExprKind::Assign { op, .. },
                            ..
                        },
                    ..
                } => Some(*op),
                _ => None,
            })
            .collect();
        assert_eq!(ops, [AssignOpKind::Assign, AssignOpKind::Move]);
    });
}
