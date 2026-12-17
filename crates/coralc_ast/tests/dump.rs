//! Regression tests for the depth-bounded AST dump format.

use coralc_ast::expressions::{BinaryOp, BinaryOpKind, Expr, ExprKind};
use coralc_ast::items::{
    File, FileKind, FnQualifiers, Function, Item, ItemKind, Param, ParamKind, Use, UseAlias,
    UseSegment, UseTree, UseTreeKind,
};
use coralc_ast::node::{Ident, IdentKind, Literal, LiteralKind, Node, NodeId};
use coralc_ast::path::{
    ExprPath, ExprPathKind, ExprSegmentKind, PathIdent, PathIdentKind, TypePath, TypePathKind,
    TypeSegment, TypeSegmentKind,
};
use coralc_ast::patterns::{Pattern, PatternKind};
use coralc_ast::statements::{Block, BlockKind, LetInitializer, LetOp, Stmt, StmtKind};
use coralc_ast::types::{BaseType, Type, TypeKind};
use coralc_ast::{DUMP_COLLAPSED_PREFIX, INDENT_WIDTH, MAX_DUMP_DEPTH};
use coralc_span::{FileId, Span};

fn node<K>(id: u32, kind: K) -> Node<K> {
    Node::new(NodeId::new(id), Span::new(FileId::new(0), id, id + 3), kind)
}

fn ident(id: u32, name: &str) -> Ident {
    node(
        id,
        IdentKind {
            name: name.to_owned(),
        },
    )
}

fn literal(id: u32, text: &str) -> Literal {
    node(
        id,
        LiteralKind {
            lexical: Some(coralc_lexer::token::LiteralKind::Int {
                radix: coralc_lexer::token::Radix::Decimal,
                suffix: None,
            }),
            text: text.to_owned(),
        },
    )
}

fn number(id: u32, value: u32) -> Expr {
    node(id, ExprKind::Literal(literal(id + 1, &value.to_string())))
}

fn add(id: u32, left: Expr, right: Expr) -> Expr {
    let op: BinaryOp = node(id + 1, BinaryOpKind::Add);
    node(
        id,
        ExprKind::Binary {
            op,
            left: Box::new(left),
            right: Box::new(right),
        },
    )
}

fn expr_path(id: u32, names: &[&str]) -> ExprPath {
    let segments = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let ident: PathIdent =
                node(id + index as u32, PathIdentKind::Ident((*name).to_owned()));
            node(
                id + 40 + index as u32,
                ExprSegmentKind {
                    ident,
                    generics: None,
                },
            )
        })
        .collect();
    node(
        id,
        ExprPathKind::Plain {
            leading_colon: false,
            segments,
        },
    )
}

fn type_path(id: u32, name: &str) -> Type {
    let ident: PathIdent = node(id + 1, PathIdentKind::Ident(name.to_owned()));
    let segment: TypeSegment = node(
        id + 2,
        TypeSegmentKind {
            ident,
            args: None,
            parenthesized: None,
        },
    );
    let path: TypePath = node(
        id + 3,
        TypePathKind::Plain {
            leading_colon: false,
            segments: vec![segment],
        },
    );
    node(
        id,
        TypeKind {
            base: BaseType::Path(path),
            tag_clause: None,
        },
    )
}

