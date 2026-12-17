//! Lexer integration tests.

use coralc_lexer::{
    build_token_trees, lex,
    token::{
        Delimiter, FloatSuffix, FragmentKind, ImaginarySuffix, IntSuffix, Keyword, LiteralKind,
        MacroFragment, Punct, Radix, RepeatOp, TokenKind, TokenTree,
    },
};
use coralc_span::{FileId, SourceFile, SourceMap};

struct Fixture {
    map: SourceMap,
    id: FileId,
}

impl Fixture {
    fn new(text: &str) -> Self {
        let mut map = SourceMap::new();
        let id = map.add_file("test.coral", text);
        Self { map, id }
    }

    fn file(&self) -> &SourceFile {
        self.map.file(self.id).expect("registered file")
    }
}

fn messages(output: &coralc_lexer::LexOutput) -> Vec<&str> {
    output
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message_id.as_str())
        .collect()
}

#[test]
fn lexes_all_strict_keywords() {
    let keywords = [
        ("fn", Keyword::Fn),
        ("proc", Keyword::Proc),
        ("let", Keyword::Let),
        ("mut", Keyword::Mut),
        ("const", Keyword::Const),
        ("static", Keyword::Static),
        ("mod", Keyword::Mod),
        ("use", Keyword::Use),
        ("pub", Keyword::Pub),
        ("struct", Keyword::Struct),
        ("enum", Keyword::Enum),
        ("trait", Keyword::Trait),
        ("impl", Keyword::Impl),
        ("for", Keyword::For),
        ("in", Keyword::In),
        ("where", Keyword::Where),
        ("type", Keyword::Type),
        ("tag", Keyword::Tag),
        ("assert", Keyword::Assert),
        ("ensures", Keyword::Ensures),
        ("preserves", Keyword::Preserves),
        ("trust", Keyword::Trust),
        ("if", Keyword::If),
        ("else", Keyword::Else),
        ("match", Keyword::Match),
        ("loop", Keyword::Loop),
        ("while", Keyword::While),
        ("do", Keyword::Do),
        ("continue", Keyword::Continue),
        ("break", Keyword::Break),
        ("return", Keyword::Return),
        ("unsafe", Keyword::Unsafe),
        ("async", Keyword::Async),
        ("await", Keyword::Await),
        ("move", Keyword::Move),
        ("dyn", Keyword::Dyn),
        ("as", Keyword::As),
        ("self", Keyword::SelfValue),
        ("Self", Keyword::SelfType),
        ("super", Keyword::Super),
        ("crate", Keyword::Crate),
        ("extern", Keyword::Extern),
        ("union", Keyword::Union),
        ("macro", Keyword::Macro),
        ("launch", Keyword::Launch),
        ("true", Keyword::True),
        ("false", Keyword::False),
    ];
    let source = keywords
        .iter()
        .map(|(word, _)| *word)
        .collect::<Vec<_>>()
        .join(" ");
    let fixture = Fixture::new(&source);
    let output = lex(fixture.file());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let actual = output
        .tokens
        .iter()
        .filter(|token| !token.is_eof())
        .map(|token| token.kind)
        .collect::<Vec<_>>();
    let expected = keywords
        .iter()
        .map(|(_, keyword)| TokenKind::Keyword(*keyword))
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
}

#[test]
fn emitted_diagnostics_conform_to_catalog() {
    let catalog = coralc_diag::Catalog::embedded().expect("embedded catalog");
    let cases = [
        "0x",
        "0b102",
        "0x10j",
        "1.",
        "1e+",
        "\"\\x8\"",
        "\"\\u{110000}\"",
        "\"abc",
        "r\"abc",
        "b\"abc",
        "'",
        "/*",
        "r#\"x\"#",
        "br\"x\"",
        "#!",
        "(]",
        "(",
        "$(a)",
        "\\",
    ];
    for source in cases {
        let fixture = Fixture::new(source);
        let mut output = lex(fixture.file());
        output
            .diagnostics
            .extend(build_token_trees(fixture.file(), &output.tokens).diagnostics);
        assert!(!output.diagnostics.is_empty(), "{source} should diagnose");
        for diagnostic in &output.diagnostics {
            catalog
                .validate_diagnostic(diagnostic)
                .unwrap_or_else(|error| panic!("{source}: {error}"));
        }
    }
}

#[test]
fn lexes_contextual_keywords_as_identifiers() {
    let fixture = Fixture::new("with without fragile infectious when try");
    let output = lex(fixture.file());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let kinds = output
        .tokens
        .iter()
        .filter(|token| !token.is_eof())
        .map(|token| token.kind)
        .collect::<Vec<_>>();
    assert_eq!(kinds, vec![TokenKind::Ident; 6]);
}

