//! Literal-shape regressions that the typeck harness cannot express: malformed
//! float literals are rejected before typeck, so the checks run the whole
//! front end and only assert that the pipeline reports an error.

use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::expand;
use coralc_hir::hir;
use coralc_lexer::lex;
use coralc_span::SourceMap;
use coralc_typeck::check_crate;

/// Runs the front end without asserting on intermediate diagnostics.
fn pipeline(text: &str) -> Vec<String> {
    let mut map = SourceMap::new();
    let id = map.add_file("literals.coral", text);
    let source = map.file(id).expect("registered file");
    let lexed = lex(source);
    let mut ids: Vec<String> = lexed
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message_id.as_str().to_owned())
        .collect();
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    ids.extend(
        parsed
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.message_id.as_str().to_owned()),
    );
    let cfg_set = CfgSet::new();
    let Some(cfg) = cfg::cfg_for_file(&cfg_set, &parsed.file, source).ok() else {
        return ids;
    };
    let expanded = expand::expand(&parsed.file, &cfg, source);
    let lowered = hir::lower(&expanded.file, &cfg, source);
    ids.extend(
        lowered
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.message_id.as_str().to_owned()),
    );
    let checked = check_crate(&lowered.krate, source);
    ids.extend(
        checked
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.message_id.as_str().to_owned()),
    );
    ids
}

#[test]
fn repeated_exponent_or_fraction_is_not_a_float_literal() {
    for text in [
        "fn f() { let x = 1e3e4; }\n",
        "fn f() { let x = 1.0e1.0e1; }\n",
    ] {
        let ids = pipeline(text);
        assert!(
            ids.iter()
                .any(|id| id.starts_with("lex.") || id.starts_with("parse.")),
            "{text} reached typeck without a lexical or syntactic error: {ids:?}"
        );
    }
}

#[test]
fn float_literals_follow_the_lexical_grammar() {
    for text in [
        "fn f() { let x = 1.0; }\n",
        "fn f() { let x = 1.0e10; }\n",
        "fn f() { let x = 1e10; }\n",
        "fn f() { let x = 2.0f32; }\n",
    ] {
        assert!(pipeline(text).is_empty(), "{text}: {:?}", pipeline(text));
    }
    assert!(
        pipeline("fn f() { let x = 1.; }\n")
            .iter()
            .any(|id| id == "lex.float_requires_fraction")
    );
    assert!(
        pipeline("fn f() { let x = 1e; }\n")
            .iter()
            .any(|id| id == "lex.invalid_exponent")
    );
}

#[test]
fn unsuffixed_float_literals_accept_the_f16_annotation() {
    for text in [
        "fn f() { let h: f16 = 1.0; }\n",
        "fn f() { let g: f16 = 1.0f16; }\n",
        "fn f() { let d: f64 = 1.0; }\n",
    ] {
        assert!(pipeline(text).is_empty(), "{text}: {:?}", pipeline(text));
    }
}
