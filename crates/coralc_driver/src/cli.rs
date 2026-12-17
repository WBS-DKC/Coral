//! Command-line surface of `coralc`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use clap::{Parser, ValueEnum};
use coralc_lexer::is_module_identifier;

/// Output selected by `--emit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum Emit {
    /// Dump the token stream (debug format, not stable).
    Tokens,
    /// Dump the abstract syntax tree (debug format, not stable).
    Ast,
    /// Dump the lowered HIR (debug format, not stable).
    Hir,
    /// Emit the sealed `.coralmeta` package metadata document as JSON.
    Metadata,
    /// Emit an HTML API document from doc comments and signatures.
    Doc,
    /// Dump the verified MIR (debug format, not stable).
    Mir,
    /// Dump the compile-time tag report (debug format, not stable).
    TagState,
    /// Emit the cross-procedure optimization report as JSON.
    OptReport,
    /// Write an object file for the selected target.
    Obj,
    /// Write an object file and link it into a host executable.
    Exe,
    /// Compile with the Cranelift JIT and run the program in this process.
    Run,
    /// Emit the Workflow plan as JSON.
    Workflow,
}

/// Diagnostic output format selected by `--error-format`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum ErrorFormat {
    /// Human-readable diagnostics on stderr.
    #[default]
    Human,
    /// Language-neutral NDJSON diagnostics on stdout.
    Json,
}

/// Code generator selected by `--backend`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum BackendChoice {
    /// Cranelift AOT backend (the default).
    #[default]
    Cranelift,
    /// LLVM AOT backend; needs a `coralc` built with the `llvm` feature.
    Llvm,
    /// Mixed AOT: every module's codegen unit picks its backend from
    /// `--backend-map` (design §14.2).
    Mixed,
}

/// JIT tier selected by `--jit-tier` for `--emit=run`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum JitTierChoice {
    /// JIT-0: minimal optimization, fastest load; the semantic baseline.
    #[default]
    #[value(name = "0")]
    Jit0,
    /// JIT-1: optimized compilation of the same MonoMIR.
    #[value(name = "1")]
    Jit1,
    /// Tiered: run instrumented JIT-0 and promote hot functions to JIT-1.
    #[value(name = "auto")]
    Auto,
}