/// File mixing items, patterns, types, paths, literals and operator chains.
fn shallow_file() -> File {
    let use_tree: UseTree = node(
        80,
        UseTreeKind {
            prefix: None,
            segment: UseSegment::Name {
                name: ident(81, "io"),
                alias: Some(UseAlias::Ident(ident(82, "runtime"))),
            },
        },
    );
    let import: Item = node(
        83,
        ItemKind::Use(Use {
            attrs: Vec::new(),
            visibility: None,
            tree: use_tree,
        }),
    );
    let pattern: Pattern = node(
        41,
        PatternKind::Ident {
            mutable: true,
            name: ident(42, "x"),
            subpattern: None,
        },
    );
    let stmt: Stmt = node(
        40,
        StmtKind::Let {
            pattern,
            ty: Some(type_path(43, "i32")),
            init: LetInitializer {
                op: LetOp::Copy,
                value: add(50, number(51, 1), add(52, number(53, 2), number(54, 3))),
            },
        },
    );
    let param_pattern: Pattern = node(
        90,
        PatternKind::Ident {
            mutable: false,
            name: ident(91, "count"),
            subpattern: None,
        },
    );
    let param: Param = node(
        89,
        ParamKind::Typed {
            pattern: Box::new(param_pattern),
            ty: Some(type_path(92, "usize")),
        },
    );
    let body: Block = node(
        30,
        BlockKind {
            statements: vec![stmt],
            tail: Some(Box::new(node(
                31,
                ExprKind::Path(expr_path(32, &["core", "min"])),
            ))),
        },
    );
    let function: Item = node(
        20,
        ItemKind::Function(Function {
            attrs: Vec::new(),
            visibility: None,
            qualifiers: FnQualifiers::default(),
            name: ident(21, "main"),
            generics: None,
            params: vec![param],
            ret: Some(type_path(22, "i32")),
            contract: None,
            where_clause: None,
            body: Some(body),
        }),
    );
    node(
        1,
        FileKind {
            items: vec![import, function],
        },
    )
}

/// File whose body statement is a left-deep `1 + 1 + ...` of `terms` operands.
fn chain_file(terms: u32) -> File {
    let mut expr = number(100, 1);
    for index in 0..terms {
        expr = add(1000 + index, expr, number(6000 + index, index));
    }
    let stmt: Stmt = node(
        3,
        StmtKind::Expr {
            attrs: Vec::new(),
            expr,
            semi: true,
        },
    );
    block_file(stmt, 4)
}

/// File holding one statement, nested so its deepest node sits at `depth` levels.
///
/// `File`, `Item`, `Block`, `Stmt` and the outermost `Expr` take the first five
/// levels, so the chain below them contributes `depth - 5` more.
fn file_at_node_depth(depth: usize) -> File {
    assert!(depth >= 5, "the fixture nests at least five nodes");
    let mut expr: Expr = node(
        depth as u32,
        ExprKind::Break {
            label: None,
            value: None,
        },
    );
    for level in (5..depth).rev() {
        expr = node(level as u32, ExprKind::Paren(Box::new(expr)));
    }
    let stmt: Stmt = node(
        4,
        StmtKind::Expr {
            attrs: Vec::new(),
            expr,
            semi: true,
        },
    );
    block_file(stmt, 3)
}

/// Wraps one statement in the shortest legal file.
fn block_file(stmt: Stmt, block_id: u32) -> File {
    let body: Block = node(
        block_id,
        BlockKind {
            statements: vec![stmt],
            tail: None,
        },
    );
    let function: Item = node(
        2,
        ItemKind::Function(Function {
            attrs: Vec::new(),
            visibility: None,
            qualifiers: FnQualifiers::default(),
            name: ident(200, "main"),
            generics: None,
            params: Vec::new(),
            ret: None,
            contract: None,
            where_clause: None,
            body: Some(body),
        }),
    );
    node(
        1,
        FileKind {
            items: vec![function],
        },
    )
}

/// Stack a bounded dump has to fit in, in bytes.
///
/// The walk stops after [`MAX_DUMP_DEPTH`] nodes, but in an unoptimised build
/// every node still costs several formatter frames: 256 KiB sufficed here, so
/// 512 KiB is used to leave margin on other targets. An uncapped walk of the
/// same chain overflows the default thread stack instead.
const DUMP_STACK: usize = 512 * 1024;

/// Dumps a file on a thread with a deliberately small stack.
fn dump_on_small_stack(file: &File) -> String {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(DUMP_STACK)
            .spawn_scoped(scope, || coralc_ast::dump(file))
            .expect("spawn dump thread")
            .join()
            .expect("dump must not overflow the stack")
    })
}

/// Indentation of the most indented line.
fn max_indent(dump: &str) -> usize {
    dump.lines()
        .map(|line| line.len() - line.trim_start().len())
        .max()
        .unwrap_or(0)
}

/// Dumps a `terms`-operand chain on the small stack and leaks the fixture.
///
/// Freeing `terms` nested boxes is itself a recursive walk, so the tree is
/// forgotten to keep the assertion about the serializer alone.
fn chain_dump(terms: u32) -> String {
    let file = chain_file(terms);
    let dump = dump_on_small_stack(&file);
    std::mem::forget(file);
    dump
}

