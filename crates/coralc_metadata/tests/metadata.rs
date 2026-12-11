//! Metadata rendering, roundtrip and validation tests.

use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::expand;
use coralc_hir::hir;
use coralc_lexer::lex;
use coralc_metadata::{BuildOptions, FORMAT_VERSION, MAGIC, Metadata, MetadataError, build};
use coralc_span::{SourceFile, SourceMap};

const SOURCE: &str = r#"
#[repr(C)]
pub struct Vec2<T> { pub x: T, pub y: T }

pub fn norm<T: Float>(v: &Vec2<T>) -> T where T: Copy { v.x }

pub fn search(v: &[i32]) -> usize ensures v: ascending { 0 }

trait Scaled { fn scaled(&self) -> Self; }

impl<T: Copy> Scaled for Vec2<T> { fn scaled(&self) -> Self { *self } }

mod math { pub fn dot(a: f32) -> f32 { a } }

#[repr(C)]
pub struct Mat4 { pub m: [f32; 16] }

extern "C" { fn engine_apply(model: *const Mat4, dt: f32); }

pub extern "C" fn coral_tick(dt: f32) {}

tag sorted = ascending | descending;

tag pinned fragile;
"#;

const MACRO_SOURCE: &str = r#"
macro twice { ($x:expr) => { $x }; }

fn main() { let _ = twice!(1); }
"#;

fn with_source<T>(text: &str, check: impl FnOnce(&SourceFile, &hir::HirCrate) -> T) -> T {
    let mut map = SourceMap::new();
    let id = map.add_file("test.coral", text);
    let source = map.file(id).expect("registered file");
    let lexed = lex(source);
    assert!(lexed.diagnostics.is_empty(), "unexpected lex diagnostics");
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    assert!(!parsed.has_errors(), "unexpected parse errors");
    let cfg_set = CfgSet::new();
    let cfg = cfg::cfg_for_file(&cfg_set, &parsed.file, source).expect("valid cfg");
    let expanded = expand::expand(&parsed.file, &cfg, source);
    assert!(
        expanded.diagnostics.is_empty(),
        "unexpected expansion diagnostics: {:?}",
        expanded.diagnostics
    );
    let lowered = hir::lower(&expanded.file, &cfg, source);
    assert!(
        lowered.diagnostics.is_empty(),
        "unexpected lowering diagnostics: {:?}",
        lowered.diagnostics
    );
    check(source, &lowered.krate)
}

fn build_source(text: &str, options: &BuildOptions) -> Metadata {
    with_source(text, |source, krate| {
        build(krate, source, options).expect("metadata")
    })
}

fn item<'a>(metadata: &'a Metadata, def_id: &str) -> &'a coralc_metadata::ItemMetadata {
    metadata
        .items
        .iter()
        .find(|item| item.def_id == def_id)
        .unwrap_or_else(|| panic!("missing item {def_id}"))
}

fn tag<'a>(metadata: &'a Metadata, name: &str) -> &'a coralc_metadata::TagDeclMetadata {
    metadata
        .tag_decls
        .iter()
        .find(|tag| tag.name == name)
        .unwrap_or_else(|| panic!("missing tag {name}"))
}

#[test]
fn renders_canonical_item_signatures() {
    let metadata = build_source(SOURCE, &BuildOptions::default());
    assert_eq!(metadata.items.len(), 9);
    assert_eq!(metadata.items[0].def_id, "crate::Vec2");

    let vec2 = item(&metadata, "crate::Vec2");
    assert_eq!(vec2.kind, "struct");
    assert_eq!(vec2.visibility, "pub");
    assert!(vec2.repr_c);
    assert_eq!(vec2.attributes, ["#[repr(C)]"]);
    assert_eq!(vec2.signature.generics, ["T"]);
    assert_eq!(vec2.signature.params, ["x: T", "y: T"]);
    assert!(vec2.signature.ret.is_none());

    let norm = item(&metadata, "crate::norm");
    assert_eq!(norm.kind, "fn");
    assert_eq!(norm.signature.generics, ["T: Float"]);
    assert_eq!(norm.signature.params, ["v: &Vec2<T>"]);
    assert_eq!(norm.signature.ret.as_deref(), Some("T"));
    assert_eq!(
        norm.signature.where_clause.as_deref(),
        Some("where T: Copy")
    );

    let search = item(&metadata, "crate::search");
    assert_eq!(
        search.signature.contracts.as_deref(),
        Some("ensures v: ascending")
    );
    assert_eq!(search.signature.params, ["v: &[i32]"]);

    let scaled = item(&metadata, "crate::Scaled");
    assert_eq!(scaled.kind, "trait");
    assert_eq!(scaled.signature.params, ["fn scaled(&self) -> Self"]);
    assert!(scaled.signature.supertraits.is_empty());

    let math = item(&metadata, "crate::math");
    assert_eq!(math.kind, "mod");
    let dot = item(&metadata, "crate::math::dot");
    assert_eq!(dot.path, ["crate", "math", "dot"]);

    let mat4 = item(&metadata, "crate::Mat4");
    assert!(mat4.repr_c);
    assert_eq!(mat4.signature.params, ["m: [f32; 16]"]);

    let engine_apply = item(&metadata, "crate::engine_apply");
    assert_eq!(engine_apply.visibility, "private");
    assert_eq!(engine_apply.abi.as_deref(), Some("C"));
    assert_eq!(
        engine_apply.signature.params,
        ["model: *const Mat4", "dt: f32"]
    );

    let coral_tick = item(&metadata, "crate::coral_tick");
    assert_eq!(coral_tick.visibility, "pub");
    assert_eq!(coral_tick.abi.as_deref(), Some("C"));
}

