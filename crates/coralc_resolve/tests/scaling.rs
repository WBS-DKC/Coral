//! Name lookup is independent of module size and matches the declaration-order scan.

use std::time::{Duration, Instant};

use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::expand;
use coralc_hir::hir;
use coralc_lexer::lex;
use coralc_resolve::{DefId, ImportTarget, ModuleId, Namespace, ResolveOutput, resolve};
use coralc_span::{SourceFile, SourceMap};
use unicode_normalization::UnicodeNormalization;

fn lower(source: &SourceFile) -> hir::HirCrate {
    let lexed = lex(source);
    assert!(lexed.diagnostics.is_empty(), "unexpected lex errors");
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    assert!(!parsed.has_errors(), "unexpected parse errors");
    let file_cfg = cfg::cfg_for_file(&CfgSet::new(), &parsed.file, source).expect("valid cfg");
    let expanded = expand::expand(&parsed.file, &file_cfg, source);
    assert!(
        expanded.diagnostics.is_empty(),
        "unexpected expansion diagnostics: {:?}",
        expanded.diagnostics
    );
    let lowered = hir::lower(&expanded.file, &file_cfg, source);
    assert!(
        lowered.diagnostics.is_empty(),
        "unexpected lowering diagnostics: {:?}",
        lowered.diagnostics
    );
    lowered.krate
}

fn resolve_text(text: &str) -> ResolveOutput {
    let mut map = SourceMap::new();
    let id = map.add_file("scale.coral", text);
    let source = map.file(id).expect("registered file");
    resolve(&lower(source), &[])
}

/// `count` definitions all owned by the crate root module.
fn flat_corpus(count: usize) -> String {
    let mut text = String::new();
    for index in 0..count {
        text.push_str(&format!(
            "fn f{index}() {{}}\nstruct S{index};\ntag t{index};\n"
        ));
    }
    text
}

fn median_resolve(count: usize) -> Duration {
    let text = flat_corpus(count);
    let mut map = SourceMap::new();
    let id = map.add_file("scale.coral", &text);
    let source = map.file(id).expect("registered file");
    let krate = lower(source);
    let mut samples: Vec<Duration> = (0..3)
        .map(|_| {
            let start = Instant::now();
            let output = resolve(&krate, &[]);
            let elapsed = start.elapsed();
            assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
            assert_eq!(
                output
                    .module(ModuleId::ROOT)
                    .expect("root")
                    .definitions
                    .len(),
                count * 3
            );
            elapsed
        })
        .collect();
    samples.sort();
    samples[1]
}

#[test]
fn name_lookup_scales_linearly_with_module_size() {
    let small = median_resolve(2000);
    let large = median_resolve(4000);
    println!("median resolve: 2000 definitions {small:?}, 4000 definitions {large:?}");
    // Doubling a module that is scanned per lookup quadruples the work; an index doubles it.
    assert!(
        large <= small.mul_f32(3.0) + Duration::from_millis(30),
        "resolve scaled super-linearly: 2000 definitions took {small:?}, 4000 took {large:?}"
    );
}

/// Mirrors the pre-index lookup: a scan of `ModuleData::definitions` in order.
fn scanned(
    output: &ResolveOutput,
    module: ModuleId,
    namespace: Namespace,
    name: &str,
) -> Option<DefId> {
    let key: String = name.nfc().collect();
    output.module(module)?.definitions.iter().find_map(|id| {
        let definition = output.definition(*id)?;
        (definition.namespace() == namespace && definition.name.nfc().collect::<String>() == key)
            .then_some(definition.id)
    })
}

#[test]
fn indexed_lookups_match_the_declaration_order_scan() {
    let text = "
mod inner {
    pub fn shared() {}
    pub struct shared;
    pub macro shared { ($x:expr) => { $x }; }
    pub tag shared;
    pub fn caf\u{e9}() {}
}
mod outer {
    pub use crate::inner::shared;
    pub use inner::*;
    pub const limit: i32 = 1;
    pub fn cafe\u{301}() {}
}
fn shadowed() {}
struct Unused;
";
    let output = resolve_text(text);
    let mut probes: Vec<&str> = vec!["missing", "unknown_at_all", "caf\u{e9}", "cafe\u{301}"];
    for module in &output.modules {
        for namespace in Namespace::ALL {
            for id in &module.definitions {
                let Some(definition) = output.definition(*id) else {
                    continue;
                };
                probes.push(&definition.name);
            }
            for import in &module.imports {
                probes.push(&import.name);
                if let ImportTarget::Def(id) = import.target
                    && let Some(definition) = output.definition(id)
                {
                    probes.push(&definition.name);
                }
            }
            for probe in &probes {
                let indexed = output.find_definition(module.id, namespace, probe);
                assert_eq!(
                    indexed.map(|definition| definition.id),
                    scanned(&output, module.id, namespace, probe),
                    "lookup of {probe} in {} / {}",
                    module.path.join("::"),
                    namespace.as_str(),
                );
            }
        }
    }
}
