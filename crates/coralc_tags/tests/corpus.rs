//! Tag corpus harness: tag examples must analyze cleanly and tag negatives
//! must report the `semantic_code` recorded in the manifest. The snapshot
//! records the diagnostics together with their state provenance.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use coralc_diag::Severity;
use coralc_diag::diagnostic::{Diagnostic, DiagnosticArg};
use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::{expand, hir};
use coralc_lexer::lex;
use coralc_span::SourceMap;
use coralc_tags::{TagOutput, check};

const DEFERRED_EXAMPLES: &[&str] = &[
    "examples/E-27.coral",
    "examples/E-27-2.coral",
    "examples/E-28.coral",
];

/// Negatives whose expected code belongs to a stage before the tag analysis
/// (`N-04`..`N-11` are the D5-owned ones).
fn is_tag_code(code: &str) -> bool {
    code.starts_with("E-TAG-")
}

fn corpus_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("coralc_parser")
        .join("tests")
        .join("corpus")
}

struct FileResult {
    text: String,
    output: Option<TagOutput>,
}

/// Runs the pipeline up to the tag analysis; `None` means a stage before MIR
/// rejected the file (those examples are deferred to later slices).
fn analyze_file(path: &Path) -> FileResult {
    analyze_text(fs::read_to_string(path).expect("read corpus file"))
}

fn analyze_text(text: String) -> FileResult {
    let mut map = SourceMap::new();
    let id = map.add_file("corpus.coral", &text);
    let source = map.file(id).expect("registered file");
    let lexed = lex(source);
    if !lexed.diagnostics.is_empty() {
        return FileResult { text, output: None };
    }
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    if parsed.has_errors() {
        return FileResult { text, output: None };
    }
    let cfg_set = CfgSet::new();
    let Some(cfg) = cfg::cfg_for_file(&cfg_set, &parsed.file, source).ok() else {
        return FileResult { text, output: None };
    };
    let expanded = expand::expand(&parsed.file, &cfg, source);
    if !expanded.diagnostics.is_empty() {
        return FileResult { text, output: None };
    }
    let lowered = hir::lower(&expanded.file, &cfg, source);
    if !lowered.diagnostics.is_empty() {
        return FileResult { text, output: None };
    }
    let checked = coralc_typeck::check_crate(&lowered.krate, source);
    if checked
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        return FileResult { text, output: None };
    }
    let bodies = coralc_mir::build(&lowered.krate, &checked, source);
    let output = check(&lowered.krate, &bodies, source);
    FileResult {
        text,
        output: Some(output),
    }
}

fn tag_errors(output: &TagOutput) -> Vec<&Diagnostic> {
    output
        .diagnostics
        .iter()
        .filter(|diagnostic| {
            diagnostic.severity == Severity::Error && is_tag_code(diagnostic.code.as_str())
        })
        .collect()
}

fn read_manifest() -> serde_json::Value {
    let root = corpus_root();
    serde_json::from_str(&fs::read_to_string(root.join("manifest.json")).expect("read manifest"))
        .expect("valid manifest JSON")
}