#[test]
fn lexes_punctuation_with_longest_match() {
    let spellings = [
        "**=", "..=", "<<=", ">>=", "::", "->", "=>", "<-", "==", "!=", "<=", ">=", "&&", "||",
        "<<", ">>", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "@=", "..", "**", "(", ")",
        "[", "]", "{", "}", ",", ";", ":", ".", "+", "-", "*", "/", "%", "&", "|", "^", "!", "<",
        ">", "=", "#", "@", "?", "$",
    ];
    let source = spellings.join(" ");
    let fixture = Fixture::new(&source);
    let output = lex(fixture.file());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let actual = output
        .tokens
        .iter()
        .filter(|token| !token.is_eof())
        .map(|token| token.text(fixture.file()))
        .collect::<Vec<_>>();
    assert_eq!(actual, spellings);
}

#[test]
fn lexes_numeric_literals_and_suffixes() {
    let fixture = Fixture::new(
        "0 42 1_000 0xFF 0Xff 0o77 0B1010 1u8 2i128 2.0 1e9 1.0e-9 2.0f32 \
         2j 2u8j 2.0f32j 3.14",
    );
    let output = lex(fixture.file());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let kinds = output
        .tokens
        .iter()
        .filter(|token| !token.is_eof())
        .map(|token| token.kind)
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            TokenKind::Literal(LiteralKind::Int {
                radix: Radix::Decimal,
                suffix: None
            }),
            TokenKind::Literal(LiteralKind::Int {
                radix: Radix::Decimal,
                suffix: None
            }),
            TokenKind::Literal(LiteralKind::Int {
                radix: Radix::Decimal,
                suffix: None
            }),
            TokenKind::Literal(LiteralKind::Int {
                radix: Radix::Hexadecimal,
                suffix: None
            }),
            TokenKind::Literal(LiteralKind::Int {
                radix: Radix::Hexadecimal,
                suffix: None
            }),
            TokenKind::Literal(LiteralKind::Int {
                radix: Radix::Octal,
                suffix: None
            }),
            TokenKind::Literal(LiteralKind::Int {
                radix: Radix::Binary,
                suffix: None
            }),
            TokenKind::Literal(LiteralKind::Int {
                radix: Radix::Decimal,
                suffix: Some(IntSuffix::U8)
            }),
            TokenKind::Literal(LiteralKind::Int {
                radix: Radix::Decimal,
                suffix: Some(IntSuffix::I128)
            }),
            TokenKind::Literal(LiteralKind::Float { suffix: None }),
            TokenKind::Literal(LiteralKind::Float { suffix: None }),
            TokenKind::Literal(LiteralKind::Float { suffix: None }),
            TokenKind::Literal(LiteralKind::Float {
                suffix: Some(FloatSuffix::F32)
            }),
            TokenKind::Literal(LiteralKind::Imaginary {
                is_float: false,
                suffix: None
            }),
            TokenKind::Literal(LiteralKind::Imaginary {
                is_float: false,
                suffix: Some(ImaginarySuffix::Integer(IntSuffix::U8))
            }),
            TokenKind::Literal(LiteralKind::Imaginary {
                is_float: true,
                suffix: Some(ImaginarySuffix::Float(FloatSuffix::F32))
            }),
            TokenKind::Literal(LiteralKind::Float { suffix: None }),
        ]
    );
}

#[test]
fn reports_malformed_numbers() {
    for (source, expected) in [
        ("1.", "lex.float_requires_fraction"),
        ("1e", "lex.invalid_exponent"),
        ("1e+", "lex.invalid_exponent"),
        ("0x", "lex.missing_digits_after_radix"),
        ("0b102", "lex.invalid_digit_for_base"),
        ("0o8", "lex.invalid_digit_for_base"),
        ("0x10j", "lex.imaginary_requires_decimal"),
    ] {
        let fixture = Fixture::new(source);
        let output = lex(fixture.file());
        assert!(
            messages(&output).contains(&expected),
            "{source}: {:?}",
            messages(&output)
        );
    }
    let fixture = Fixture::new("1..2");
    assert!(lex(fixture.file()).diagnostics.is_empty());
}

