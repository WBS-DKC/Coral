//! Type-check corpus harness: examples must check cleanly and implemented
//! negatives must report the `semantic_code` recorded in the manifest.

use std::fs;
use std::path::{Path, PathBuf};

use coralc_diag::Severity;
use coralc_diag::diagnostic::{Diagnostic, DiagnosticArg};
use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::{expand, hir};
use coralc_lexer::lex;
use coralc_span::SourceMap;
use coralc_typeck::check_crate;

/// Codes owned by stages that do not exist yet: E-TY-020 waits for the D4
/// borrow checker, E-TY-017 for D9 target-feature selection and the E-TAG
/// codes for the D5 tag checker. The manifest keeps them recorded; this
/// harness skips them until those slices land.
const DEFERRED_CODES: &[&str] = &["E-TY-017", "E-TY-020"];

/// Examples that intentionally demonstrate diagnostics; the value lists every
/// code the type checker must currently be able to report for the file.
const EXPECTED_EXAMPLE_CODES: &[(&str, &[&str])] = &[
    ("examples/E-22.coral", &["E-TY-013", "E-TY-021"]),
    ("examples/E-38.coral", &["E-TY-023"]),
];

/// Examples whose programs need type features that arrive with later slices
/// (const-generic tensor shapes land with the D8 tensor model); the harness
/// only requires that they do not panic today.
const DEFERRED_EXAMPLES: &[&str] = &[
    "examples/E-27.coral",
    "examples/E-27-2.coral",
    "examples/E-28.coral",
    "examples/E-40.coral",
];

fn corpus_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("coralc_parser")
        .join("tests")
        .join("corpus")
}

fn check_file(path: &Path) -> Vec<Diagnostic> {
    try_check_file(path).unwrap_or_else(|failure| panic!("{}: {failure}", path.display()))
}

/// Runs the front end; `Err` means a stage before typeck rejected the file and
/// the message names that stage so the snapshot can record the handoff.
fn try_check_file(path: &Path) -> Result<Vec<Diagnostic>, String> {
    try_check_file_with_cfg(path, &CfgSet::new())
}

/// Runs the front end under an explicit tag set (deployment facts).
fn try_check_file_with_cfg(path: &Path, cfg_set: &CfgSet) -> Result<Vec<Diagnostic>, String> {
    let text = fs::read_to_string(path).expect("read corpus file");
    let mut map = SourceMap::new();
    let id = map.add_file("corpus.coral", &text);
    let source = map.file(id).expect("registered file");
    let lexed = lex(source);
    if !lexed.diagnostics.is_empty() {
        return Err(format!("lex errors {:?}", lexed.diagnostics));
    }
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    if parsed.has_errors() {
        return Err(format!("parse errors {:?}", parsed.diagnostics));
    }
    let cfg = cfg::cfg_for_file(cfg_set, &parsed.file, source).expect("valid cfg");
    let expanded = expand::expand(&parsed.file, &cfg, source);
    if !expanded.diagnostics.is_empty() {
        return Err(format!("expansion errors {:?}", expanded.diagnostics));
    }
    let lowered = hir::lower(&expanded.file, &cfg, source);
    if !lowered.diagnostics.is_empty() {
        return Err(format!("lowering errors {:?}", lowered.diagnostics));
    }
    Ok(check_crate(&lowered.krate, source).diagnostics)
}

/// E-39 is two halves behind one deployment tag: the CUDA-qualified kernel
/// type-checks in every build, and the `#[when(gpu_cuda)]` host driver only
/// type-checks once the CUDA family is a deployment fact.
#[test]
fn e39_host_driver_type_checks_under_the_gpu_cuda_tag() {
    let root = corpus_root();
    let cfg_set = CfgSet::new().with_tag("gpu_cuda");
    let diagnostics = try_check_file_with_cfg(&root.join("examples/E-39.coral"), &cfg_set)
        .unwrap_or_else(|failure| panic!("E-39 under gpu_cuda: {failure}"));
    let errors: Vec<&Diagnostic> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .collect();
    assert!(
        errors.is_empty(),
        "E-39 under gpu_cuda reports: {}",
        summarize(&diagnostics)
    );
}

