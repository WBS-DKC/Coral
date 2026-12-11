//! Constant evaluation tests driven through the parser.

use coralc_ast::items::ItemKind;
use coralc_const::{ConstError, Outcome, eval_array_length};
use coralc_lexer::lex;
use coralc_parser::parse;
use coralc_span::SourceMap;

fn eval(text: &str) -> Outcome {
    let mut map = SourceMap::new();
    let source_text = format!("fn f() -> usize {{ {text} }}");
    let id = map.add_file("test.coral", &source_text);
    let source = map.file(id).expect("registered file");
    let lexed = lex(source);
    assert!(lexed.diagnostics.is_empty(), "{:?}", lexed.diagnostics);
    let parsed = parse(source, &lexed.tokens);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let item = parsed.file.kind.items.first().expect("one item");
    let ItemKind::Function(function) = &item.kind else {
        panic!("expected a function item");
    };
    let body = function.body.as_ref().expect("function body");
    let tail = body.kind.tail.as_ref().expect("tail expression");
    eval_array_length(tail)
}

#[test]
fn integer_literals_evaluate_in_all_radices() {
    assert_eq!(eval("42"), Outcome::Value(42));
    assert_eq!(eval("0xff"), Outcome::Value(255));
    assert_eq!(eval("0b1010"), Outcome::Value(10));
    assert_eq!(eval("0o17"), Outcome::Value(15));
    assert_eq!(eval("1_000_000"), Outcome::Value(1_000_000));
    assert_eq!(eval("7usize"), Outcome::Value(7));
    assert_eq!(eval("0xFFusize"), Outcome::Value(255));
}

#[test]
fn operators_respect_precedence_and_associativity() {
    assert_eq!(eval("(2 + 3) * 4"), Outcome::Value(20));
    assert_eq!(eval("2 + 3 * 4"), Outcome::Value(14));
    assert_eq!(eval("-5 + 3"), Outcome::Value(-2));
    assert_eq!(eval("2 ** 10"), Outcome::Value(1024));
    assert_eq!(eval("1 << 4"), Outcome::Value(16));
    assert_eq!(eval("!1"), Outcome::Value(-2));
    assert_eq!(eval("10 % 3"), Outcome::Value(1));
    assert_eq!(eval("6 & 3 | 8 ^ 1"), Outcome::Value(11));
}

#[test]
fn paths_and_calls_are_deferred() {
    assert_eq!(eval("N"), Outcome::Deferred);
    assert_eq!(eval("N + 1"), Outcome::Deferred);
    assert_eq!(eval("f()"), Outcome::Deferred);
    assert_eq!(eval("4 as usize"), Outcome::Deferred);
}

#[test]
fn arithmetic_failures_are_reported() {
    assert_eq!(eval("1 / 0"), Outcome::Error(ConstError::DivisionByZero));
    assert_eq!(eval("1 % 0"), Outcome::Error(ConstError::DivisionByZero));
    assert_eq!(
        eval("170141183460469231731687303715884105727 + 1"),
        Outcome::Error(ConstError::Overflow)
    );
    assert_eq!(eval("1 << 200"), Outcome::Error(ConstError::Overflow));
    assert_eq!(eval("1 << -1"), Outcome::Error(ConstError::Overflow));
    assert_eq!(eval("2 ** 200"), Outcome::Error(ConstError::Overflow));
    assert_eq!(
        eval("(-170141183460469231731687303715884105727 - 1) / -1"),
        Outcome::Error(ConstError::Overflow)
    );
}

#[test]
fn non_integer_expressions_are_not_constant() {
    assert_eq!(eval("true"), Outcome::Error(ConstError::NotConstant));
    assert_eq!(eval("1.5"), Outcome::Error(ConstError::NotConstant));
    assert_eq!(eval("1 == 1"), Outcome::Error(ConstError::NotConstant));
    assert_eq!(eval("2 @ 3"), Outcome::Error(ConstError::NotConstant));
    assert_eq!(
        eval("if true { 1 } else { 2 }"),
        Outcome::Error(ConstError::NotConstant)
    );
}
