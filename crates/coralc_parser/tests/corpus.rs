//! Corpus regression tests for the example programs and negative cases.

use std::fs;
use std::path::{Path, PathBuf};

use coralc_diag::Severity;
use coralc_lexer::lex;
use coralc_span::SourceMap;

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("corpus")
}

fn parse_text(text: &str) -> coralc_parser::ParseOutput {
    let mut map = SourceMap::new();
    let file = map.add_file("test.coral", text);
    let source = map.file(file).expect("registered file");
    let output = lex(source);
    let mut diagnostics = output.diagnostics;
    let trees = coralc_lexer::build_token_trees(source, &output.tokens);
    diagnostics.extend(trees.diagnostics);
    let mut parsed = coralc_parser::parse(source, &output.tokens);
    diagnostics.extend(parsed.diagnostics);
    parsed.diagnostics = diagnostics;
    parsed
}

fn parse_corpus_file(path: &Path) -> coralc_parser::ParseOutput {
    let text = fs::read_to_string(path).expect("read corpus file");
    parse_text(&text)
}

fn error_summary(output: &coralc_parser::ParseOutput) -> String {
    output
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .map(|diagnostic| {
            format!(
                "{} at {}..{}",
                diagnostic.message_id.as_str(),
                diagnostic.primary_span.start,
                diagnostic.primary_span.end
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[test]
fn corpus_matches_manifest() {
    let root = corpus_dir();
    let manifest: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root.join("manifest.json")).expect("read manifest"),
    )
    .expect("valid manifest JSON");

    let mut failures = Vec::new();
    for entry in manifest["examples"]
        .as_array()
        .expect("examples array")
        .iter()
        .chain(
            manifest["negative"]
                .as_array()
                .expect("negative array")
                .iter(),
        )
    {
        let file = entry["file"].as_str().expect("file string");
        let path = root.join(file);
        let output = parse_corpus_file(&path);
        let errors = error_summary(&output);
        match entry["syntax"].as_str().expect("syntax field") {
            "accept" => {
                if !errors.is_empty() {
                    failures.push(format!("{file}: unexpected syntax errors: {errors}"));
                }
            }
            "reject" => {
                let expected = entry["syntax_message_id"]
                    .as_str()
                    .expect("syntax_message_id for reject entry");
                let matched = output.diagnostics.iter().any(|diagnostic| {
                    diagnostic.severity == Severity::Error
                        && diagnostic.message_id.as_str() == expected
                });
                if !matched {
                    failures.push(format!(
                        "{file}: expected syntax error `{expected}`, got: {errors}"
                    ));
                }
            }
            other => failures.push(format!("{file}: unknown syntax expectation `{other}`")),
        }
    }

    assert!(
        failures.is_empty(),
        "corpus expectation failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn corpus_manifest_covers_all_files() {
    let root = corpus_dir();
    let manifest: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root.join("manifest.json")).expect("read manifest"),
    )
    .expect("valid manifest JSON");

    let mut listed = std::collections::BTreeSet::new();
    for section in ["examples", "negative"] {
        for entry in manifest[section].as_array().expect("corpus array") {
            listed.insert(entry["file"].as_str().expect("file string").to_string());
        }
    }

    let mut on_disk = std::collections::BTreeSet::new();
    for directory in ["examples", "negative"] {
        for entry in fs::read_dir(root.join(directory)).expect("read corpus directory") {
            let name = entry
                .expect("directory entry")
                .file_name()
                .into_string()
                .expect("UTF-8 corpus filename");
            if name.ends_with(".coral") {
                on_disk.insert(format!("{directory}/{name}"));
            }
        }
    }

    assert_eq!(listed, on_disk, "manifest entries and corpus files differ");
}

#[test]
fn ast_dump_is_deterministic() {
    let path = corpus_dir().join("examples/E-10.coral");
    let first = coralc_ast::dump(&parse_corpus_file(&path).file);
    let second = coralc_ast::dump(&parse_corpus_file(&path).file);
    assert_eq!(first, second);
    assert!(first.contains("NodeId"));
}

#[test]
fn malformed_token_streams_do_not_panic() {
    let fragments = [
        "fn ",
        "proc ",
        "struct ",
        "enum ",
        "trait ",
        "impl ",
        "tag ",
        "const ",
        "static ",
        "type ",
        "mod ",
        "use ",
        "extern ",
        "macro_rules! ",
        "(",
        ")",
        "{",
        "}",
        "[",
        "]",
        "<",
        ">",
        ">>",
        ">=",
        ">>=",
        "::",
        ":",
        ";",
        ",",
        ".",
        "..=",
        "->",
        "=>",
        "<-",
        "=",
        "+",
        "-",
        "*",
        "**",
        "/",
        "%",
        "&",
        "|",
        "^",
        "!",
        "#",
        "@",
        "?",
        "'a ",
        "self",
        "Self",
        "where ",
        "with ",
        "without ",
        "as ",
        "dyn ",
        "impl ",
        "let ",
        "mut ",
        "if ",
        "else ",
        "match ",
        "loop ",
        "while ",
        "for ",
        "in ",
        "break ",
        "continue ",
        "return ",
        "unsafe ",
        "async ",
        "await ",
        "move ",
        "launch ",
        "assert! ",
        "x",
        "T",
        "i32",
        "0",
        "1.0",
        "\"s\"",
        "'c'",
        "_",
    ];
    let mut state = 0x5eed_u64;
    for _ in 0..256 {
        let mut source = String::new();
        for _ in 0..64 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let index = usize::try_from(state % fragments.len() as u64).expect("index fits");
            source.push_str(fragments[index]);
            source.push(' ');
        }
        let _ = parse_text(&source);
    }
}

#[test]
fn ast_snapshot_of_binary_search() {
    let path = corpus_dir().join("examples/E-10.coral");
    let dump = coralc_ast::dump(&parse_corpus_file(&path).file);
    insta::assert_snapshot!(dump);
}
