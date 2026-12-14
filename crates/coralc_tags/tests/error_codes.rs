//! Error-code coverage for the tag analysis (`编译器设计` §17.4): every
//! `E-TAG-*`/`W-TAG-*` code the analysis can issue is produced by at least
//! one crafted program here, and the code string is asserted. Codes already
//! asserted by the corpus harness (`E-TAG-001/003/004/008/012/013/014`) are
//! covered there; this suite fills the remaining diagnostics.

use coralc_diag::Severity;
use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::{expand, hir};
use coralc_lexer::lex;
use coralc_span::SourceMap;
use coralc_tags::{TagOutput, check};

/// Runs the pipeline up to the tag analysis; `None` means a stage before MIR
/// rejected the program.
fn analyze(text: &str) -> Option<TagOutput> {
    let mut map = SourceMap::new();
    let id = map.add_file("coverage.coral", text);
    let source = map.file(id).expect("registered file");
    let lexed = lex(source);
    assert!(
        lexed.diagnostics.is_empty(),
        "sample must lex cleanly: {:?}",
        lexed.diagnostics
    );
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    assert!(
        !parsed.has_errors(),
        "sample must parse cleanly: {:?}",
        parsed.diagnostics
    );
    let cfg_set = CfgSet::new();
    let cfg = cfg::cfg_for_file(&cfg_set, &parsed.file, source).ok()?;
    let expanded = expand::expand(&parsed.file, &cfg, source);
    assert!(
        expanded.diagnostics.is_empty(),
        "sample must expand cleanly: {:?}",
        expanded.diagnostics
    );
    let lowered = hir::lower(&expanded.file, &cfg, source);
    assert!(
        lowered.diagnostics.is_empty(),
        "sample must lower cleanly: {:?}",
        lowered.diagnostics
    );
    let checked = coralc_typeck::check_crate(&lowered.krate, source);
    assert!(
        !checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error),
        "sample must typecheck cleanly: {:?}",
        checked.diagnostics
    );
    let bodies = coralc_mir::build(&lowered.krate, &checked, source);
    Some(check(&lowered.krate, &bodies, source))
}

/// Asserts that the sample reports `code` on a diagnostic with `message`.
fn assert_reports(text: &str, code: &str, message: &str) {
    let output = analyze(text).expect("sample reaches the tag analysis");
    let rendered: Vec<String> = output
        .diagnostics
        .iter()
        .map(|diagnostic| {
            format!(
                "{} ({})",
                diagnostic.message_id.as_str(),
                diagnostic.code.as_str()
            )
        })
        .collect();
    assert!(
        output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code.as_str() == code
                && diagnostic.message_id.as_str() == message),
        "expected `{message}` with code `{code}`, got: {rendered:?}"
    );
}

#[test]
fn tag_cycles_report_e_tag_002() {
    assert_reports(
        "tag a = b;\ntag b = a;\nfn main() {}\n",
        "E-TAG-002",
        "tag.cycle",
    );
}

#[test]
fn unproven_return_guarantees_report_e_tag_005() {
    assert_reports(
        "\
tag checked;

fn bad() -> i32 with checked {
    0
}

fn main() {}
",
        "E-TAG-005",
        "tag.guarantee_unproven",
    );
}

#[test]
fn unproven_ensures_report_e_tag_006() {
    assert_reports(
        "\
fn bad(v: &mut Vec<i32>) ensures v: ascending {
}

fn main() {}
",
        "E-TAG-006",
        "tag.ensures_unproven",
    );
}

#[test]
fn false_tag_checks_report_e_tag_007() {
    assert_reports(
        "\
#[trusted]
fn read_request() -> String with dirty;

fn main() {
    let raw = read_request();
    raw#(!dirty);
}
",
        "E-TAG-007",
        "tag.check_false",
    );
}

#[test]
fn checks_on_moved_places_report_e_tag_009() {
    assert_reports(
        "\
fn main() {
    let v: Vec<i32> <- vec![1, 2, 3];
    let w <- v;
    v#sorted;
    w#sorted;
}
",
        "E-TAG-009",
        "tag.invalid_place",
    );
}

#[test]
fn contract_clauses_on_unknown_parameters_report_e_tag_010() {
    assert_reports(
        "\
fn bad(x: &mut Vec<i32>) ensures y: ascending {
}

fn main() {}
",
        "E-TAG-010",
        "tag.invalid_target",
    );
}

#[test]
fn element_level_checks_report_e_tag_011() {
    assert_reports(
        "\
fn main() {
    let v <- vec![1, 2, 3];
    v[0]#ascending;
}
",
        "E-TAG-011",
        "tag.element_level",
    );
}

#[test]
fn trusted_boundaries_report_w_tag_002() {
    assert_reports(
        "\
#[trusted]
fn boundary() -> i32;

fn main() {}
",
        "W-TAG-002",
        "tag.trusted_function",
    );
}
