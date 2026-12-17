//! End-to-end tests for MIR borrow checking.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use coralc_diag::diagnostic::DiagnosticArg;
use coralc_diag::{Diagnostic, Severity};
use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::{expand, hir};
use coralc_lexer::lex;
use coralc_span::SourceMap;
use coralc_typeck::{CheckOutput, check_crate};

struct Compiled {
    bodies: Vec<coralc_mir::Body>,
    checked: CheckOutput,
}

/// Runs the full front end plus MIR construction; `None` means a stage before
/// borrow checking rejected the source, mirroring the driver.
fn try_compile(text: &str) -> Option<Compiled> {
    let mut map = SourceMap::new();
    let id = map.add_file("borrowck-test.coral", text);
    let source = map.file(id)?;
    let lexed = lex(source);
    if !lexed.diagnostics.is_empty() {
        return None;
    }
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    if parsed.has_errors() {
        return None;
    }
    let cfg_set = CfgSet::new();
    let file_cfg = cfg::cfg_for_file(&cfg_set, &parsed.file, source).ok()?;
    let expanded = expand::expand(&parsed.file, &file_cfg, source);
    if !expanded.diagnostics.is_empty() {
        return None;
    }
    let lowered = hir::lower(&expanded.file, &file_cfg, source);
    if !lowered.diagnostics.is_empty() {
        return None;
    }
    let checked = check_crate(&lowered.krate, source);
    if checked
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        return None;
    }
    let bodies = coralc_mir::build(&lowered.krate, &checked, source);
    Some(Compiled { bodies, checked })
}

fn check_text(text: &str) -> Vec<Diagnostic> {
    let compiled = try_compile(text).expect("test source compiles");
    coralc_borrowck::check(&compiled.bodies, &compiled.checked)
}

fn errors(diagnostics: &[Diagnostic]) -> Vec<&Diagnostic> {
    diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .collect()
}

fn ids(diagnostics: &[Diagnostic]) -> Vec<String> {
    errors(diagnostics)
        .iter()
        .map(|diagnostic| {
            format!(
                "{} {}",
                diagnostic.code.as_str(),
                diagnostic.message_id.as_str()
            )
        })
        .collect()
}

const SIGNATURE: &str = r#"
fn leak<'a>(x: &i32) -> &'a i32 { x }

fn captured<'a>(x: &'a i32, y: &'a i32) -> &'a i32 { if *x > 0 { x } else { y } }

fn elided(x: &i32) -> &i32 { x }

fn main() {}
"#;

const USE_AFTER_MOVE: &str = r#"
fn main() {
    let a = vec![1, 2, 3];
    let b <- a;
    println!("{}", a.len());
}
"#;

const BORROW_CONFLICT: &str = r#"
fn main() {
    let mut v = vec![1, 2, 3];
    let r = &v[0];
    v.push(4);
    println!("{}", r);
}
"#;

const RETURNED_LOCAL: &str = r#"
fn dangle<'a>(x: &'a i32) -> &'a i32 {
    let y = 5;
    &y
}
"#;

const PARTIAL_MOVE: &str = r#"
struct Pair { left: i32, right: i32 }

fn main() {
    let mut pair = Pair { left: 1, right: 2 };
    let moved <- pair.left;
    let copy = pair.right;
    pair.left = 3;
    let left_again = pair.left;
    println!("{} {} {}", moved, copy, left_again);
}
"#;

const PARTIAL_REUSE: &str = r#"
struct Pair { left: i32, right: i32 }

fn main() {
    let pair = Pair { left: 1, right: 2 };
    let moved <- pair.left;
    let again = pair.left;
    println!("{} {}", moved, again);
}
"#;

#[test]
fn signature_regions_must_be_captured() {
    let diagnostics = check_text(SIGNATURE);
    assert_eq!(ids(&diagnostics), vec!["E-TY-009 ty.ref_return_region"]);
    let argument = diagnostics[0]
        .args
        .get("lifetime")
        .expect("lifetime argument");
    assert_eq!(argument, &DiagnosticArg::String("a".to_owned()));
}