fn summarize(diagnostics: &[Diagnostic]) -> String {
    diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .map(|diagnostic| {
            format!(
                "{} ({})",
                diagnostic.message_id.as_str(),
                diagnostic.code.as_str()
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[test]
fn corpus_examples_type_check_cleanly() {
    let root = corpus_root();
    let manifest: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root.join("manifest.json")).expect("read manifest"),
    )
    .expect("valid manifest JSON");
    let mut failures = Vec::new();
    for entry in manifest["examples"].as_array().expect("examples array") {
        let file = entry["file"].as_str().expect("file string");
        if DEFERRED_EXAMPLES.contains(&file) {
            continue;
        }
        let diagnostics = check_file(&root.join(file));
        let errors: Vec<&Diagnostic> = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Error)
            .collect();
        if let Some((_, expected)) = EXPECTED_EXAMPLE_CODES
            .iter()
            .find(|(name, _)| *name == file)
        {
            let unexpected: Vec<&&Diagnostic> = errors
                .iter()
                .filter(|diagnostic| !expected.contains(&diagnostic.code.as_str()))
                .collect();
            if errors.is_empty() || !unexpected.is_empty() {
                failures.push(format!("{file}: {}", summarize(&diagnostics)));
            }
        } else if !errors.is_empty() {
            failures.push(format!("{file}: {}", summarize(&diagnostics)));
        }
    }
    assert!(
        failures.is_empty(),
        "example type-check failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn corpus_negatives_report_semantic_codes() {
    let root = corpus_root();
    let manifest: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root.join("manifest.json")).expect("read manifest"),
    )
    .expect("valid manifest JSON");
    let mut checked = 0usize;
    let mut failures = Vec::new();
    for entry in manifest["negative"].as_array().expect("negative array") {
        let Some(expected) = entry["semantic_code"].as_str() else {
            continue;
        };
        if DEFERRED_CODES.contains(&expected) || !expected.starts_with("E-TY-") {
            continue;
        }
        let file = entry["file"].as_str().expect("file string");
        let diagnostics = check_file(&root.join(file));
        let matched = diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code.as_str() == expected);
        if !matched {
            failures.push(format!(
                "{file}: expected `{expected}`, got: {}",
                summarize(&diagnostics)
            ));
        }
        checked += 1;
    }
    assert!(
        checked >= 7,
        "expected at least 7 implemented E-TY negatives"
    );
    assert!(
        failures.is_empty(),
        "negative corpus failures:\n{}",
        failures.join("\n")
    );
}

fn render_arg(arg: &DiagnosticArg) -> String {
    match arg {
        DiagnosticArg::String(text)
        | DiagnosticArg::Ident(text)
        | DiagnosticArg::TypeName(text) => {
            format!("\"{text}\"")
        }
        DiagnosticArg::Number(value) => value.to_string(),
        DiagnosticArg::Bool(value) => value.to_string(),
        DiagnosticArg::SpanRef(span) => format!("{}..{}", span.start, span.end),
        DiagnosticArg::List(items) => {
            let rendered: Vec<String> = items.iter().map(render_arg).collect();
            format!("[{}]", rendered.join(", "))
        }
    }
}

fn render_location(text: &str, offset: u32) -> String {
    let start = usize::try_from(offset).expect("offset fits usize");
    let line = text[..start].lines().count().max(1);
    let line_start = text[..start].rfind('\n').map_or(0, |index| index + 1);
    format!("{line}:{}", start - line_start + 1)
}

fn dump_entry(root: &Path, file: &str) -> String {
    let path = root.join(file);
    let text = fs::read_to_string(&path).expect("read corpus file");
    let mut lines = vec![format!("## {file}")];
    let mut diagnostics = match try_check_file(&path) {
        Ok(diagnostics) => diagnostics,
        Err(_) => {
            lines.push("  (rejected before the type stage)".to_owned());
            return lines.join("\n");
        }
    };
    coralc_diag::sort_diagnostics(&mut diagnostics);
    for diagnostic in &diagnostics {
        let severity = match diagnostic.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        };
        let args: Vec<String> = diagnostic
            .args
            .iter()
            .map(|(name, value)| format!("{name}={}", render_arg(value)))
            .collect();
        let args = if args.is_empty() {
            String::new()
        } else {
            format!(" {}", args.join(" "))
        };
        lines.push(format!(
            "  {} {} {}{}",
            render_location(&text, diagnostic.primary_span.start),
            severity,
            diagnostic.message_id.as_str(),
            args
        ));
    }
    if diagnostics.is_empty() {
        lines.push("  (no diagnostics)".to_owned());
    }
    lines.join("\n")
}

#[test]
fn corpus_typeck_diagnostics_snapshot() {
    let root = corpus_root();
    let manifest: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root.join("manifest.json")).expect("read manifest"),
    )
    .expect("valid manifest JSON");
    let mut sections = Vec::new();
    for entry in manifest["examples"].as_array().expect("examples array") {
        let file = entry["file"].as_str().expect("file string");
        sections.push(dump_entry(&root, file));
    }
    for entry in manifest["negative"].as_array().expect("negative array") {
        let file = entry["file"].as_str().expect("file string");
        sections.push(dump_entry(&root, file));
    }
    insta::assert_snapshot!(sections.join("\n\n"));
}