#[test]
fn lexes_strings_bytes_chars_and_escapes() {
    let fixture = Fixture::new(
        r#""hi\n" r"raw\no" b"abc" b'\x41' '\u{1F600}' '\n' "line\
           continuation""#,
    );
    let output = lex(fixture.file());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let kinds = output
        .tokens
        .iter()
        .filter(|token| !token.is_eof())
        .map(|token| token.kind)
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            TokenKind::Literal(LiteralKind::String),
            TokenKind::Literal(LiteralKind::RawString),
            TokenKind::Literal(LiteralKind::ByteString),
            TokenKind::Literal(LiteralKind::Byte),
            TokenKind::Literal(LiteralKind::Char),
            TokenKind::Literal(LiteralKind::Char),
            TokenKind::Literal(LiteralKind::String),
        ]
    );
}

#[test]
fn reports_bad_escapes_and_unterminated_literals() {
    for (source, expected) in [
        (r#""\q""#, "lex.invalid_escape"),
        (r#""\x8""#, "lex.invalid_hex_escape"),
        (r#""\x80""#, "lex.non_ascii_hex_escape"),
        (r#""\u{110000}""#, "lex.invalid_unicode_escape"),
        (r#""\u{}""#, "lex.invalid_unicode_escape"),
        (r#""abc"#, "lex.unterminated_string"),
        (r#"r"abc"#, "lex.unterminated_raw_string"),
        (r#"b"abc"#, "lex.unterminated_byte_string"),
        ("'", "lex.unterminated_char"),
        (r#"''"#, "lex.empty_char_literal"),
        (r#"b'ab'"#, "lex.invalid_char_literal"),
        (r#"b'β'"#, "lex.non_ascii_byte_literal"),
        (r#"b"aβ""#, "lex.non_ascii_byte_string"),
    ] {
        let fixture = Fixture::new(source);
        let output = lex(fixture.file());
        assert!(
            messages(&output).contains(&expected),
            "{source}: {:?}",
            messages(&output)
        );
    }
}

#[test]
fn distinguishes_characters_lifetimes_and_labels() {
    let fixture = Fixture::new("'a 'a' 'static '_ 'outer: '\\n'");
    let output = lex(fixture.file());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let kinds = output
        .tokens
        .iter()
        .filter(|token| !token.is_eof())
        .map(|token| token.kind)
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            TokenKind::Lifetime,
            TokenKind::Literal(LiteralKind::Char),
            TokenKind::Lifetime,
            TokenKind::Lifetime,
            TokenKind::Lifetime,
            TokenKind::Punct(Punct::Colon),
            TokenKind::Literal(LiteralKind::Char),
        ]
    );
}

#[test]
fn skips_comments_and_marks_doc_comments() {
    let fixture = Fixture::new(
        "/// outer\n//! inner\n//// plain\n// plain\n/* a /* nested */ b */\nlet x = 1;",
    );
    let output = lex(fixture.file());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let kinds = output
        .tokens
        .iter()
        .filter(|token| !token.is_eof())
        .map(|token| token.kind)
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            TokenKind::DocComment { inner: false },
            TokenKind::DocComment { inner: true },
            TokenKind::Keyword(Keyword::Let),
            TokenKind::Ident,
            TokenKind::Punct(Punct::Eq),
            TokenKind::Literal(LiteralKind::Int {
                radix: Radix::Decimal,
                suffix: None
            }),
            TokenKind::Punct(Punct::Semi),
        ]
    );
}

#[test]
fn rejects_shebang_and_unterminated_block_comment() {
    let fixture = Fixture::new("#!/usr/bin/env coral\nlet x = 1;");
    let output = lex(fixture.file());
    assert_eq!(messages(&output), vec!["lex.shebang_not_supported"]);

    let fixture = Fixture::new("#![allow(dead_code)]\nfn main() {}");
    assert!(
        lex(fixture.file()).diagnostics.is_empty(),
        "inner attributes must not be treated as shebangs"
    );

    let fixture = Fixture::new("/* unclosed");
    let output = lex(fixture.file());
    assert_eq!(messages(&output), vec!["lex.unterminated_block_comment"]);
}

#[test]
fn reports_unsupported_rust_forms() {
    for (source, expected) in [
        ("r#type", "lex.raw_identifier_unsupported"),
        (r##"r#"raw"#"##, "lex.raw_string_hash_unsupported"),
        (r#"br"raw""#, "lex.raw_byte_string_unsupported"),
        (r#"c"cstr""#, "lex.c_string_unsupported"),
    ] {
        let fixture = Fixture::new(source);
        let output = lex(fixture.file());
        assert!(
            messages(&output).contains(&expected),
            "{source}: {:?}",
            messages(&output)
        );
    }
}

#[test]
fn lexes_unicode_identifiers() {
    let fixture = Fixture::new("let β = 1; _ _x");
    let output = lex(fixture.file());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let kinds = output
        .tokens
        .iter()
        .filter(|token| !token.is_eof())
        .map(|token| token.kind)
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            TokenKind::Keyword(Keyword::Let),
            TokenKind::Ident,
            TokenKind::Punct(Punct::Eq),
            TokenKind::Literal(LiteralKind::Int {
                radix: Radix::Decimal,
                suffix: None
            }),
            TokenKind::Punct(Punct::Semi),
            TokenKind::Underscore,
            TokenKind::Ident,
        ]
    );
    assert_eq!(output.tokens[1].text(fixture.file()), "β");
}

#[test]
fn builds_macro_fragments_and_repetitions() {
    let fixture = Fixture::new("$x:expr $( $y:tt ),* $crate");
    let output = lex(fixture.file());
    let trees = build_token_trees(fixture.file(), &output.tokens);
    assert!(trees.diagnostics.is_empty(), "{:?}", trees.diagnostics);
    assert_eq!(trees.trees.len(), 3);
    match &trees.trees[0] {
        TokenTree::Fragment(MacroFragment::MetaVariable { name, kind, .. }) => {
            assert_eq!(name, "x");
            assert_eq!(*kind, Some(FragmentKind::Expr));
        }
        other => panic!("unexpected tree: {other:?}"),
    }
    match &trees.trees[1] {
        TokenTree::Repetition(repetition) => {
            assert_eq!(repetition.op, RepeatOp::Star);
            assert_eq!(
                repetition
                    .separator
                    .as_ref()
                    .map(|token| token.text(fixture.file())),
                Some(",")
            );
            assert_eq!(repetition.children.len(), 1);
            match &repetition.children[0] {
                TokenTree::Fragment(MacroFragment::MetaVariable { name, kind, .. }) => {
                    assert_eq!(name, "y");
                    assert_eq!(*kind, Some(FragmentKind::Tt));
                }
                other => panic!("unexpected repetition child: {other:?}"),
            }
        }
        other => panic!("unexpected tree: {other:?}"),
    }
    assert!(matches!(
        trees.trees[2],
        TokenTree::Fragment(MacroFragment::Crate { .. })
    ));
}

#[test]
fn groups_delimiters_and_reports_imbalance() {
    let fixture = Fixture::new("fn f() { g(1) }");
    let output = lex(fixture.file());
    let trees = build_token_trees(fixture.file(), &output.tokens);
    assert!(trees.diagnostics.is_empty(), "{:?}", trees.diagnostics);
    assert!(matches!(
        trees.trees[3],
        TokenTree::Delimited {
            delimiter: Delimiter::Brace,
            ..
        }
    ));

    for (source, expected) in [
        ("(]", "lex.mismatched_delimiter"),
        ("(", "lex.unclosed_delimiter"),
        (")", "lex.unexpected_closing_delimiter"),
        ("$x:unknown", "lex.invalid_macro_fragment"),
    ] {
        let fixture = Fixture::new(source);
        let output = lex(fixture.file());
        let trees = build_token_trees(fixture.file(), &output.tokens);
        let actual = trees
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.message_id.as_str())
            .collect::<Vec<_>>();
        assert!(actual.contains(&expected), "{source}: {actual:?}");
    }
}

#[test]
fn token_dump_snapshot() {
    let fixture = Fixture::new(
        "/// docs\nfn main() -> i32 {\n    let mut x = 1_000i64;\n    let y = 2.0f32j;\n    \
         let s = \"hi\\n\";\n    let c = 'a';\n    x <- x + 1;\n    x **= 2;\n    \
         @mat;\n    if x >= 1 && y != 0j { return x; }\n    0\n}\n",
    );
    let output = lex(fixture.file());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let file = fixture.file();
    let mut dump = String::new();
    for token in &output.tokens {
        let position = file
            .line_col(token.span.start)
            .map(|position| format!("{}:{}", position.line, position.column))
            .unwrap_or_else(|| "?".to_owned());
        dump.push_str(&format!(
            "{position:>6} {:>4}..{:<4} {:?} {:?}\n",
            token.span.start,
            token.span.end,
            token.kind,
            token.text(file)
        ));
    }
    insta::assert_snapshot!("lexer_tokens", dump);
}

#[test]
fn deeply_nested_delimiters_report_once_and_terminate() {
    let depth = 100_000;
    let source = "(".repeat(depth) + &")".repeat(depth);
    let fixture = Fixture::new(&source);
    let output = lex(fixture.file());
    let trees = build_token_trees(fixture.file(), &output.tokens);
    let reported = trees
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.message_id.as_str() == "lex.nesting_limit")
        .count();
    assert_eq!(reported, 1, "{:?}", trees.diagnostics.len());
    assert_eq!(trees.trees.len(), 1);
}
