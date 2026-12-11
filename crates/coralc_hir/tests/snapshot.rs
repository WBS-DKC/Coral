//! Golden HIR snapshot for a representative lowered program.

use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::{dump, expand, hir};
use coralc_lexer::lex;
use coralc_span::SourceMap;

const SOURCE: &str = r#"#![tags(gpu)]
#[when(gpu)]
fn kept(v: i32) -> i32 {
    do { step(); } while ready;
    let a <- v;
    let b = a;
    b
}
#[when(!gpu)]
fn dropped() {}
"#;

#[test]
fn hir_dump_matches_golden_snapshot() {
    let mut map = SourceMap::new();
    let id = map.add_file("snapshot.coral", SOURCE);
    let source = map.file(id).expect("registered file");
    let lexed = lex(source);
    assert!(lexed.diagnostics.is_empty());
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    assert!(!parsed.has_errors());
    let cfg = cfg::cfg_for_file(&CfgSet::new(), &parsed.file, source).expect("valid cfg");
    let expanded = expand::expand(&parsed.file, &cfg, source);
    assert!(expanded.diagnostics.is_empty());
    let lowered = hir::lower(&expanded.file, &cfg, source);
    assert!(lowered.diagnostics.is_empty());
    insta::assert_snapshot!(dump(&lowered.krate));
}