#[test]
fn use_after_move_is_reported_with_origin() {
    let diagnostics = check_text(USE_AFTER_MOVE);
    assert_eq!(ids(&diagnostics), vec!["E-TY-020 ty.use_after_move"]);
    let label_ids: Vec<&str> = diagnostics[0]
        .labels
        .iter()
        .map(|label| label.message_id.as_str())
        .collect();
    assert_eq!(label_ids, vec!["ty.use_after_move_origin"]);
}

#[test]
fn borrow_conflicts_report_the_loan() {
    let diagnostics = check_text(BORROW_CONFLICT);
    assert_eq!(ids(&diagnostics), vec!["E-TY-020 ty.borrow_conflict"]);
    let label_ids: Vec<&str> = diagnostics[0]
        .labels
        .iter()
        .map(|label| label.message_id.as_str())
        .collect();
    assert_eq!(label_ids, vec!["ty.borrow_conflict_loan"]);
}

#[test]
fn returned_local_reference_is_reported() {
    let diagnostics = check_text(RETURNED_LOCAL);
    assert_eq!(ids(&diagnostics), vec!["E-TY-009 ty.return_local_ref"]);
}

#[test]
fn partial_moves_allow_sibling_access_and_reinit() {
    assert!(errors(&check_text(PARTIAL_MOVE)).is_empty());
}

#[test]
fn partial_move_then_reuse_is_reported() {
    let diagnostics = check_text(PARTIAL_REUSE);
    assert_eq!(ids(&diagnostics), vec!["E-TY-020 ty.use_after_move"]);
}

#[test]
fn second_mutable_borrow_is_a_conflict() {
    // Regression: two `&mut` loans of the same place used while both are
    // live must be rejected (mutable aliasing).
    let diagnostics = check_text(
        r#"
fn main() {
    let mut x = 1;
    let p = &mut x;
    let q = &mut x;
    *q = 3;
    *p = 2;
}
"#,
    );
    assert_eq!(ids(&diagnostics), vec!["E-TY-020 ty.borrow_conflict"]);
}

#[test]
fn disjoint_field_borrows_are_clean() {
    let diagnostics = check_text(
        r#"
struct Pair { a: i32, b: i32 }
fn main() {
    let mut s = Pair { a: 1, b: 2 };
    let pa = &mut s.a;
    let pb = &mut s.b;
    *pa = 10;
    *pb = 20;
}
"#,
    );
    assert!(errors(&diagnostics).is_empty());
}

#[test]
fn accesses_through_the_loan_carrier_are_clean() {
    // Writes and reads through the reference that carries the loan never
    // conflict with that loan.
    let diagnostics = check_text(
        r#"
fn main() {
    let mut x = 1;
    let p = &mut x;
    *p = 2;
    let y = *p;
    let _ = y;
}
"#,
    );
    assert!(errors(&diagnostics).is_empty());
}

#[test]
fn sequential_borrows_are_clean() {
    let diagnostics = check_text(
        r#"
fn saxpy(a: f32, x: &[f32], y: &mut [f32]) {
    let mut i = 0usize;
    while i < 3 {
        y[i] = a * x[i] + y[i];
        i = i + 1;
    }
}

fn main() {
    let x = [1.0f32, 2.0, 3.0];
    let mut y = [10.0f32, 20.0, 30.0];
    saxpy(2.0, &x, &mut y);
    println!("{} {} {}", y[0], y[1], y[2]);
}
"#,
    );
    assert!(errors(&diagnostics).is_empty(), "{:?}", ids(&diagnostics));
}

fn render_location(text: &str, offset: u32) -> String {
    let start = usize::try_from(offset).expect("offset fits usize");
    let line = text[..start].lines().count().max(1);
    let line_start = text[..start].rfind('\n').map_or(0, |index| index + 1);
    format!("{line}:{}", start - line_start + 1)
}

