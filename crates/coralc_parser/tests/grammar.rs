//! Focused grammar and recovery tests.

use coralc_diag::Severity;
use coralc_lexer::lex;
use coralc_span::SourceMap;

fn parse(text: &str) -> coralc_parser::ParseOutput {
    let mut map = SourceMap::new();
    let file = map.add_file("test.coral", text);
    let source = map.file(file).expect("registered file");
    let output = lex(source);
    coralc_parser::parse(source, &output.tokens)
}

fn parse_clean(text: &str) -> coralc_parser::ParseOutput {
    let output = parse(text);
    assert!(
        !output.has_errors(),
        "unexpected diagnostics: {:?}",
        output
            .diagnostics
            .iter()
            .map(|diagnostic| (diagnostic.message_id.as_str(), diagnostic.primary_span))
            .collect::<Vec<_>>()
    );
    output
}

fn assert_error_id(text: &str, expected: &str) {
    let output = parse(text);
    assert!(
        output.diagnostics.iter().any(|diagnostic| {
            diagnostic.severity == Severity::Error && diagnostic.message_id.as_str() == expected
        }),
        "expected `{expected}`, got {:?}",
        output
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.message_id.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn nested_generic_closers_are_split() {
    let output = parse_clean("fn wrap(x: Vec<Vec<Vec<i32>>>) -> Vec<Vec<Vec<i32>>> {\n    x\n}\n");
    let dump = coralc_ast::dump(&output.file);
    assert!(dump.contains("Vec"));
}

#[test]
fn turbofish_paths_parse() {
    parse_clean("fn make() -> Vec<i32> {\n    Vec::<i32>::with_capacity(4)\n}\n");
}

#[test]
fn assert_adjacency_selects_statement_or_macro() {
    let output = parse_clean(
        "fn main() {\n    assert 1 + 1 == 2;\n    assert!(true);\n    assert (true);\n}\n",
    );
    let dump = coralc_ast::dump(&output.file);
    assert!(dump.contains("CompileAssert"));
    assert!(dump.contains("MacroCall"));
}

#[test]
fn attributes_and_visibility_parse() {
    parse_clean(
        "#[derive(Clone, Debug)]\n#[cfg_attr(test, allow(dead_code))]\npub(crate) struct Item {\n    pub value: i32,\n}\n",
    );
}

#[test]
fn attribute_without_comma_is_rejected() {
    assert_error_id("#[foo bar]\nstruct X;\n", "parse.expected_token");
}

#[test]
fn unclosed_delimiter_recovers() {
    assert_error_id(
        "fn main() {\n    let x = (1 + 2;\n}\n",
        "parse.expected_token",
    );
    assert_error_id("fn main() {\n", "parse.expected_token_eof");
}

#[test]
fn inclusive_range_requires_start() {
    assert_error_id(
        "fn main() {\n    for x in ..=10 {}\n}\n",
        "parse.range_missing_start",
    );
}

#[test]
fn struct_update_is_rejected() {
    assert_error_id(
        "fn main() {\n    let a = Point { x: 1, ..base };\n}\n",
        "parse.struct_update_unsupported",
    );
}

#[test]
fn deep_nesting_hits_recursion_limit_without_panic() {
    let mut source = String::from("fn main() {\n    let x = ");
    for _ in 0..400 {
        source.push_str("(1 + ");
    }
    source.push('0');
    for _ in 0..400 {
        source.push(')');
    }
    source.push_str(";\n}\n");
    let output = parse(&source);
    assert!(
        output
            .diagnostics
            .iter()
            .any(|diagnostic| { diagnostic.message_id.as_str() == "parse.recursion_limit" })
    );
}

#[test]
fn macro_definition_and_invocation_parse() {
    parse_clean(
        "macro sum {\n    ($($x:expr),*) => { $(($x);)* };\n}\nfn main() {\n    sum!(1, 2);\n}\n",
    );
}

#[test]
fn contracts_and_tag_clauses_parse() {
    let output = parse_clean(
        "fn search<T: Ord>(v: &[T] with sorted, key: &T) -> Option<usize>\n    ensures v: sorted\n{\n    v.binary_search(key).ok()\n}\n",
    );
    let dump = coralc_ast::dump(&output.file);
    assert!(dump.contains("Contract"));
    assert!(dump.contains("sorted"));
}

#[test]
fn do_while_and_labels_parse() {
    parse_clean(
        "fn main() {\n    let mut i = 0;\n    'outer: do {\n        i += 1;\n    } while i < 3;\n    loop { break 'outer; }\n}\n",
    );
}

#[test]
fn operator_precedence_is_encoded_in_the_tree() {
    let output = parse_clean("fn main() {\n    let x = 1 + 2 * 3 ** 2 @ m;\n}\n");
    let dump = coralc_ast::dump(&output.file);
    let exponent = dump.find("Pow").expect("power node");
    let multiply = dump.find("Mul").expect("multiply node");
    let add = dump.find("Add").expect("add node");
    assert!(
        add < multiply && multiply < exponent,
        "unexpected precedence"
    );
}
