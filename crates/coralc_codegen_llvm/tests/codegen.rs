//! End-to-end tests for the LLVM AOT backend.
//!
//! Each test runs the full front end over a fixture, monomorphizes the result
//! and compiles it to an object image, then inspects the image with the
//! `object` crate. Executing the image needs the runtime and a link step,
//! which the driver tests cover on hosts with a linker.

use coralc_codegen::{Backend, CodegenError, ObjectImage, Target};
use coralc_codegen_llvm::{LlvmBackend, host_target, mangle};
use coralc_diag::Severity;
use coralc_hir::cfg::{CfgSet, cfg_for_file};
use coralc_hir::expand::expand;
use coralc_hir::hir::lower;
use coralc_lexer::lex;
use coralc_mir::{build, verify};
use coralc_mono::{MonoOutput, monomorphize};
use coralc_parser::parse;
use coralc_span::SourceMap;
use coralc_typeck::check_crate;
use object::read::{File, Object};
use object::{ObjectSection, ObjectSymbol};

/// Runs the front end, MIR construction and monomorphization.
///
/// # Panics
///
/// Panics with the collected diagnostics when any stage reports an error, so a
/// fixture regression names the failing stage instead of returning `None`.
fn front_end(text: &str) -> MonoOutput {
    let mut map = SourceMap::new();
    let id = map.add_file("codegen-test.coral", text);
    let source = map.file(id).expect("registered source file");
    let lexed = lex(source);
    assert!(
        lexed.diagnostics.is_empty(),
        "lexing failed: {:?}",
        lexed.diagnostics
    );
    let parsed = parse(source, &lexed.tokens);
    assert!(
        !parsed.has_errors(),
        "parsing failed: {:?}",
        parsed.diagnostics
    );
    let cfg_set = CfgSet::new();
    let file_cfg = cfg_for_file(&cfg_set, &parsed.file, source).expect("file tags");
    let expanded = expand(&parsed.file, &file_cfg, source);
    assert!(
        expanded.diagnostics.is_empty(),
        "expansion failed: {:?}",
        expanded.diagnostics
    );
    let lowered = lower(&expanded.file, &file_cfg, source);
    assert!(
        lowered.diagnostics.is_empty(),
        "HIR lowering failed: {:?}",
        lowered.diagnostics
    );
    let checked = check_crate(&lowered.krate, source);
    let errors: Vec<_> = checked
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "type checking failed: {errors:?}");
    let bodies = build(&lowered.krate, &checked, source);
    for body in &bodies {
        let failures = verify(body);
        assert!(
            failures.is_empty(),
            "MIR of {} is invalid: {failures:?}",
            body.name
        );
    }
    let output = monomorphize(&bodies, &checked);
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

fn compile(text: &str) -> (ObjectImage, Target) {
    let target = host_target().expect("the host triple is supported");
    let output = front_end(text);
    let mut backend = LlvmBackend::new(&target).expect("LLVM knows the host triple");
    let image = backend
        .compile(&output, &target)
        .unwrap_or_else(|error| panic!("compilation failed: {error:?}"));
    (image, target)
}

fn symbol_names(image: &ObjectImage) -> Vec<&str> {
    image
        .symbols
        .iter()
        .map(|symbol| symbol.name.as_str())
        .collect()
}

#[test]
fn compiles_scalar_instances_into_an_object() {
    let (image, target) = compile(include_str!("fixtures/scalar.coral"));
    assert_eq!(image.format, target.object_format());
    assert!(!image.bytes.is_empty());
    let names = symbol_names(&image);
    assert!(names.contains(&"_coral_main"), "symbols: {names:?}");
    assert!(names.contains(&"_coral_add"), "symbols: {names:?}");
    assert!(names.contains(&"_coral_is_positive"), "symbols: {names:?}");
    assert!(names.contains(&"_coral_scaled"), "symbols: {names:?}");

    let object = File::parse(&*image.bytes).expect("parseable object image");
    let defined: Vec<String> = object
        .symbols()
        .filter_map(|symbol| symbol.name().ok().map(str::to_owned))
        // Mach-O prepends `_`, so the ABI prefix carries one more underscore.
        .filter(|name| name.trim_start_matches('_').starts_with("coral_"))
        .collect();
    assert!(
        defined.iter().any(|name| name.contains("add")),
        "object symbols: {defined:?}"
    );
    assert!(
        object.sections().any(|section| section.size() > 0),
        "the image carries no code"
    );
}

#[test]
fn object_bytes_are_deterministic() {
    let text = include_str!("fixtures/scalar.coral");
    let (first, _) = compile(text);
    let (second, _) = compile(text);
    assert_eq!(first.bytes, second.bytes);
    assert_eq!(symbol_names(&first), symbol_names(&second));
}

