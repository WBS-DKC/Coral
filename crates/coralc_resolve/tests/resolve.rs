//! Name resolution tests: module graph, namespaces, imports and visibility.

use coralc_diag::Diagnostic;
use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::expand;
use coralc_hir::hir::{self, HirCrate};
use coralc_lexer::lex;
use coralc_resolve::{
    DefKind, ImportTarget, ModuleId, ModuleUnit, Namespace, ResolveOutput, VisibilityClass, resolve,
};
use coralc_span::{SourceFile, SourceMap};

fn lower_with(text: &str, base: &CfgSet) -> HirCrate {
    let mut map = SourceMap::new();
    let id = map.add_file("test.coral", text);
    let source = map.file(id).expect("registered file");
    lower_source(source, base)
}

fn lower_source(source: &SourceFile, base: &CfgSet) -> HirCrate {
    let lexed = lex(source);
    assert!(lexed.diagnostics.is_empty(), "unexpected lex diagnostics");
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    assert!(!parsed.has_errors(), "unexpected parse errors");
    let cfg = cfg::cfg_for_file(base, &parsed.file, source).expect("valid cfg");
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
    lowered.krate
}

fn resolve_text(text: &str) -> ResolveOutput {
    resolve(&lower_with(text, &CfgSet::new()), &[])
}

fn module_by_path<'a>(output: &'a ResolveOutput, path: &[&str]) -> &'a coralc_resolve::ModuleData {
    output
        .modules
        .iter()
        .find(|module| module.path == path)
        .expect("module path")
}

fn definition<'a>(
    output: &'a ResolveOutput,
    module: ModuleId,
    namespace: Namespace,
    name: &str,
) -> &'a coralc_resolve::Definition {
    output
        .find_definition(module, namespace, name)
        .expect("definition")
}

fn diagnostic_ids(diagnostics: &[Diagnostic]) -> Vec<&str> {
    diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message_id.as_str())
        .collect()
}

#[test]
fn builds_module_tree_and_definitions() {
    let text = r#"
pub mod math {
    pub fn norm(x: f32) -> f32 { x }
    pub struct Vec2;
}

fn helper<T>(x: T) -> T { x }

tag sorted;
"#;
    let output = resolve_text(text);
    assert!(output.diagnostics.is_empty());

    let root = output.module(ModuleId::ROOT).expect("root");
    assert_eq!(root.definitions.len(), 3);

    let math = output
        .find_definition(ModuleId::ROOT, Namespace::Type, "math")
        .expect("math module");
    assert_eq!(math.kind, DefKind::Module);
    assert_eq!(math.visibility, VisibilityClass::Public);
    let math_id = math.module;
    let child = &output.module(math_id).expect("math module").children;
    let child_id = *child.values().next().expect("child module");

    let norm = definition(&output, child_id, Namespace::Value, "norm");
    assert_eq!(norm.kind, DefKind::Function);
    assert_eq!(norm.visibility, VisibilityClass::Public);

    let vec2 = definition(&output, child_id, Namespace::Type, "Vec2");
    assert_eq!(vec2.kind, DefKind::Struct);

    let helper = definition(&output, ModuleId::ROOT, Namespace::Value, "helper");
    assert_eq!(helper.kind, DefKind::Function);
    assert_eq!(helper.visibility, VisibilityClass::Private);
    assert!(helper.has_generics);

    let sorted = definition(&output, ModuleId::ROOT, Namespace::Tag, "sorted");
    assert_eq!(sorted.kind, DefKind::Tag);

    let math_module = module_by_path(&output, &["math"]);
    assert_eq!(math_module.parent, Some(ModuleId::ROOT));
    assert_eq!(math_module.definitions.len(), 2);
}

#[test]
fn duplicate_definitions_are_reported_per_namespace() {
    let text = r#"
fn foo() {}
fn foo() {}

struct Bar;
fn Bar() {}
"#;
    let output = resolve_text(text);
    assert_eq!(
        diagnostic_ids(&output.diagnostics),
        vec!["resolve.duplicate"]
    );
    assert_eq!(
        output.diagnostics[0].args.get("name"),
        Some(&coralc_diag::DiagnosticArg::String("foo".to_owned()))
    );
    assert_eq!(
        output.diagnostics[0].args.get("namespace"),
        Some(&coralc_diag::DiagnosticArg::String("value".to_owned()))
    );

    let bars: Vec<_> = output
        .definitions
        .iter()
        .filter(|definition| definition.name == "Bar")
        .collect();
    assert_eq!(bars.len(), 2, "type and value namespaces are separate");
    assert!(
        bars.iter()
            .any(|definition| definition.kind == DefKind::Struct)
    );
    assert!(
        bars.iter()
            .any(|definition| definition.kind == DefKind::Function)
    );
}

