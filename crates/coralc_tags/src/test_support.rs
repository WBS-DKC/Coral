//! Shared helpers for in-crate tests: run the front end.

use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::expand;
use coralc_hir::hir;
use coralc_hir::hir::HirCrate;
use coralc_lexer::lex;
use coralc_span::SourceFile;

/// Runs lexing, parsing, configuration pruning, expansion and HIR lowering.
pub(crate) fn parse_crate(source: &SourceFile) -> HirCrate {
    let lexed = lex(source);
    assert!(
        lexed.diagnostics.is_empty(),
        "lex errors: {:?}",
        lexed.diagnostics
    );
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    assert!(
        !parsed.has_errors(),
        "parse errors: {:?}",
        parsed.diagnostics
    );
    let cfg_set = CfgSet::new();
    let cfg = cfg::cfg_for_file(&cfg_set, &parsed.file, source).expect("valid cfg");
    let expanded = expand::expand(&parsed.file, &cfg, source);
    assert!(
        expanded.diagnostics.is_empty(),
        "expansion errors: {:?}",
        expanded.diagnostics
    );
    hir::lower(&expanded.file, &cfg, source).krate
}