/// Parsed command line.
#[derive(Clone, Debug, Parser)]
#[command(
    name = "coralc",
    version,
    about = "Coral compiler",
    disable_help_subcommand = true
)]
pub(crate) struct Cli {
    /// Source file to process (with `--replay-workflow-events`, the NDJSON
    /// event log to replay).
    #[arg(value_name = "FILE")]
    pub(crate) input: PathBuf,
    /// Emit a debug or planning artifact. Exactly one kind is accepted: a
    /// comma list or a repeated flag is a CLI error, never a silent drop.
    #[arg(long, value_enum)]
    pub(crate) emit: Option<Emit>,
    /// Document title for `--emit=doc` (defaults to the entry file stem).
    #[arg(long, value_name = "TITLE")]
    pub(crate) doc_title: Option<String>,
    /// Run front-end checks without emitting code.
    #[arg(long)]
    pub(crate) check: bool,
    /// Diagnostic output format.
    #[arg(long, value_enum, default_value_t = ErrorFormat::Human)]
    pub(crate) error_format: ErrorFormat,
    /// Render diagnostics with this locale (for example `zh-CN`).
    #[arg(long, value_name = "LOCALE")]
    pub(crate) locale: Option<String>,
    /// Record a target triple for planning.
    #[arg(long, value_name = "TRIPLE")]
    pub(crate) target: Option<String>,
    /// Enable a custom configuration tag (repeatable); contributes to
    /// `#[when]` and file tag evaluation.
    #[arg(long = "tag", value_name = "TAG")]
    pub(crate) tags: Vec<String>,
    /// Enable the built-in `profile_release` configuration tag.
    #[arg(long)]
    pub(crate) release: bool,
    /// Code generator used by `--emit=obj` and `--emit=exe`.
    #[arg(long, value_enum, default_value_t = BackendChoice::Cranelift)]
    pub(crate) backend: BackendChoice,
    /// Per-module backend for `--backend=mixed` (`MODULE=BACKEND`,
    /// repeatable; `default=BACKEND` sets the fallback for unmapped
    /// modules).
    #[arg(long = "backend-map", value_name = "MODULE=BACKEND")]
    pub(crate) backend_map: Vec<String>,
    /// JIT optimization tier used by `--emit=run`.
    #[arg(long, value_enum, default_value_t = JitTierChoice::Jit0)]
    pub(crate) jit_tier: JitTierChoice,
    /// Promote tier-0 functions to tier-1 after this many calls
    /// (`--jit-tier=auto`).
    #[arg(long, value_name = "COUNT")]
    pub(crate) jit_hot_threshold: Option<u64>,
    /// Hot-reload the running program when the source file changes
    /// (`--emit=run`; needs a fixed tier).
    #[arg(long)]
    pub(crate) watch: bool,
    /// Reject `#[jit]`/`#[hot_reload]` items and keep the product JIT-free.
    #[arg(long)]
    pub(crate) aot_only: bool,
    /// Continue independent branches after a failed task; recorded in the
    /// Workflow plan policy (`--emit=workflow`, design §14.2).
    #[arg(long)]
    pub(crate) keep_going: bool,
    /// Maximum parallel tasks recorded in the Workflow plan; `0` means auto
    /// (`--emit=workflow`).
    #[arg(long, value_name = "COUNT")]
    pub(crate) max_parallel: Option<u32>,
    /// Stream Workflow task events as NDJSON on stdout (`--check` and
    /// `--emit=exe`, design §3.5.7).
    #[arg(long)]
    pub(crate) emit_workflow_events: bool,
    /// Replay a recorded Workflow event log and print the reconstructed
    /// timeline; `FILE` names the NDJSON log (design §3.5.7).
    #[arg(long)]
    pub(crate) replay_workflow_events: bool,
    /// Persist fixed-tier JIT images under this directory and reuse them on
    /// later runs with identical inputs.
    #[arg(long, value_name = "PATH")]
    pub(crate) jit_cache_dir: Option<PathBuf>,
    /// Disable the persistent JIT cache (`--emit=run`); fixed tiers
    /// otherwise default to `.coral/jit-cache` next to the source file
    /// (design §12.7).
    #[arg(long)]
    pub(crate) no_jit_cache: bool,
    /// Link an additional precompiled object into the executable, e.g. one
    /// emitted by another Coral backend (repeatable).
    #[arg(long = "link-object", value_name = "PATH")]
    pub(crate) link_objects: Vec<PathBuf>,
    /// Splice another package's root module into this crate as `NAME`
    /// (`--extern NAME=PATH`, repeatable).
    #[arg(long = "extern", value_name = "NAME=PATH")]
    pub(crate) externs: Vec<String>,
    /// Write the emitted object to this path instead of the default.
    #[arg(short, long, value_name = "PATH")]
    pub(crate) output: Option<PathBuf>,
}