#[test]
fn imports_support_groups_aliases_and_globs() {
    let text = r#"
mod lib {
    pub fn f() {}
    pub struct S;
    pub const C: i32 = 1;
}

use lib::{f, S as T};
use lib::*;
use lib::f as g;

fn main() {}
"#;
    let output = resolve_text(text);
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let imports = &output.module(ModuleId::ROOT).expect("root").imports;
    assert_eq!(imports.len(), 5);

    let names: Vec<_> = imports.iter().map(|import| import.name.as_str()).collect();
    assert_eq!(names, vec!["f", "T", "S", "C", "g"]);

    let f_target = imports
        .iter()
        .find(|import| import.name == "f")
        .and_then(|import| match import.target {
            ImportTarget::Def(id) => Some(id),
            ImportTarget::External => None,
        })
        .expect("f target");
    let g = imports
        .iter()
        .find(|import| import.name == "g")
        .expect("g import");
    assert_eq!(g.target, ImportTarget::Def(f_target));
    assert!(!g.glob);

    let glob_names: Vec<_> = imports
        .iter()
        .filter(|import| import.glob)
        .map(|import| import.name.as_str())
        .collect();
    assert_eq!(glob_names, vec!["S", "C"]);
}

#[test]
fn unknown_and_private_imports_are_reported() {
    let text = r#"
mod inner {
    fn secret() {}
    pub fn open() {}
}

use inner::secret;
use inner::open;
use missing::Thing;
"#;
    let output = resolve_text(text);
    assert_eq!(
        diagnostic_ids(&output.diagnostics),
        vec!["resolve.private_import", "resolve.unknown_import"]
    );
    let imports = &output.module(ModuleId::ROOT).expect("root").imports;
    assert_eq!(imports.len(), 1);
    assert_eq!(imports[0].name, "open");
}

#[test]
fn globs_skip_private_items() {
    let text = r#"
mod inner {
    pub fn open() {}
    fn hidden() {}
}

use inner::*;
"#;
    let output = resolve_text(text);
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let imports = &output.module(ModuleId::ROOT).expect("root").imports;
    assert_eq!(imports.len(), 1);
    assert_eq!(imports[0].name, "open");
    assert!(imports[0].glob);
}

#[test]
fn external_roots_and_placeholders_are_opaque() {
    let text = r#"
pub mod cuda;
pub mod fallback;

use self::cuda as backend;
use std::rc::Rc;
use core::float::{Float, f8e4m3};
"#;
    let output = resolve_text(text);
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);

    let cuda = definition(&output, ModuleId::ROOT, Namespace::Type, "cuda");
    assert_eq!(cuda.kind, DefKind::Module);
    let cuda_id = output
        .modules
        .iter()
        .find(|module| module.path == ["cuda"])
        .expect("cuda module")
        .id;
    assert!(output.module(cuda_id).expect("cuda").external);

    let imports = &output.module(ModuleId::ROOT).expect("root").imports;
    let backend = imports
        .iter()
        .find(|import| import.name == "backend")
        .expect("backend import");
    assert_eq!(backend.namespace, Namespace::Type);
    assert_eq!(backend.target, ImportTarget::Def(cuda.id));

    let external: Vec<_> = imports
        .iter()
        .filter(|import| import.target == ImportTarget::External)
        .map(|import| (import.name.as_str(), import.namespace))
        .collect();
    assert_eq!(
        external,
        vec![
            ("Rc", Namespace::Type),
            ("Rc", Namespace::Value),
            ("Float", Namespace::Type),
            ("Float", Namespace::Value),
            ("f8e4m3", Namespace::Type),
            ("f8e4m3", Namespace::Value),
        ]
    );
}

