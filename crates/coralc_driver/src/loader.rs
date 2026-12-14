//! External module file loading for `mod name;` declarations (draft §9.1).
//!
//! A `mod name;` declaration loads `name.coral` or `name/mod.coral` below the
//! entry directory extended by the declaring module's path. Loaded unit files
//! run through the same front end as the entry file (file tags, configuration
//! pruning, macro expansion, HIR lowering) and their items are spliced in as
//! inline module bodies, so every later stage sees one crate. Diagnostic
//! cycles through module files are rejected by tracking the files currently
//! being loaded.
//!
//! `--extern NAME=PATH` dependency packages are loaded the same way: the
//! dependency's root file is lowered with its own directory as the root for
//! its `mod` declarations and spliced in as a crate-level `NAME` module, so
//! one whole-program crate combines the package and all its dependencies.

use std::fs;
use std::path::{Path, PathBuf};

use coralc_ast::node::{Ident, IdentKind, NodeId};
use coralc_diag::{Diagnostic, Severity, messages};
use coralc_hir::cfg as hir_cfg;
use coralc_hir::hir::{self as hir_mod, HirId, HirItem, HirItemKind, HirModule, HirModuleBody};
use coralc_hir::{expand, hir};
use coralc_lexer::{build_token_trees, lex};
use coralc_span::{FileId, SourceMap, Span};

/// Loads every external module file reachable from `krate`, splicing the
/// lowered unit items into the tree, and appends one crate-level module per
/// `--extern` dependency. Unit diagnostics are collected and returned.
pub(crate) fn load_external_modules(
    krate: &mut hir::HirCrate,
    root_dir: &Path,
    entry: &Path,
    entry_file: FileId,
    base_id: u32,
    base_cfg: &hir_cfg::CfgSet,
    externs: &[(String, PathBuf)],
    sources: &mut SourceMap,
) -> Vec<Diagnostic> {
    let ctx = LoadCtx {
        root_dir: root_dir.to_path_buf(),
        cfg: base_cfg.clone(),
    };
    let mut state = LoadState {
        sources,
        diagnostics: Vec::new(),
        stack: vec![fs::canonicalize(entry).unwrap_or_else(|_| entry.to_path_buf())],
        next_id: base_id,
    };
    walk_items(&mut krate.items, &ctx, &mut Vec::new(), &mut state);
    for (name, lib) in externs {
        let decl_span = Span::empty(entry_file, 0);
        let extern_ctx = LoadCtx {
            root_dir: lib.parent().unwrap_or(Path::new(".")).to_path_buf(),
            cfg: base_cfg.clone(),
        };
        let items = load_unit(lib, decl_span, name, &[], &extern_ctx, &mut state);
        let item = HirItem {
            id: HirId::new(state.next_id),
            span: decl_span,
            kind: HirItemKind::Module(HirModule {
                attrs: Vec::new(),
                visibility: None,
                name: Ident::new(NodeId::new(0), decl_span, IdentKind { name: name.clone() }),
                body: HirModuleBody::Inline(items),
            }),
        };
        state.next_id += 1;
        krate.items.push(item);
    }
    state.diagnostics
}

/// Immutable loader context shared by every unit.
struct LoadCtx {
    root_dir: PathBuf,
    cfg: hir_cfg::CfgSet,
}

/// Mutable loader state: registered sources, diagnostics and the load stack.
struct LoadState<'a> {
    sources: &'a mut SourceMap,
    diagnostics: Vec<Diagnostic>,
    stack: Vec<PathBuf>,
    /// First free [`coralc_hir::hir::HirId`] for the next spliced unit.
    next_id: u32,
}

/// Resolves external module declarations below `items`.
fn walk_items(
    items: &mut [HirItem],
    ctx: &LoadCtx,
    module_path: &mut Vec<String>,
    state: &mut LoadState<'_>,
) {
    for item in items {
        let HirItemKind::Module(module) = &mut item.kind else {
            continue;
        };
        let name = module.name.kind.name.clone();
        module_path.push(name.clone());
        match &mut module.body {
            HirModuleBody::Inline(children) => walk_items(children, ctx, module_path, state),
            HirModuleBody::External => {
                let dir = module_path[..module_path.len() - 1]
                    .iter()
                    .fold(ctx.root_dir.clone(), |dir, segment| dir.join(segment));
                let coral = dir.join(format!("{name}.coral"));
                let mod_coral = dir.join(&name).join("mod.coral");
                let loaded = match [&coral, &mod_coral].into_iter().find(|path| path.is_file()) {
                    Some(path) => {
                        let decl_path = module_path.join("::");
                        load_unit(path, item.span, &decl_path, module_path, ctx, state)
                    }
                    None => {
                        state.diagnostics.push(
                            Diagnostic::error(
                                messages::RESOLVE_CODE,
                                messages::RESOLVE_MISSING_MODULE_FILE,
                                item.span,
                            )
                            .with_arg("name", name)
                            .with_arg("coral", coral.display().to_string())
                            .with_arg("mod_coral", mod_coral.display().to_string()),
                        );
                        Vec::new()
                    }
                };
                module.body = HirModuleBody::Inline(loaded);
            }
        }
        module_path.pop();
    }
}