#[test]
fn corpus_examples_analyze_without_tag_errors() {
    let root = corpus_root();
    let manifest = read_manifest();
    let mut failures = Vec::new();
    for entry in manifest["examples"].as_array().expect("examples array") {
        let file = entry["file"].as_str().expect("file string");
        if DEFERRED_EXAMPLES.contains(&file) {
            continue;
        }
        let result = analyze_file(&root.join(file));
        let Some(output) = result.output else {
            continue;
        };
        let errors = tag_errors(&output);
        if !errors.is_empty() {
            let summary: Vec<String> = errors
                .iter()
                .map(|diagnostic| {
                    format!(
                        "{} ({})",
                        diagnostic.message_id.as_str(),
                        diagnostic.code.as_str()
                    )
                })
                .collect();
            failures.push(format!("{file}: {}", summary.join(", ")));
        }
    }
    assert!(
        failures.is_empty(),
        "example tag failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn corpus_negatives_report_tag_codes() {
    let root = corpus_root();
    let manifest = read_manifest();
    let mut checked = 0usize;
    let mut failures = Vec::new();
    for entry in manifest["negative"].as_array().expect("negative array") {
        let Some(expected) = entry["semantic_code"].as_str() else {
            continue;
        };
        if !is_tag_code(expected) {
            continue;
        }
        let file = entry["file"].as_str().expect("file string");
        let result = analyze_file(&root.join(file));
        let Some(output) = result.output else {
            failures.push(format!("{file}: rejected before the tag stage"));
            continue;
        };
        let matched = output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code.as_str() == expected);
        if !matched {
            failures.push(format!("{file}: expected `{expected}`"));
        }
        checked += 1;
    }
    assert_eq!(checked, 8, "expected the eight D5 tag negatives");
    assert!(
        failures.is_empty(),
        "tag negative failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn tag_diagnostics_explain_state_origin_and_repair() {
    let root = corpus_root();
    let result = analyze_file(&root.join("negative/N-04.coral"));
    let output = result.output.expect("N-04 passes the front end");
    let errors = tag_errors(&output);
    assert_eq!(errors.len(), 1, "N-04 reports one tag error");
    let diagnostic = errors[0];
    assert_eq!(diagnostic.code.as_str(), "E-TAG-004");
    let state = diagnostic
        .notes
        .iter()
        .find(|note| note.message_id.as_str() == "tag.state")
        .expect("state note");
    let DiagnosticArg::String(atoms) = state.args.get("atoms").expect("atoms argument") else {
        panic!("atoms must be a string");
    };
    assert!(atoms.contains("ascending=?"), "atoms: {atoms}");
    assert!(atoms.contains("descending=?"), "atoms: {atoms}");
    assert!(atoms.contains("dirty=-"), "atoms: {atoms}");
    assert!(
        diagnostic.labels.iter().any(|label| {
            label.message_id.as_str() == "tag.origin.invalidated"
                && label.span.start == 61
                && label.span.end == 73
        }),
        "expected the `swap` origin label, got: {:?}",
        diagnostic.labels
    );
    assert!(
        diagnostic
            .notes
            .iter()
            .any(|note| note.message_id.as_str() == "tag.help.rebuild"),
        "expected rebuild advice, got: {:?}",
        diagnostic.notes
    );
}

#[test]
fn tag_analysis_is_deterministic() {
    let root = corpus_root();
    for name in [
        "examples/E-12.coral",
        "examples/E-13.coral",
        "examples/E-14.coral",
        "negative/N-04.coral",
        "negative/N-06.coral",
    ] {
        let first = analyze_file(&root.join(name));
        let second = analyze_file(&root.join(name));
        let (Some(first), Some(second)) = (first.output, second.output) else {
            continue;
        };
        assert_eq!(first.reports, second.reports, "{name}: reports differ");
        assert_eq!(
            render_diagnostics(&first.diagnostics),
            render_diagnostics(&second.diagnostics),
            "{name}: diagnostics differ"
        );
    }
}

/// A `trust` claim on a local must discharge the declared return guarantee
/// when that local is returned, and the guarantee must reach the caller
/// through an assignment from the call result temporary (§6.2 takeover,
/// §6.4 return-value state, §7.1 verdict on the return expression).
#[test]
fn trust_claims_discharge_return_guarantees() {
    let text = "\
tag checked;

fn data_check(a : i32) -> i32 with checked {
\tlet t <- if a < 0 { 0 } else { a };
\ttrust t: checked;
\tt
}

fn main() {
\tlet a <- -1;
\tlet b <- data_check(a);
\tb#checked;
}
";
    let result = analyze_text(text.to_owned());
    let output = result.output.expect("sample passes the front end");
    let errors = tag_errors(&output);
    assert!(errors.is_empty(), "unexpected tag errors: {errors:?}");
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

fn render_args(args: &BTreeMap<String, DiagnosticArg>) -> String {
    let rendered: Vec<String> = args
        .iter()
        .map(|(name, value)| format!("{name}={}", render_arg(value)))
        .collect();
    if rendered.is_empty() {
        String::new()
    } else {
        format!(" {}", rendered.join(" "))
    }
}

fn render_diagnostics(diagnostics: &[Diagnostic]) -> Vec<String> {
    diagnostics
        .iter()
        .map(|diagnostic| {
            let severity = match diagnostic.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info => "info",
            };
            let provenance = diagnostic
                .provenance
                .as_ref()
                .map(|value| format!(" provenance={}", value.0))
                .unwrap_or_default();
            let mut line = format!(
                "{} {severity} {}{}{provenance}",
                diagnostic.primary_span.start,
                diagnostic.message_id.as_str(),
                render_args(&diagnostic.args)
            );
            for label in &diagnostic.labels {
                line.push_str(&format!(
                    " | label@{} {}{}",
                    label.span.start,
                    label.message_id.as_str(),
                    render_args(&label.args)
                ));
            }
            for note in &diagnostic.notes {
                line.push_str(&format!(
                    " | note {}{}",
                    note.message_id.as_str(),
                    render_args(&note.args)
                ));
            }
            line
        })
        .collect()
}

fn dump_entry(root: &Path, file: &str) -> String {
    let result = analyze_file(&root.join(file));
    let mut lines = vec![format!("## {file}")];
    let Some(output) = result.output else {
        lines.push("  (rejected before the tag stage)".to_owned());
        return lines.join("\n");
    };
    let mut diagnostics = output.diagnostics;
    coralc_diag::sort_diagnostics(&mut diagnostics);
    if diagnostics.is_empty() {
        lines.push("  (no diagnostics)".to_owned());
        return lines.join("\n");
    }
    for diagnostic in &diagnostics {
        let severity = match diagnostic.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        };
        lines.push(format!(
            "  {} {severity} {}{}",
            render_location(&result.text, diagnostic.primary_span.start),
            diagnostic.message_id.as_str(),
            render_args(&diagnostic.args)
        ));
        if let Some(provenance) = &diagnostic.provenance {
            lines.push(format!("    provenance: {}", provenance.0));
        }
        for label in &diagnostic.labels {
            lines.push(format!(
                "    label {} {}{}",
                render_location(&result.text, label.span.start),
                label.message_id.as_str(),
                render_args(&label.args)
            ));
        }
        for note in &diagnostic.notes {
            lines.push(format!(
                "    note {}{}",
                note.message_id.as_str(),
                render_args(&note.args)
            ));
        }
    }
    lines.join("\n")
}

#[test]
fn corpus_tag_diagnostics_snapshot() {
    let root = corpus_root();
    let manifest = read_manifest();
    let mut sections = Vec::new();
    for entry in manifest["examples"].as_array().expect("examples array") {
        let file = entry["file"].as_str().expect("file string");
        if DEFERRED_EXAMPLES.contains(&file) {
            continue;
        }
        sections.push(dump_entry(&root, file));
    }
    for entry in manifest["negative"].as_array().expect("negative array") {
        let file = entry["file"].as_str().expect("file string");
        sections.push(dump_entry(&root, file));
    }
    insta::assert_snapshot!(sections.join("\n\n"));
}

#[test]
fn tag_state_report_renders_states() {
    let root = corpus_root();
    let result = analyze_file(&root.join("examples/E-12.coral"));
    let output = result.output.expect("E-12 analyzes");
    let copy_sorted = output
        .reports
        .iter()
        .find(|report| report.name == "copy_sorted")
        .expect("report for copy_sorted");
    let rendered = copy_sorted.lines.join("\n");
    assert!(rendered.contains("w: α["), "rendered: {rendered}");
    assert!(rendered.contains("(moved)"), "rendered: {rendered}");
}
