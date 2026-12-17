//! Conditional compilation tests: tag sets, file tags and `#[when]`.

use coralc_ast::items::{File, Item, ItemKind};
use coralc_hir::cfg::{self, CfgExpr, CfgSet};
use coralc_lexer::lex;
use coralc_span::{SourceFile, SourceMap};

fn with_file<T>(text: &str, check: impl FnOnce(&SourceFile, &File) -> T) -> T {
    let mut map = SourceMap::new();
    let id = map.add_file("test.coral", text);
    let source = map.file(id).expect("registered file");
    let output = lex(source);
    assert!(
        output.diagnostics.is_empty(),
        "unexpected lex diagnostics: {}",
        output.diagnostics.len()
    );
    let parsed = coralc_parser::parse(source, &output.tokens);
    assert!(!parsed.has_errors(), "unexpected parse errors");
    check(source, &parsed.file)
}

fn function<'a>(file: &'a File, name: &str) -> &'a Item {
    file.kind
        .items
        .iter()
        .find(|item| match &item.kind {
            ItemKind::Function(function) => function.name.kind.name == name,
            _ => false,
        })
        .expect("function item")
}

fn error_ids(diagnostics: &[coralc_diag::Diagnostic]) -> Vec<&str> {
    diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message_id.as_str())
        .collect()
}

#[test]
fn builtin_tags_from_target() {
    let windows = CfgSet::from_target(Some("x86_64-pc-windows-msvc"), false);
    assert!(windows.contains("target_windows"));
    assert!(windows.contains("arch_x86_64"));
    assert!(!windows.contains("profile_release"));

    let linux = CfgSet::from_target(Some("aarch64-unknown-linux-gnu"), true);
    assert!(linux.contains("target_linux"));
    assert!(linux.contains("arch_aarch64"));
    assert!(linux.contains("profile_release"));
    assert!(!linux.contains("target_windows"));

    let apple = CfgSet::from_target(Some("arm64-apple-darwin27.2.0"), false);
    assert!(apple.contains("target_macos"));
    assert!(apple.contains("arch_aarch64"));

    let unknown = CfgSet::from_target(Some("wasm32-unknown-unknown"), false);
    assert!(unknown.is_empty());

    let no_target = CfgSet::from_target(None, true);
    assert_eq!(no_target.iter().collect::<Vec<_>>(), ["profile_release"]);
}

#[test]
fn file_tags_collect_declared_tags() {
    with_file(
        "#![tags(gpu, gpu_cuda)]\n#![tags(gpu)]\nfn f() {}",
        |source, file| {
            let tags = cfg::file_tags(file, source).expect("valid file tags");
            assert_eq!(tags.iter().collect::<Vec<_>>(), ["gpu", "gpu_cuda"]);
        },
    );
}

#[test]
fn cfg_for_file_merges_base_and_file_tags() {
    with_file("#![tags(gpu)]\nfn f() {}", |source, file| {
        let base = CfgSet::from_target(Some("x86_64-pc-windows-msvc"), false);
        let merged = cfg::cfg_for_file(&base, file, source).expect("valid tags");
        assert!(merged.contains("target_windows"));
        assert!(merged.contains("arch_x86_64"));
        assert!(merged.contains("gpu"));
    });
}

#[test]
fn invalid_file_tags_report_diagnostics() {
    with_file("#![tags(1)]\nfn f() {}", |source, file| {
        let diagnostics = cfg::file_tags(file, source).expect_err("invalid tag list");
        assert_eq!(error_ids(&diagnostics), ["cfg.invalid_file_tags"]);
    });
    with_file("#![tags(gpu cuda)]\nfn f() {}", |source, file| {
        let diagnostics = cfg::file_tags(file, source).expect_err("missing comma");
        assert_eq!(error_ids(&diagnostics), ["cfg.invalid_file_tags"]);
    });
    with_file("#![tags = \"gpu\"]\nfn f() {}", |source, file| {
        let diagnostics = cfg::file_tags(file, source).expect_err("non-list input");
        assert_eq!(error_ids(&diagnostics), ["cfg.invalid_file_tags"]);
    });
    with_file("#![tags(gpu,)]\n#![tags()]\nfn f() {}", |source, file| {
        let tags = cfg::file_tags(file, source).expect("trailing comma is allowed");
        assert_eq!(tags.iter().collect::<Vec<_>>(), ["gpu"]);
    });
}