#[test]
fn records_trait_impls_tags_and_macros() {
    let metadata = build_source(SOURCE, &BuildOptions::default());
    assert_eq!(metadata.trait_impls.len(), 1);
    let entry = &metadata.trait_impls[0];
    assert_eq!(entry.impl_id, "crate::<impl Scaled for Vec2<T>>");
    assert_eq!(entry.trait_id, "Scaled");
    assert_eq!(entry.self_ty, "Vec2<T>");
    assert_eq!(entry.generics, ["T: Copy"]);
    assert!(entry.where_clause.is_none());
    assert_eq!(
        entry.method_ids,
        ["crate::<impl Scaled for Vec2<T>>::scaled"]
    );

    assert_eq!(metadata.tag_decls.len(), 2);
    let sorted = tag(&metadata, "sorted");
    assert_eq!(sorted.path, ["crate", "sorted"]);
    assert_eq!(sorted.visibility, "private");
    assert!(sorted.modifiers.is_empty());
    assert_eq!(sorted.definition.as_deref(), Some("ascending | descending"));
    assert!(!sorted.builtin);
    let pinned = tag(&metadata, "pinned");
    assert_eq!(pinned.modifiers, ["fragile"]);
    assert!(pinned.definition.is_none());

    let macro_metadata = build_source(MACRO_SOURCE, &BuildOptions::default());
    assert_eq!(macro_metadata.macros.len(), 1);
    let entry = &macro_metadata.macros[0];
    assert_eq!(entry.name, "twice");
    assert_eq!(entry.arms, 1);
    assert_eq!(entry.kind, "declarative");
    assert_eq!(entry.definition_hash.len(), 64);
    assert!(entry.definition_hash.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(macro_metadata.source_hash.len(), 64);
}

#[test]
fn roundtrip_preserves_document_and_normalizes_options() {
    let mut options = BuildOptions {
        config_tags: vec!["gpu".to_owned(), "cpu".to_owned(), "gpu".to_owned()],
        runtime_features: vec!["simd".to_owned(), "jit".to_owned()],
        ..BuildOptions::default()
    };
    options.target.cpu_features = vec!["sse4".to_owned(), "avx2".to_owned(), "sse4".to_owned()];
    options.target.gpu_backends = vec!["cuda".to_owned(), "rocm".to_owned()];
    let metadata = build_source(SOURCE, &options);
    assert_eq!(metadata.config_tags, ["cpu", "gpu"]);
    assert_eq!(metadata.runtime_features, ["jit", "simd"]);
    assert_eq!(metadata.target.cpu_features, ["avx2", "sse4"]);
    assert_eq!(metadata.target.gpu_backends, ["cuda", "rocm"]);
    assert_eq!(metadata.magic, MAGIC);
    assert_eq!(metadata.format_version, FORMAT_VERSION);
    assert_eq!(metadata.checksum.len(), 64);

    let first = metadata.to_json().expect("json");
    let second = metadata.to_json().expect("json again");
    assert_eq!(first, second, "serialization must be deterministic");

    let parsed = Metadata::from_json(&first).expect("roundtrip");
    assert_eq!(parsed, metadata);

    let rebuilt = build_source(SOURCE, &options);
    assert_eq!(rebuilt, metadata, "builds must be deterministic");
}

#[test]
fn rejects_tampered_documents() {
    let metadata = build_source(SOURCE, &BuildOptions::default());
    let json = metadata.to_json().expect("json");

    let mut value: serde_json::Value = serde_json::from_str(&json).expect("valid json");
    value["checksum"] = serde_json::Value::String("0".repeat(64));
    let tampered = serde_json::to_string(&value).expect("json");
    assert!(matches!(
        Metadata::from_json(&tampered),
        Err(MetadataError::ChecksumMismatch { .. })
    ));

    let mut value: serde_json::Value = serde_json::from_str(&json).expect("valid json");
    value["magic"] = serde_json::Value::String("NOTCORAL".to_owned());
    let tampered = serde_json::to_string(&value).expect("json");
    assert!(matches!(
        Metadata::from_json(&tampered),
        Err(MetadataError::MagicMismatch { .. })
    ));

    let mut value: serde_json::Value = serde_json::from_str(&json).expect("valid json");
    value["format_version"] =
        serde_json::Value::Number(serde_json::Number::from(u64::from(FORMAT_VERSION) + 1));
    let tampered = serde_json::to_string(&value).expect("json");
    assert!(matches!(
        Metadata::from_json(&tampered),
        Err(MetadataError::UnsupportedVersion { .. })
    ));

    assert!(matches!(
        Metadata::from_json("not json"),
        Err(MetadataError::Json(_))
    ));
}
