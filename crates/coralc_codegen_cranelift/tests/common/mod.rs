//! Shared front-end harness for the backend test suites.

#![allow(dead_code)]

use coralc_diag::Severity;
use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::{expand, hir};
use coralc_lexer::lex;
use coralc_span::SourceMap;

/// Runs the front end, MIR construction and monomorphization.
///
/// # Panics
///
/// Panics with the collected diagnostics when any stage reports an error, so a
/// fixture regression names the failing stage instead of returning `None`.
pub(crate) fn monomorphize(text: &str) -> coralc_mono::MonoOutput {
    let mut map = SourceMap::new();
    let id = map.add_file("codegen-test.coral", text);
    let source = map.file(id).expect("registered source file");
    let lexed = lex(source);
    assert!(
        lexed.diagnostics.is_empty(),
        "lexing failed: {:?}",
        lexed.diagnostics
    );
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    assert!(
        !parsed.has_errors(),
        "parsing failed: {:?}",
        parsed.diagnostics
    );
    let cfg_set = CfgSet::new();
    let file_cfg = cfg::cfg_for_file(&cfg_set, &parsed.file, source).expect("file tags");
    let expanded = expand::expand(&parsed.file, &file_cfg, source);
    assert!(
        expanded.diagnostics.is_empty(),
        "expansion failed: {:?}",
        expanded.diagnostics
    );
    let lowered = hir::lower(&expanded.file, &file_cfg, source);
    assert!(
        lowered.diagnostics.is_empty(),
        "HIR lowering failed: {:?}",
        lowered.diagnostics
    );
    let checked = coralc_typeck::check_crate(&lowered.krate, source);
    let errors: Vec<_> = checked
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "type checking failed: {errors:?}");
    let bodies = coralc_mir::build(&lowered.krate, &checked, source);
    for body in &bodies {
        let failures = coralc_mir::verify(body);
        assert!(
            failures.is_empty(),
            "MIR of {} is invalid: {failures:?}",
            body.name
        );
    }
    let output = coralc_mono::monomorphize(&bodies, &checked);
    let mono_errors: Vec<_> = output
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .collect();
    assert!(
        mono_errors.is_empty(),
        "monomorphization failed: {mono_errors:?}"
    );
    output
}