/// Lowers one unit file and recurses into its own module declarations.
///
/// `decl_path` names the declaring module chain for cycle diagnostics;
/// `module_path` is the base for resolving this unit's own `mod` files.
fn load_unit(
    path: &Path,
    decl_span: Span,
    decl_path: &str,
    module_path: &[String],
    ctx: &LoadCtx,
    state: &mut LoadState<'_>,
) -> Vec<HirItem> {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if state.stack.contains(&canonical) {
        state.diagnostics.push(
            Diagnostic::error(
                messages::RESOLVE_CODE,
                messages::RESOLVE_MODULE_CYCLE,
                decl_span,
            )
            .with_arg("path", decl_path)
            .with_arg("file", path.display().to_string()),
        );
        return Vec::new();
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            state.diagnostics.push(
                Diagnostic::error(messages::IO_CODE, messages::IO_READ_FAILED, decl_span)
                    .with_arg("path", path.display().to_string())
                    .with_arg("error", error.to_string()),
            );
            return Vec::new();
        }
    };
    let file = match state.sources.add_bytes(path.to_path_buf(), &bytes) {
        Ok(file) => file,
        Err(invalid) => {
            let offset = u32::try_from(invalid.valid_up_to).unwrap_or(u32::MAX);
            let error_len = u32::try_from(invalid.error_len.unwrap_or(1)).unwrap_or(1);
            let end = offset.saturating_add(error_len);
            state.diagnostics.push(
                Diagnostic::error(
                    messages::LEX_CODE,
                    messages::LEX_INVALID_UTF8,
                    Span::new(invalid.file, offset, end),
                )
                .with_arg(
                    "offset",
                    i64::try_from(invalid.valid_up_to).unwrap_or(i64::MAX),
                ),
            );
            return Vec::new();
        }
    };
    state.stack.push(canonical);
    let mut items = lower_unit(file, ctx, state);
    let mut child_path = module_path.to_vec();
    walk_items(&mut items, ctx, &mut child_path, state);
    state.stack.pop();
    items
}

/// Runs the entry front end (lex, parse, cfg, expand, lower) on one unit.
fn lower_unit(file: coralc_span::FileId, ctx: &LoadCtx, state: &mut LoadState<'_>) -> Vec<HirItem> {
    let Some(source) = state.sources.file(file) else {
        return Vec::new();
    };
    let mut local: Vec<Diagnostic> = Vec::new();
    let mut lexed = {
        let mut output = lex(source);
        let trees = build_token_trees(source, &output.tokens);
        output.diagnostics.extend(trees.diagnostics);
        output
    };
    local.append(&mut lexed.diagnostics);
    if has_errors(&local) {
        state.diagnostics.append(&mut local);
        return Vec::new();
    }
    let parsed = coralc_parser::parse(source, &lexed.tokens);
    local.extend(parsed.diagnostics);
    if has_errors(&local) {
        state.diagnostics.append(&mut local);
        return Vec::new();
    }
    let cfg = match hir_cfg::cfg_for_file(&ctx.cfg, &parsed.file, source) {
        Ok(cfg) => cfg,
        Err(mut diagnostics) => {
            local.append(&mut diagnostics);
            state.diagnostics.append(&mut local);
            return Vec::new();
        }
    };
    let expanded = expand::expand(&parsed.file, &cfg, source);
    local.extend(expanded.diagnostics);
    if has_errors(&local) {
        state.diagnostics.append(&mut local);
        return Vec::new();
    }
    let lowered = hir_mod::lower_from(&expanded.file, &cfg, source, state.next_id);
    state.next_id += lowered.node_count;
    let failed = has_errors(&lowered.diagnostics);
    local.extend(lowered.diagnostics);
    state.diagnostics.append(&mut local);
    if failed {
        return Vec::new();
    }
    lowered.krate.items
}

fn has_errors(diagnostics: &[Diagnostic]) -> bool {
    diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
}