#[test]
fn gives_every_monomorphized_instance_its_own_symbol() {
    let (image, _) = compile(include_str!("fixtures/generic.coral"));
    let names = symbol_names(&image);
    assert!(
        names.contains(&mangle("identity::<i32>").as_str()),
        "symbols: {names:?}"
    );
    assert!(
        names.contains(&mangle("identity::<f64>").as_str()),
        "symbols: {names:?}"
    );
    assert!(
        names.contains(&mangle("identity::<bool>").as_str()),
        "symbols: {names:?}"
    );
    File::parse(&*image.bytes).expect("parseable object image");
}

#[test]
fn reports_shapes_the_backend_does_not_lower_yet() {
    let target = host_target().expect("the host triple is supported");
    let output = front_end(include_str!("fixtures/unsupported.coral"));
    let mut backend = LlvmBackend::new(&target).expect("LLVM knows the host triple");
    let error = backend
        .compile(&output, &target)
        .expect_err("aggregate values are not lowered yet");
    assert!(
        matches!(
            error,
            CodegenError::UnsupportedType { .. } | CodegenError::UnsupportedMir { .. }
        ),
        "unexpected error: {error:?}"
    );
}

#[test]
fn rejects_triples_outside_the_target_table() {
    let error = Target::new("coral-unknown-machine".to_owned())
        .expect_err("the shared table must reject unknown architectures");
    assert!(matches!(error, CodegenError::UnsupportedTarget { .. }));
}

#[test]
fn builds_a_backend_for_the_host() {
    let target = host_target().expect("the host triple is supported");
    let backend = LlvmBackend::new(&target).expect("LLVM knows the host triple");
    assert_eq!(backend.name(), "llvm");
}

/// Matches a section name across object formats: ELF and COFF spell it
/// `.text`, Mach-O `__text`.
fn section_named(name: &str, expected: &str) -> bool {
    name.trim_start_matches(['.', '_']).starts_with(expected)
}

/// Returns the text sections of an object image, sorted by name.
fn text_sections(image: &ObjectImage) -> Vec<(String, Vec<u8>)> {
    let file = File::parse(&*image.bytes).expect("object parses");
    let mut sections: Vec<(String, Vec<u8>)> = file
        .sections()
        .filter_map(|section| {
            let name = section.name().ok()?.to_owned();
            if !section_named(&name, "text") {
                return None;
            }
            Some((name, section.data().ok()?.to_vec()))
        })
        .collect();
    sections.sort_by(|a, b| a.0.cmp(&b.0));
    sections
}

const PLAIN_PROGRAM: &str = "fn source() -> i32 {\n    42\n}\n\nfn classify(value: i32) -> i32 {\n    if value < 0 {\n        -1\n    } else {\n        1\n    }\n}\n\nfn main() -> i32 {\n    let value = source();\n    classify(<- value)\n}\n";

const TAGGED_PROGRAM: &str = "tag stable;\n\n#[trusted]\nfn source() -> i32 with stable {\n    42\n}\n\nfn classify(value: i32 with stable) -> i32 {\n    value#stable;\n    if value < 0 {\n        -1\n    } else {\n        1\n    }\n}\n\nfn main() -> i32 {\n    let value = source();\n    value#stable;\n    classify(<- value)\n}\n";

/// Disassembly-level sampling: tag checks and `trust` statements are erased
/// before code generation (design §7.4), so a tagged twin emits byte-identical
/// machine code.
#[test]
fn tag_checks_and_trust_lower_to_no_code() {
    let (plain, _) = compile(PLAIN_PROGRAM);
    let (tagged, _) = compile(TAGGED_PROGRAM);
    let plain_text = text_sections(&plain);
    assert!(!plain_text.is_empty(), "no text section in the object");
    assert_eq!(
        plain_text,
        text_sections(&tagged),
        "tag checks and trust statements must not emit machine code (design §7.4)"
    );
}

/// The debug-information basis reaches the object file when the target format
/// carries DWARF sections.
#[test]
fn debug_information_basis_reaches_the_object() {
    let (image, target) = compile(include_str!("fixtures/scalar.coral"));
    if target.triple.contains("windows") {
        // COFF carries CodeView instead of DWARF; the metadata is emitted but
        // the section naming differs, so only the ELF/Mach-O paths assert it.
        return;
    }
    let file = File::parse(&*image.bytes).expect("object parses");
    let names: Vec<String> = file
        .sections()
        .filter_map(|section| section.name().ok().map(str::to_owned))
        .collect();
    assert!(
        names.iter().any(|name| section_named(name, "debug_info")),
        "sections: {names:?}"
    );
}