/// Rejects flag combinations that cannot share stdout or contradict each
/// other.
pub(crate) fn validate(cli: &Cli) -> Result<(), String> {
    if cli.emit.is_some() && cli.check {
        return Err("`--check` cannot be combined with `--emit`".to_owned());
    }
    if cli.output.is_some() && !matches!(cli.emit, Some(Emit::Obj | Emit::Exe | Emit::Metadata)) {
        return Err(
            "`--output` requires `--emit=obj`, `--emit=exe` or `--emit=metadata`".to_owned(),
        );
    }
    if cli.doc_title.is_some() && cli.emit != Some(Emit::Doc) {
        return Err("`--doc-title` requires `--emit=doc`".to_owned());
    }
    let writes_stdout = matches!(
        cli.emit,
        Some(
            Emit::Tokens
                | Emit::Ast
                | Emit::Hir
                | Emit::Metadata
                | Emit::Doc
                | Emit::Mir
                | Emit::TagState
                | Emit::OptReport
                | Emit::Workflow
                | Emit::Run
        )
    );
    if writes_stdout && cli.error_format == ErrorFormat::Json {
        return Err(
            "`--emit` cannot be combined with `--error-format=json`; both write stdout".to_owned(),
        );
    }
    if cli.emit == Some(Emit::Run) && cli.backend != BackendChoice::Cranelift {
        return Err(
            "`--emit=run` executes through the Cranelift JIT; the selected backend has no JIT path"
                .to_owned(),
        );
    }
    if cli.emit == Some(Emit::Run) && cli.aot_only {
        return Err("`--aot-only` cannot be combined with `--emit=run`".to_owned());
    }
    if cli.jit_hot_threshold.is_some() && cli.emit != Some(Emit::Run) {
        return Err("`--jit-hot-threshold` requires `--emit=run`".to_owned());
    }
    if cli.jit_hot_threshold.is_some() && cli.jit_tier != JitTierChoice::Auto {
        return Err("`--jit-hot-threshold` requires `--jit-tier=auto`".to_owned());
    }
    if cli.jit_tier != JitTierChoice::Jit0 && cli.emit != Some(Emit::Run) {
        return Err("`--jit-tier` requires `--emit=run`".to_owned());
    }
    if cli.watch && cli.emit != Some(Emit::Run) {
        return Err("`--watch` requires `--emit=run`".to_owned());
    }
    if cli.watch && cli.jit_tier == JitTierChoice::Auto {
        return Err(
            "`--watch` cannot be combined with `--jit-tier=auto`; whole-program promotion would overwrite reloaded code"
                .to_owned(),
        );
    }
    if cli.jit_cache_dir.is_some() && cli.emit != Some(Emit::Run) {
        return Err("`--jit-cache-dir` requires `--emit=run`".to_owned());
    }
    if cli.jit_cache_dir.is_some() && cli.watch {
        return Err(
            "`--jit-cache-dir` cannot be combined with `--watch`; reloaded versions bypass the cache"
                .to_owned(),
        );
    }
    if cli.jit_cache_dir.is_some() && cli.jit_tier == JitTierChoice::Auto {
        return Err(
            "`--jit-cache-dir` cannot be combined with `--jit-tier=auto`; instrumented tier-0 images are session-specific"
                .to_owned(),
        );
    }
    if cli.no_jit_cache && cli.emit != Some(Emit::Run) {
        return Err("`--no-jit-cache` requires `--emit=run`".to_owned());
    }
    if cli.no_jit_cache && cli.jit_cache_dir.is_some() {
        return Err("`--no-jit-cache` cannot be combined with `--jit-cache-dir`".to_owned());
    }
    if cli.backend != BackendChoice::Cranelift
        && !matches!(
            cli.emit,
            Some(Emit::Obj | Emit::Exe | Emit::Metadata | Emit::Workflow | Emit::OptReport)
        )
    {
        return Err(
            "`--backend` requires `--emit=obj`, `--emit=exe`, `--emit=metadata`, `--emit=workflow` or `--emit=opt-report`"
                .to_owned(),
        );
    }
    if cli.keep_going && cli.emit != Some(Emit::Workflow) {
        return Err("`--keep-going` requires `--emit=workflow`".to_owned());
    }
    if cli.max_parallel.is_some() && cli.emit != Some(Emit::Workflow) {
        return Err("`--max-parallel` requires `--emit=workflow`".to_owned());
    }
    if cli.emit_workflow_events && !matches!(cli.emit, None | Some(Emit::Exe)) {
        return Err("`--emit-workflow-events` requires `--check` or `--emit=exe`".to_owned());
    }
    if cli.emit_workflow_events && cli.error_format == ErrorFormat::Json {
        return Err(
            "`--emit-workflow-events` cannot be combined with `--error-format=json`; both write stdout"
                .to_owned(),
        );
    }
    if cli.backend == BackendChoice::Mixed && cli.emit != Some(Emit::Exe) {
        return Err(
            "`--backend=mixed` emits one object per module and links them; use `--emit=exe`"
                .to_owned(),
        );
    }
    if !cli.backend_map.is_empty() && cli.backend != BackendChoice::Mixed {
        return Err("`--backend-map` requires `--backend=mixed`".to_owned());
    }
    let mut mapped_modules = BTreeSet::new();
    for entry in &cli.backend_map {
        let Some((module, backend)) = entry.split_once('=') else {
            return Err(format!(
                "`--backend-map` expects `MODULE=BACKEND`, got `{entry}`"
            ));
        };
        if module != "default" && !is_module_path(module) {
            return Err(format!(
                "`--backend-map` module `{module}` must be `default` or `::`-separated identifiers"
            ));
        }
        if !matches!(backend, "cranelift" | "llvm") {
            return Err(format!(
                "`--backend-map` backend `{backend}` must be `cranelift` or `llvm`"
            ));
        }
        if !mapped_modules.insert(module) {
            return Err(format!(
                "`--backend-map` module `{module}` is mapped more than once"
            ));
        }
    }
    if !cli.link_objects.is_empty() && cli.emit != Some(Emit::Exe) {
        return Err("`--link-object` requires `--emit=exe`".to_owned());
    }
    for object in &cli.link_objects {
        if !object.is_file() {
            return Err(format!(
                "`--link-object` path `{}` is not a file",
                object.display()
            ));
        }
    }
    if cli.tags.iter().any(|tag| tag.trim().is_empty()) {
        return Err("`--tag` must not be empty".to_owned());
    }
    let mut extern_names = BTreeSet::new();
    for entry in &cli.externs {
        let Some((name, path)) = entry.split_once('=') else {
            return Err(format!("`--extern` expects `NAME=PATH`, got `{entry}`"));
        };
        if !is_module_identifier(name) {
            return Err(format!(
                "`--extern` name `{name}` must be a simple identifier"
            ));
        }
        if path.is_empty() {
            return Err(format!("`--extern {name}=` must name a source file"));
        }
        if !Path::new(path).is_file() {
            return Err(format!("`--extern {name}=` path `{path}` is not a file"));
        }
        if !extern_names.insert(name) {
            return Err(format!(
                "`--extern` name `{name}` is declared more than once"
            ));
        }
    }
    if cli.replay_workflow_events {
        let compilation_flag = cli.emit.is_some()
            || cli.check
            || cli.output.is_some()
            || cli.doc_title.is_some()
            || cli.target.is_some()
            || cli.locale.is_some()
            || !cli.tags.is_empty()
            || cli.release
            || cli.watch
            || cli.aot_only
            || cli.backend != BackendChoice::Cranelift
            || !cli.backend_map.is_empty()
            || cli.jit_tier != JitTierChoice::Jit0
            || cli.jit_hot_threshold.is_some()
            || cli.jit_cache_dir.is_some()
            || cli.no_jit_cache
            || !cli.link_objects.is_empty()
            || !cli.externs.is_empty()
            || cli.keep_going
            || cli.max_parallel.is_some()
            || cli.emit_workflow_events;
        if compilation_flag {
            return Err(
                "`--replay-workflow-events` cannot be combined with compilation or emission flags"
                    .to_owned(),
            );
        }
        if cli.error_format == ErrorFormat::Json {
            return Err(
                "`--replay-workflow-events` cannot be combined with `--error-format=json`; both write stdout"
                    .to_owned(),
            );
        }
    }
    Ok(())
}

/// Splits validated `--extern NAME=PATH` arguments into name/path pairs.
pub(crate) fn extern_pairs(cli: &Cli) -> Vec<(String, PathBuf)> {
    cli.externs
        .iter()
        .map(|entry| {
            let (name, path) = entry.split_once('=').expect("`--extern` was validated");
            (name.to_owned(), PathBuf::from(path))
        })
        .collect()
}

/// Splits validated `--backend-map MODULE=BACKEND` arguments into
/// module/backend pairs.
pub(crate) fn backend_map_pairs(cli: &Cli) -> Vec<(String, String)> {
    cli.backend_map
        .iter()
        .map(|entry| {
            let (module, backend) = entry
                .split_once('=')
                .expect("`--backend-map` was validated");
            (module.to_owned(), backend.to_owned())
        })
        .collect()
}
/// Whether `path` is a `::`-separated module path.
fn is_module_path(path: &str) -> bool {
    !path.is_empty() && path.split("::").all(is_module_identifier)
}
