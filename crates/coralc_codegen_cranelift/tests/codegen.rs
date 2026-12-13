//! End-to-end tests for the Cranelift AOT backend.
//!
//! Each test runs the full front end over a fixture, monomorphizes the result
//! and compiles it to an object image, then inspects the image with the
//! `object` crate. Executing the image needs the runtime and the host linker,
//! which the later D6 slices add.

use coralc_codegen::{Backend, CodegenError, Target};
use coralc_codegen_cranelift::{CraneliftBackend, host_target, mangle};
use object::read::Object;
use object::{ObjectSection, ObjectSymbol};

mod common;

use common::monomorphize;

fn compile(text: &str) -> (coralc_codegen::ObjectImage, Target) {
    let target = host_target().expect("the host triple is supported");
    let output = monomorphize(text);
    let mut backend = CraneliftBackend::new(&target).expect("host instruction set");
    let image = backend
        .compile(&output, &target)
        .unwrap_or_else(|error| panic!("compilation failed: {error:?}"));
    (image, target)
}

fn symbol_names(image: &coralc_codegen::ObjectImage) -> Vec<&str> {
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

    let object = object::read::File::parse(&*image.bytes).expect("parseable object image");
    // Mach-O symbol names carry a leading underscore and the writer's symbol
    // table may list only exported definitions, so the on-disk check asserts
    // the entry symbol; the full per-instance set is covered by image.symbols
    // above (which is the backend's own contract on every format).
    let defined: Vec<String> = object
        .symbols()
        .filter_map(|symbol| symbol.name().ok().map(str::to_owned))
        .filter(|name| name.trim_start_matches('_').starts_with("coral_"))
        .collect();
    assert!(
        defined
            .iter()
            .any(|name| name.trim_start_matches('_').ends_with("coral_main")),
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
    object::read::File::parse(&*image.bytes).expect("parseable object image");
}

#[test]
fn reports_shapes_the_backend_does_not_lower_yet() {
    let target = host_target().expect("the host triple is supported");
    let output = monomorphize(include_str!("fixtures/unsupported.coral"));
    let mut backend = CraneliftBackend::new(&target).expect("host instruction set");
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
    let backend = CraneliftBackend::new(&target).expect("host instruction set");
    assert_eq!(backend.name(), "cranelift");
}

/// Returns the text sections of an object image, sorted by name.
///
/// Selection is by section kind, not by name: COFF/ELF call the section
/// `.text` while Mach-O names it `__text` inside the `__TEXT` segment.
fn text_sections(image: &coralc_codegen::ObjectImage) -> Vec<(String, Vec<u8>)> {
    let file = object::read::File::parse(&*image.bytes).expect("object parses");
    let mut sections: Vec<(String, Vec<u8>)> = file
        .sections()
        .filter(|section| section.kind() == object::SectionKind::Text)
        .filter_map(|section| {
            Some((
                section.name().ok()?.to_owned(),
                section.data().ok()?.to_vec(),
            ))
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
    assert!(!plain_text.is_empty(), "no .text section in the object");
    assert_eq!(
        plain_text,
        text_sections(&tagged),
        "tag checks and trust statements must not emit machine code (design §7.4)"
    );
}