fn marker_lines(dump: &str) -> Vec<&str> {
    dump.lines()
        .filter(|line| line.contains(DUMP_COLLAPSED_PREFIX))
        .collect()
}

#[test]
fn shallow_dump_matches_golden_snapshot() {
    insta::assert_snapshot!(coralc_ast::dump(&shallow_file()));
}

#[test]
fn deep_chain_dump_is_bounded_and_stack_safe() {
    let small = chain_dump(5_000);
    let large = chain_dump(50_000);
    // Ten times the nodes must not cost ten times the bytes squared: rendering
    // stops at the depth limit instead of at the end of the chain.
    assert!(
        large.len() <= small.len() + small.len() / 10,
        "50,000 terms dumped {} bytes against {} for 5,000 terms",
        large.len(),
        small.len()
    );
    assert_eq!(
        marker_lines(&small).len(),
        marker_lines(&large).len(),
        "chain length must not add collapse markers"
    );
    assert!(
        !marker_lines(&small).is_empty(),
        "a 5,000 term chain is deeper than the limit and must collapse"
    );
}

#[test]
fn collapse_marker_appears_exactly_at_the_depth_limit() {
    let at_limit = coralc_ast::dump(&file_at_node_depth(MAX_DUMP_DEPTH));
    assert!(
        marker_lines(&at_limit).is_empty(),
        "a chain of {} nodes must render complete:\n{}",
        MAX_DUMP_DEPTH,
        marker_lines(&at_limit).join("\n")
    );

    let over_limit = coralc_ast::dump(&file_at_node_depth(MAX_DUMP_DEPTH + 1));
    let markers = marker_lines(&over_limit);
    assert_eq!(markers.len(), 1, "expected exactly one collapse marker");
    let marker = markers[0].trim();
    assert!(
        marker.starts_with(DUMP_COLLAPSED_PREFIX)
            && marker.contains(&format!("below depth {MAX_DUMP_DEPTH}"))
            && marker.contains(&format!("node #{}", MAX_DUMP_DEPTH + 1))
            && marker.ends_with(">,"),
        "unexpected marker: {marker}"
    );

    let far_over = coralc_ast::dump(&file_at_node_depth(MAX_DUMP_DEPTH + 40));
    assert_eq!(
        marker_lines(&far_over).len(),
        1,
        "collapsing stops the walk, so deeper chains add no markers"
    );
    // Indentation follows the depth cap, not the source chain: both fixtures
    // collapse at the same nesting level even though one is 40 nodes deeper.
    assert_eq!(max_indent(&far_over), max_indent(&over_limit));
    // Every printed node costs at most two nesting steps, the node struct and
    // its payload container, and the fixtures add a few list levels on top.
    assert!(
        max_indent(&over_limit) <= INDENT_WIDTH * (2 * MAX_DUMP_DEPTH + 8),
        "indentation {} bytes is not bounded by the depth cap",
        max_indent(&over_limit)
    );
}

/// Prints dump cost; kept out of the default run so tests stay deterministic.
#[test]
#[ignore = "measures dump cost; run with -- --ignored --nocapture"]
fn dump_cost_bench() {
    for terms in [200u32, 5_000, 50_000] {
        let file = chain_file(terms);
        let started = std::time::Instant::now();
        let dump = coralc_ast::dump(&file);
        let elapsed = started.elapsed();
        std::mem::forget(file);
        println!(
            "terms={terms} bytes={} lines={} deepest_indent={} markers={} elapsed={:?}",
            dump.len(),
            dump.lines().count(),
            max_indent(&dump),
            marker_lines(&dump).len(),
            elapsed
        );
    }
    // Set DUMP_STACK to check how much stack a bounded dump needs on a thread.
    if let Ok(stack) = std::env::var("DUMP_STACK") {
        let stack: usize = stack.parse().expect("DUMP_STACK is a byte count");
        let file = chain_file(50_000);
        let bytes = std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(stack)
                .spawn_scoped(scope, || coralc_ast::dump(&file).len())
                .expect("spawn dump thread")
                .join()
                .expect("dump thread panicked")
        });
        std::mem::forget(file);
        println!("stack={stack} bytes={bytes}");
    }
}