#[test]
fn module_units_fill_placeholders_and_orphans_are_reported() {
    let root = lower_with("pub mod detail;\nuse detail::Thing;\n", &CfgSet::new());
    let unit = lower_with("pub struct Thing;\n", &CfgSet::new());
    let output = resolve(
        &root,
        &[ModuleUnit {
            path: vec!["detail".to_owned()],
            krate: unit,
        }],
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let detail = module_by_path(&output, &["detail"]);
    assert!(!detail.external);
    let thing = definition(&output, detail.id, Namespace::Type, "Thing");
    assert_eq!(thing.module, detail.id);

    let orphan = resolve(
        &root,
        &[ModuleUnit {
            path: vec!["missing".to_owned()],
            krate: lower_with("pub struct Orphan;\n", &CfgSet::new()),
        }],
    );
    assert_eq!(
        diagnostic_ids(&orphan.diagnostics),
        vec!["resolve.orphan_module"]
    );
    assert!(module_by_path(&orphan, &["detail"]).external);
}

#[test]
fn nfc_names_are_compared_canonically() {
    let text = "pub fn caf\u{e9}() {}\nfn cafe\u{301}() {}\nuse self::cafe\u{301} as alias;\n";
    let output = resolve_text(text);
    assert_eq!(
        diagnostic_ids(&output.diagnostics),
        vec!["resolve.duplicate"]
    );
    let imports = &output.module(ModuleId::ROOT).expect("root").imports;
    assert_eq!(imports.len(), 1);
    assert_eq!(imports[0].name, "alias");
    assert_eq!(
        imports[0].target,
        ImportTarget::Def(definition(&output, ModuleId::ROOT, Namespace::Value, "caf\u{e9}").id)
    );
}

#[test]
fn cfg_pruning_removes_competing_imports() {
    let text = r#"
#[when(gpu_cuda)]
pub mod cuda;
#[when(!gpu_cuda)]
pub mod fallback;

#[when(gpu_cuda)]
use self::cuda as backend;
#[when(!gpu_cuda)]
use self::fallback as backend;

pub fn backend_name() -> &'static str { "x" }
"#;
    let cuda = lower_with(text, &CfgSet::new().with_tag("gpu_cuda"));
    let cuda_output = resolve(&cuda, &[]);
    assert!(
        cuda_output.diagnostics.is_empty(),
        "{:?}",
        cuda_output.diagnostics
    );
    let cuda_target = definition(&cuda_output, ModuleId::ROOT, Namespace::Type, "cuda").id;
    let cuda_import = cuda_output
        .module(ModuleId::ROOT)
        .expect("root")
        .imports
        .iter()
        .find(|import| import.name == "backend")
        .expect("backend import");
    assert_eq!(cuda_import.target, ImportTarget::Def(cuda_target));

    let fallback = lower_with(text, &CfgSet::new());
    let fallback_output = resolve(&fallback, &[]);
    assert!(
        fallback_output.diagnostics.is_empty(),
        "{:?}",
        fallback_output.diagnostics
    );
    let fallback_target = definition(
        &fallback_output,
        ModuleId::ROOT,
        Namespace::Type,
        "fallback",
    )
    .id;
    let fallback_import = fallback_output
        .module(ModuleId::ROOT)
        .expect("root")
        .imports
        .iter()
        .find(|import| import.name == "backend")
        .expect("backend import");
    assert_eq!(fallback_import.target, ImportTarget::Def(fallback_target));
}

#[test]
fn macro_and_tag_namespaces_import_independently() {
    let text = r#"
mod lib {
    pub macro twice {
        ($x:expr) => { $x };
    }
    pub tag sorted = ascending | descending;
}

use lib::{twice, sorted as order};
"#;
    let output = resolve_text(text);
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let lib = module_by_path(&output, &["lib"]);
    let twice = definition(&output, lib.id, Namespace::Macro, "twice");
    assert_eq!(twice.kind, DefKind::Macro);
    let sorted = definition(&output, lib.id, Namespace::Tag, "sorted");
    assert_eq!(sorted.kind, DefKind::Tag);

    let imports = &output.module(ModuleId::ROOT).expect("root").imports;
    assert_eq!(imports.len(), 2);
    assert!(
        imports
            .iter()
            .any(|import| import.name == "twice" && import.namespace == Namespace::Macro)
    );
    assert!(
        imports
            .iter()
            .any(|import| import.name == "order" && import.namespace == Namespace::Tag)
    );
}

#[test]
fn resolution_is_deterministic() {
    let text = r#"
mod a { pub fn f() {} }
mod b { pub fn f() {} }
use a::f;
use b::f as g;
fn main() {}
"#;
    let krate = lower_with(text, &CfgSet::new());
    let first = resolve(&krate, &[]);
    let second = resolve(&krate, &[]);
    assert_eq!(first, second);
    assert!(first.diagnostics.is_empty());
}

#[test]
fn all_examples_resolve_to_items() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../coralc_parser/tests/corpus/examples");
    let mut files: Vec<_> = std::fs::read_dir(&directory)
        .expect("examples directory")
        .map(|entry| entry.expect("directory entry").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "coral")
        })
        .collect();
    files.sort();
    assert!(!files.is_empty(), "example corpus is empty");

    for path in files {
        let name = path.file_name().expect("file name").to_string_lossy();
        let text = std::fs::read_to_string(&path).expect("example source");
        let mut map = SourceMap::new();
        let id = map.add_file(path.clone(), &text);
        let source = map.file(id).expect("registered file");
        let base = CfgSet::from_target(Some("x86_64-pc-windows-msvc"), false);
        let krate = lower_source(source, &base);
        let output = resolve(&krate, &[]);
        assert!(
            output.diagnostics.is_empty(),
            "{name}: {:?}",
            output.diagnostics
        );
    }
}