fn render_args(args: &BTreeMap<String, DiagnosticArg>) -> String {
    args.iter()
        .map(|(name, value)| {
            let value = match value {
                DiagnosticArg::String(text)
                | DiagnosticArg::Ident(text)
                | DiagnosticArg::TypeName(text) => text.clone(),
                other => format!("{other:?}"),
            };
            format!("{name}={value}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn render_diagnostics(text: &str, diagnostics: &[Diagnostic]) -> String {
    let mut lines = Vec::new();
    for diagnostic in errors(diagnostics) {
        let mut line = format!(
            "{} {} {}",
            render_location(text, diagnostic.primary_span.start),
            diagnostic.code.as_str(),
            diagnostic.message_id.as_str()
        );
        let args = render_args(&diagnostic.args);
        if !args.is_empty() {
            line.push(' ');
            line.push_str(&args);
        }
        for label in &diagnostic.labels {
            line.push_str(&format!(
                " | {} {} {}",
                render_location(text, label.span.start),
                label.message_id.as_str(),
                render_args(&label.args)
            ));
        }
        lines.push(line);
    }
    lines.join("\n")
}

#[test]
fn borrowck_diagnostics_snapshot() {
    let sources = [
        ("use-after-move", USE_AFTER_MOVE),
        ("borrow-conflict", BORROW_CONFLICT),
        ("returned-local", RETURNED_LOCAL),
        ("signature", SIGNATURE),
    ];
    let mut sections = Vec::new();
    for (name, text) in sources {
        let rendered = render_diagnostics(text, &check_text(text));
        sections.push(format!("## {name}\n{rendered}"));
    }
    insta::assert_snapshot!(sections.join("\n\n"));
}

fn corpus_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("coralc_parser")
        .join("tests")
        .join("corpus")
}

fn check_file(path: &Path) -> Option<Vec<Diagnostic>> {
    let text = fs::read_to_string(path).expect("read corpus file");
    let compiled = try_compile(&text)?;
    Some(coralc_borrowck::check(&compiled.bodies, &compiled.checked))
}

#[test]
fn corpus_examples_are_borrow_clean() {
    let root = corpus_root().join("examples");
    let mut files: Vec<_> = fs::read_dir(&root)
        .expect("examples directory")
        .map(|entry| entry.expect("directory entry").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "coral")
        })
        .collect();
    files.sort();
    assert!(files.len() >= 30, "corpus shrank unexpectedly: {files:?}");
    let mut compiled = 0;
    let mut failures = Vec::new();
    for path in &files {
        let Some(diagnostics) = check_file(path) else {
            continue;
        };
        compiled += 1;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let found = errors(&diagnostics);
        if name == "E-02-2.coral" {
            let codes: Vec<&str> = found.iter().map(|d| d.code.as_str()).collect();
            if codes != vec!["E-TY-020"] {
                failures.push(format!("{name}: expected one E-TY-020, got {codes:?}"));
            }
        } else if !found.is_empty() {
            failures.push(format!(
                "{name}: {}",
                found
                    .iter()
                    .map(|d| format!("{} {}", d.code.as_str(), d.message_id.as_str()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    assert!(
        compiled >= 30,
        "expected most examples to lower, got {compiled}"
    );
    assert!(
        failures.is_empty(),
        "borrowck example failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn corpus_negatives_are_caught() {
    let root = corpus_root().join("negative");
    for name in ["N-02.coral", "N-03.coral"] {
        let diagnostics = check_file(&root.join(name)).expect("negative lowers");
        let found = errors(&diagnostics);
        assert!(
            found.iter().any(|d| d.code.as_str() == "E-TY-020"),
            "{name}: expected E-TY-020, got {:?}",
            ids(&diagnostics)
        );
    }
}

#[test]
fn nested_tuple_let_is_bounded_not_overflowing() {
    let mut expr = String::from("1u8");
    for k in 2..=55 {
        expr = format!("({expr}, {k}u8)");
    }
    let text = format!("fn build() {{ let x = {expr}; let _ = x; }}\n");
    if let Some(compiled) = try_compile(&text) {
        let diagnostics = coralc_borrowck::check(&compiled.bodies, &compiled.checked);
        assert!(errors(&diagnostics).is_empty(), "{:?}", ids(&diagnostics));
    }
}

#[test]
fn nested_tuple_depth_512_is_diagnosed_before_borrowck() {
    let mut expr = String::from("1u8");
    for k in 2..=512 {
        expr = format!("({expr}, {k}u8)");
    }
    assert!(try_compile(&format!("fn build() {{ let x = {expr}; let _ = x; }}\n")).is_none());
}