#[test]
fn when_selects_items() {
    let text = r#"
#![tags(gpu)]

#[when(gpu)]
fn on_gpu() {}

#[when(!gpu)]
fn on_cpu() {}

fn always() {}
"#;
    with_file(text, |source, file| {
        let base = CfgSet::from_target(Some("x86_64-pc-windows-msvc"), false);
        let cfg = cfg::cfg_for_file(&base, file, source).expect("valid tags");
        assert_eq!(
            cfg::item_enabled(function(file, "on_gpu"), &cfg, source),
            Ok(true)
        );
        assert_eq!(
            cfg::item_enabled(function(file, "on_cpu"), &cfg, source),
            Ok(false)
        );
        assert_eq!(
            cfg::item_enabled(function(file, "always"), &cfg, source),
            Ok(true)
        );
    });
}

#[test]
fn when_supports_all_operators_and_precedence() {
    let text = r#"
#[when(a | b & c)]
fn first() {}

#[when(a - b)]
fn second() {}

#[when(!(a | b))]
fn third() {}

#[when((a | b) & !c)]
fn fourth() {}
"#;
    with_file(text, |source, file| {
        let a_only = CfgSet::new().with_tag("a");
        assert_eq!(
            cfg::item_enabled(function(file, "first"), &a_only, source),
            Ok(true)
        );
        let b_only = CfgSet::new().with_tag("b");
        assert_eq!(
            cfg::item_enabled(function(file, "first"), &b_only, source),
            Ok(false)
        );
        let all = CfgSet::new().with_tag("a").with_tag("b");
        assert_eq!(
            cfg::item_enabled(function(file, "second"), &all, source),
            Ok(false)
        );
        let empty = CfgSet::new();
        assert_eq!(
            cfg::item_enabled(function(file, "third"), &empty, source),
            Ok(true)
        );
        assert_eq!(
            cfg::item_enabled(function(file, "fourth"), &b_only, source),
            Ok(true)
        );
    });
}

#[test]
fn multiple_when_attributes_are_conjunctive() {
    with_file("#[when(a)]\n#[when(b)]\nfn f() {}", |source, file| {
        let item = function(file, "f");
        let both = CfgSet::new().with_tag("a").with_tag("b");
        assert_eq!(cfg::item_enabled(item, &both, source), Ok(true));
        let only_a = CfgSet::new().with_tag("a");
        assert_eq!(cfg::item_enabled(item, &only_a, source), Ok(false));
    });
}

#[test]
fn malformed_when_reports_diagnostics() {
    with_file("#[when]\nfn no_input() {}", |source, file| {
        let diagnostics = cfg::item_enabled(function(file, "no_input"), &CfgSet::new(), source)
            .expect_err("missing input");
        assert_eq!(error_ids(&diagnostics), ["cfg.invalid_when"]);
    });
    with_file("#[when(gpu &)]\nfn dangling() {}", |source, file| {
        let diagnostics = cfg::item_enabled(function(file, "dangling"), &CfgSet::new(), source)
            .expect_err("dangling operator");
        assert_eq!(error_ids(&diagnostics), ["cfg.invalid_expression"]);
    });
    with_file("#[when(gpu cpu)]\nfn adjacent() {}", |source, file| {
        let diagnostics = cfg::item_enabled(function(file, "adjacent"), &CfgSet::new(), source)
            .expect_err("adjacent atoms");
        assert_eq!(error_ids(&diagnostics), ["cfg.invalid_expression"]);
    });
}

#[test]
fn deeply_negated_when_reports_depth_limit() {
    let text = format!(
        "#[when({})]
fn deep() {{}}",
        "!".repeat(200)
    );
    with_file(&text, |source, file| {
        let diagnostics = cfg::item_enabled(function(file, "deep"), &CfgSet::new(), source)
            .expect_err("unbounded negation");
        assert_eq!(error_ids(&diagnostics), ["cfg.depth_limit"]);
    });
}

#[test]
fn cfg_expr_evaluates_directly() {
    let expression = CfgExpr::Or(
        Box::new(CfgExpr::Tag("gpu".to_owned())),
        Box::new(CfgExpr::Not(Box::new(CfgExpr::Tag("debug".to_owned())))),
    );
    assert!(!expression.eval(&CfgSet::new().with_tag("debug")));
    assert!(expression.eval(&CfgSet::new().with_tag("gpu")));
    assert!(expression.eval(&CfgSet::new()));
}
