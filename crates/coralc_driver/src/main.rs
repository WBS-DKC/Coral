//! `coralc` command-line driver.

mod cli;
mod doc;
mod events;
mod jit_cache;
mod link;
mod loader;
mod render;

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Parser;
use cli::{BackendChoice, Cli, Emit, ErrorFormat, JitTierChoice};
use coralc_ast::items::File as AstFile;
use coralc_codegen::{Backend, ObjectFormat, Target};
use coralc_diag::{Diagnostic, Localizer, Severity, messages, sort_diagnostics};
use coralc_hir::cfg as hir_cfg;
use coralc_hir::{expand, hir};
use coralc_lexer::{build_token_trees, lex};
use coralc_query::hash::{Hasher as ContentHasher, fnv1a};
use coralc_span::{SourceMap, Sources, Span};
use coralc_workflow::{
    BackendPolicy, BuildParams, CacheMode, Port, PortKind, TargetPattern, Task, TaskId, Workflow,
    replay::Replay,
};
use events::{EventSession, Role};
use tracing_subscriber::filter::LevelFilter;

const EXIT_SUCCESS: u8 = 0;
const EXIT_DIAGNOSTICS: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_ICE: u8 = 3;

fn main() -> ExitCode {
    init_logging();
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let code = if error.use_stderr() {
                EXIT_USAGE
            } else {
                EXIT_SUCCESS
            };
            let _ = error.print();
            return ExitCode::from(code);
        }
    };
    // Compiler passes recurse with syntactic depth. The Windows main thread
    // reserves about 1 MiB of stack, which a legal but deeply nested
    // expansion (bounded by the §16.3 budgets) exhausts before the nesting
    // limit is reached; run the compiler on a dedicated stack so the budgets
    // are the effective limits, not the host thread's stack.
    match std::thread::Builder::new()
        .name("coralc".to_owned())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || compile(cli))
    {
        Ok(worker) => match worker.join() {
            Ok(code) => code,
            Err(payload) => std::panic::resume_unwind(payload),
        },
        Err(error) => {
            eprintln!("coralc: cannot spawn the compiler thread: {error}");
            ExitCode::from(EXIT_ICE)
        }
    }
}

fn compile(cli: Cli) -> ExitCode {
    match catch_unwind(AssertUnwindSafe(|| run(cli))) {
        Ok(Ok(code)) => ExitCode::from(code),
        Ok(Err(error)) => {
            eprintln!("coralc: internal compiler error: {error:#}");
            ExitCode::from(EXIT_ICE)
        }
        Err(_) => {
            eprintln!("coralc: internal compiler error");
            ExitCode::from(EXIT_ICE)
        }
    }
}

fn init_logging() {
    let level = env::var("CORAL_LOG")
        .ok()
        .and_then(|value| value.parse::<LevelFilter>().ok())
        .unwrap_or(LevelFilter::OFF);
    let _ = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_ansi(false)
        .with_writer(io::stderr)
        .try_init();
}

/// Replays a recorded `--emit-workflow-events` log (design §3.5.7).
///
/// Exits 0 for a replayed build without failures, 1 when the log contains
/// failed or blocked tasks, and 2 for unreadable or inconsistent logs.
fn replay_workflow_events(cli: &Cli) -> Result<u8> {
    let bytes = match fs::read(&cli.input) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!(
                "coralc: cannot read event log `{}`: {error}",
                cli.input.display()
            );
            return Ok(EXIT_USAGE);
        }
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        eprintln!(
            "coralc: event log `{}` is not valid UTF-8",
            cli.input.display()
        );
        return Ok(EXIT_USAGE);
    };
    let replay = match Replay::parse(text) {
        Ok(replay) => replay,
        Err(error) => {
            eprintln!("coralc: cannot replay `{}`: {error}", cli.input.display());
            return Ok(EXIT_USAGE);
        }
    };
    let mut stdout = io::stdout().lock();
    write!(stdout, "{}", replay.render())
        .and_then(|()| stdout.flush())
        .context("writing the replay report")?;
    Ok(if replay.has_failures() {
        EXIT_DIAGNOSTICS
    } else {
        EXIT_SUCCESS
    })
}

fn run(cli: Cli) -> Result<u8> {
    if let Err(message) = cli::validate(&cli) {
        eprintln!("coralc: {message}");
        return Ok(EXIT_USAGE);
    }
    if cli.replay_workflow_events {
        return replay_workflow_events(&cli);
    }
    let localizer = Localizer::builtin().context("loading built-in diagnostics")?;
    let locale = resolve_locale(&localizer, cli.locale.as_deref());
    if let Some(target) = &cli.target {
        tracing::debug!(target = target, "recorded target triple");
    }

    let mut sources = SourceMap::new();
    let bytes = match fs::read(&cli.input) {
        Ok(bytes) => bytes,
        Err(error) => {
            let file = sources.add_file(cli.input.clone(), "");
            let diagnostic = Diagnostic::error(
                messages::IO_CODE,
                messages::IO_READ_FAILED,
                Span::empty(file, 0),
            )
            .with_arg("path", cli.input.display().to_string())
            .with_arg("error", error.to_string());
            let mut diagnostics = vec![diagnostic];
            sort_diagnostics(&mut diagnostics);
            write_diagnostics(
                &diagnostics,
                cli.error_format,
                &sources,
                &localizer,
                &locale,
            )?;
            return Ok(EXIT_USAGE);
        }
    };
    let file = match sources.add_bytes(cli.input.clone(), &bytes) {
        Ok(file) => file,
        Err(invalid) => {
            let offset = u32::try_from(invalid.valid_up_to).unwrap_or(u32::MAX);
            let error_len = u32::try_from(invalid.error_len.unwrap_or(1)).unwrap_or(1);
            let file_len = sources
                .file(invalid.file)
                .map_or(0, |file| u32::try_from(file.len()).unwrap_or(u32::MAX));
            let end = offset.saturating_add(error_len).min(file_len);
            let diagnostic = Diagnostic::error(
                messages::LEX_CODE,
                messages::LEX_INVALID_UTF8,
                Span::new(invalid.file, offset, end),
            )
            .with_arg(
                "offset",
                i64::try_from(invalid.valid_up_to).unwrap_or(i64::MAX),
            );
            let mut diagnostics = vec![diagnostic];
            sort_diagnostics(&mut diagnostics);
            write_diagnostics(
                &diagnostics,
                cli.error_format,
                &sources,
                &localizer,
                &locale,
            )?;
            return Ok(EXIT_DIAGNOSTICS);
        }
    };

    // A cross target can be compiled to an object here, but only the host
    // triple can be linked into an executable by the local linker (design
    // §11.10: missing sysroot/linker fails in isolation, never silently).
    if cli.emit == Some(Emit::Exe)
        && let Some(triple) = &cli.target
        && env::var_os(link::LINKER_ENV).is_none()
        && let Ok(host) = coralc_codegen_cranelift::host_target()
        && canonical_triple(&host.triple) != canonical_triple(triple)
    {
        let diagnostic = Diagnostic::error(
            messages::TARGET_CODE,
            messages::TARGET_CROSS_LINK,
            Span::empty(file, 0),
        )
        .with_arg("target", triple.clone())
        .with_arg("host", host.triple);
        let mut diagnostics = vec![diagnostic];
        sort_diagnostics(&mut diagnostics);
        write_diagnostics(
            &diagnostics,
            cli.error_format,
            &sources,
            &localizer,
            &locale,
        )?;
        return Ok(EXIT_USAGE);
    }

    if cli.emit == Some(Emit::Workflow) {
        let workflow = workflow_plan(&cli);
        let json = workflow
            .to_canonical_json()
            .context("serializing workflow plan")?;
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "{json}")
            .and_then(|()| stdout.flush())
            .context("writing workflow plan")?;
        return Ok(EXIT_SUCCESS);
    }

    let file_name = cli
        .input
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("source");
    let mut events = EventSession::new(
        cli.emit_workflow_events,
        file_name,
        cli.target.as_deref(),
        cli.emit == Some(Emit::Exe),
    )?;

    let lexed = {
        let Some(source) = sources.file(file) else {
            bail!("source file not registered");
        };
        events.start_with_input(Role::ParseFile, fnv1a(source.text().as_bytes()))?;
        let mut output = lex(source);
        let trees = build_token_trees(source, &output.tokens);
        output.diagnostics.extend(trees.diagnostics);
        output
    };
    let mut diagnostics = lexed.diagnostics;
    sort_diagnostics(&mut diagnostics);
    write_diagnostics(
        &diagnostics,
        cli.error_format,
        &sources,
        &localizer,
        &locale,
    )?;
    let has_errors = diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error);
    if has_errors {
        events.fail(&diagnostics)?;
        return Ok(EXIT_DIAGNOSTICS);
    }

    // A bare invocation runs the front-end checks; `--emit tokens` remains the
    // only lex-only mode.
    let check_only = cli.check || cli.emit.is_none();
    if matches!(
        cli.emit,
        Some(
            Emit::Ast
                | Emit::Hir
                | Emit::Metadata
                | Emit::Doc
                | Emit::Mir
                | Emit::TagState
                | Emit::OptReport
                | Emit::Obj
                | Emit::Exe
                | Emit::Run
        )
    ) || check_only
    {
        let parsed = {
            let Some(source) = sources.file(file) else {
                bail!("source file not registered");
            };
            coralc_parser::parse(source, &lexed.tokens)
        };
        let mut diagnostics = parsed.diagnostics;
        sort_diagnostics(&mut diagnostics);
        write_diagnostics(
            &diagnostics,
            cli.error_format,
            &sources,
            &localizer,
            &locale,
        )?;
        if diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error)
        {
            events.fail(&diagnostics)?;
            return Ok(EXIT_DIAGNOSTICS);
        }
        let ast_dump = (cli.emit == Some(Emit::Ast)).then(|| coralc_ast::dump(&parsed.file));
        events.finish_with_hash(stage_digest(
            "parse_file",
            &sources,
            parsed.file.kind.items.len(),
            ast_dump.as_deref(),
        ))?;
        match cli.emit {
            Some(Emit::Ast) => {
                let dump = ast_dump.unwrap_or_else(|| coralc_ast::dump(&parsed.file));
                let mut stdout = io::stdout().lock();
                stdout
                    .write_all(dump.as_bytes())
                    .and_then(|()| stdout.flush())
                    .context("writing AST dump")?;
            }
            Some(Emit::Hir) => {
                let Some(krate) = lower_frontend(
                    &parsed.file,
                    file,
                    &cli,
                    &mut sources,
                    &localizer,
                    &locale,
                    &mut events,
                )?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                let dump = coralc_hir::dump(&krate);
                let mut stdout = io::stdout().lock();
                stdout
                    .write_all(dump.as_bytes())
                    .and_then(|()| stdout.flush())
                    .context("writing HIR dump")?;
            }
            Some(Emit::Metadata) => {
                let Some(krate) = lower_frontend(
                    &parsed.file,
                    file,
                    &cli,
                    &mut sources,
                    &localizer,
                    &locale,
                    &mut events,
                )?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                let Some(source) = sources.file(file) else {
                    bail!("source file not registered");
                };
                let metadata =
                    coralc_metadata::build(&krate, source, &metadata_options(&cli, &localizer))
                        .context("building package metadata")?;
                let mut payload = metadata.to_json().context("encoding package metadata")?;
                payload.push('\n');
                match &cli.output {
                    Some(path) => write_bytes(path, payload.as_bytes())?,
                    None => {
                        let mut stdout = io::stdout().lock();
                        stdout
                            .write_all(payload.as_bytes())
                            .and_then(|()| stdout.flush())
                            .context("writing metadata JSON")?;
                    }
                }
            }
            Some(Emit::Doc) => {
                let Some(krate) = lower_frontend(
                    &parsed.file,
                    file,
                    &cli,
                    &mut sources,
                    &localizer,
                    &locale,
                    &mut events,
                )?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                let title = cli.doc_title.clone().unwrap_or_else(|| {
                    cli.input
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .unwrap_or("coral")
                        .to_owned()
                });
                let html = doc::render(&krate, Sources::Map(&sources), &title);
                let mut stdout = io::stdout().lock();
                stdout
                    .write_all(html.as_bytes())
                    .and_then(|()| stdout.flush())
                    .context("writing doc HTML")?;
            }
            Some(Emit::Mir) => {
                let Some(krate) = lower_frontend(
                    &parsed.file,
                    file,
                    &cli,
                    &mut sources,
                    &localizer,
                    &locale,
                    &mut events,
                )?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                let Some(pipeline) =
                    check_pipeline(&krate, &cli, &sources, &localizer, &locale, &mut events)?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                if run_tags(
                    &krate,
                    &pipeline.bodies,
                    &cli,
                    &sources,
                    &localizer,
                    &locale,
                    &mut events,
                )?
                .is_none()
                {
                    return Ok(EXIT_DIAGNOSTICS);
                }
                let Some(mono) =
                    run_mono(&pipeline, &cli, &sources, &localizer, &locale, &mut events)?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                let mut dump = coralc_mir::dump(&pipeline.bodies, &pipeline.checked.def_names);
                dump.push_str("\n# MonoMIR\n");
                dump.push_str(&coralc_mono::dump(&mono, &pipeline.checked.def_names));
                let mut stdout = io::stdout().lock();
                stdout
                    .write_all(dump.as_bytes())
                    .and_then(|()| stdout.flush())
                    .context("writing MIR dump")?;
            }
            Some(Emit::TagState) => {
                let Some(krate) = lower_frontend(
                    &parsed.file,
                    file,
                    &cli,
                    &mut sources,
                    &localizer,
                    &locale,
                    &mut events,
                )?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                let Some(pipeline) =
                    check_pipeline(&krate, &cli, &sources, &localizer, &locale, &mut events)?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                let Some(tags) = run_tags(
                    &krate,
                    &pipeline.bodies,
                    &cli,
                    &sources,
                    &localizer,
                    &locale,
                    &mut events,
                )?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                let mut dump = String::from("# TagState\n");
                for (position, report) in tags.reports.iter().enumerate() {
                    if position > 0 {
                        dump.push('\n');
                    }
                    for line in &report.lines {
                        dump.push_str(line);
                        dump.push('\n');
                    }
                }
                let mut stdout = io::stdout().lock();
                stdout
                    .write_all(dump.as_bytes())
                    .and_then(|()| stdout.flush())
                    .context("writing tag-state report")?;
            }
            Some(Emit::OptReport) => {
                let Some(krate) = lower_frontend(
                    &parsed.file,
                    file,
                    &cli,
                    &mut sources,
                    &localizer,
                    &locale,
                    &mut events,
                )?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                let Some(pipeline) =
                    check_pipeline(&krate, &cli, &sources, &localizer, &locale, &mut events)?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                if run_tags(
                    &krate,
                    &pipeline.bodies,
                    &cli,
                    &sources,
                    &localizer,
                    &locale,
                    &mut events,
                )?
                .is_none()
                {
                    return Ok(EXIT_DIAGNOSTICS);
                }
                let Some(mut mono) =
                    run_mono(&pipeline, &cli, &sources, &localizer, &locale, &mut events)?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                let report = optimize_mono(&krate, &mut mono, &cli);
                let json = report.to_json();
                let mut stdout = io::stdout().lock();
                stdout
                    .write_all(json.as_bytes())
                    .and_then(|()| stdout.flush())
                    .context("writing the optimization report")?;
            }
            Some(Emit::Obj | Emit::Exe | Emit::Run) => {
                let Some(krate) = lower_frontend(
                    &parsed.file,
                    file,
                    &cli,
                    &mut sources,
                    &localizer,
                    &locale,
                    &mut events,
                )?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                let Some(pipeline) =
                    check_pipeline(&krate, &cli, &sources, &localizer, &locale, &mut events)?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                if run_tags(
                    &krate,
                    &pipeline.bodies,
                    &cli,
                    &sources,
                    &localizer,
                    &locale,
                    &mut events,
                )?
                .is_none()
                {
                    return Ok(EXIT_DIAGNOSTICS);
                }
                let Some(mut mono) =
                    run_mono(&pipeline, &cli, &sources, &localizer, &locale, &mut events)?
                else {
                    return Ok(EXIT_DIAGNOSTICS);
                };
                // Tiered promotion instruments instance call sites and watch
                // sessions swap versioned instances through stable entries;
                // both rely on call boundaries, so they keep the unoptimized
                // MIR.
                if !(cli.emit == Some(Emit::Run)
                    && (cli.watch || cli.jit_tier == JitTierChoice::Auto))
                {
                    optimize_mono(&krate, &mut mono, &cli);
                }
                if cli.emit == Some(Emit::Run) {
                    if cli.watch && sources.files().count() > 1 {
                        eprintln!(
                            "coralc: `--watch` hot reload needs a single module file, but `{}` loads {} files; drop `--watch` or inline the modules",
                            cli.input.display(),
                            sources.files().count()
                        );
                        return Ok(EXIT_USAGE);
                    }
                    let scope = hot_reload_scope(&krate);
                    let cache_input = source_bundle(&sources);
                    return run_jit_program(&cli, mono, &bytes, &cache_input, &scope, &locale);
                }
                events.start(Role::CodegenUnit)?;
                let hybrid_image = match hybrid_exe_image(&cli, &krate, &mono) {
                    Ok(image) => image,
                    Err(error) => {
                        events.fail(&[])?;
                        return Err(error);
                    }
                };
                let hybrid = hybrid_image.is_some();
                let images = match hybrid_image.map_or_else(
                    || compile_images(&cli, &mono),
                    |image| {
                        Ok(vec![UnitImage {
                            unit: String::new(),
                            image,
                        }])
                    },
                ) {
                    Ok(images) => {
                        events.finish_with_hash(images_digest(&images))?;
                        images
                    }
                    Err(error) => {
                        events.fail(&[])?;
                        return Err(error);
                    }
                };
                if cli.emit == Some(Emit::Exe) {
                    events.start_with_input(Role::Link, images_digest(&images))?;
                    let executable = match write_executable(&cli, &images, hybrid) {
                        Ok(path) => path,
                        Err(error) => {
                            events.fail(&[])?;
                            return Err(error);
                        }
                    };
                    let bytes = fs::read(&executable)
                        .with_context(|| format!("reading {} for hashing", executable.display()))?;
                    events.finish_with_hash(fnv1a(&bytes))?;
                } else {
                    write_object(&cli, &images[0].image)?;
                }
            }
            _ => {}
        }
        if check_only {
            let Some(krate) = lower_frontend(
                &parsed.file,
                file,
                &cli,
                &mut sources,
                &localizer,
                &locale,
                &mut events,
            )?
            else {
                return Ok(EXIT_DIAGNOSTICS);
            };
            let Some(pipeline) =
                check_pipeline(&krate, &cli, &sources, &localizer, &locale, &mut events)?
            else {
                return Ok(EXIT_DIAGNOSTICS);
            };
            if run_tags(
                &krate,
                &pipeline.bodies,
                &cli,
                &sources,
                &localizer,
                &locale,
                &mut events,
            )?
            .is_none()
            {
                return Ok(EXIT_DIAGNOSTICS);
            }
            if run_mono(&pipeline, &cli, &sources, &localizer, &locale, &mut events)?.is_none() {
                return Ok(EXIT_DIAGNOSTICS);
            }
        }
    }

    if cli.emit == Some(Emit::Tokens) {
        let Some(source) = sources.file(file) else {
            bail!("source file not registered");
        };
        let dump = render::dump_tokens(source, &lexed.tokens);
        let mut stdout = io::stdout().lock();
        stdout
            .write_all(dump.as_bytes())
            .and_then(|()| stdout.flush())
            .context("writing token dump")?;
    }
    Ok(EXIT_SUCCESS)
}

/// Triple spelling used for host/target identity, so the aliases the shared
/// target table accepts (`arm64` for `aarch64`, `amd64` for `x86_64`) and an
/// operating-system version suffix (`darwin27.2.0`) do not read as a
/// cross compilation.
fn canonical_triple(triple: &str) -> String {
    let lowered = triple.trim().to_ascii_lowercase();
    let mut parts: Vec<&str> = lowered.split('-').collect();
    if let Some(arch) = parts.first_mut() {
        *arch = match *arch {
            "arm64" => "aarch64",
            "amd64" => "x86_64",
            other => other,
        };
    }
    if let Some(platform) = parts.last_mut() {
        *platform = platform.trim_end_matches(|tail: char| tail.is_ascii_digit() || tail == '.');
    }
    parts.join("-")
}

/// The target code generation builds for: a spelling whose canonical form is
/// the host's resolves to the host triple, which every backend accepts.
fn requested_target(cli: &Cli, host: &Target) -> Result<Target> {
    let Some(triple) = &cli.target else {
        return Ok(host.clone());
    };
    if canonical_triple(triple) == canonical_triple(&host.triple) {
        return Ok(host.clone());
    }
    Target::new(triple.clone())
        .with_context(|| format!("target `{triple}` is outside the shared target table"))
}

/// Built-in configuration tags for the selected target and profile, plus
/// every custom tag supplied with `--tag`.
fn config_tags(cli: &Cli) -> hir_cfg::CfgSet {
    let mut cfg = hir_cfg::CfgSet::from_target(cli.target.as_deref(), cli.release);
    for tag in &cli.tags {
        cfg.insert(tag.as_str());
    }
    cfg
}

/// Cranelift version frozen by the workspace lockfile (design appendix D).
const CRANELIFT_VERSION: &str = "0.121.0";

/// Build parameters recorded in the emitted `.coralmeta` document.
///
/// Every field here is a deterministic function of the command line and the
/// toolchain build, never of the host environment (design §14.5, §16.3 S6).
fn metadata_options(cli: &Cli, localizer: &Localizer) -> coralc_metadata::BuildOptions {
    let mut config_tags: Vec<String> = config_tags(cli).iter().map(str::to_owned).collect();
    config_tags.sort();
    let mut by_module = BTreeMap::new();
    let mut default_backend = match cli.backend {
        BackendChoice::Cranelift => "cranelift",
        BackendChoice::Llvm => "llvm",
        BackendChoice::Mixed => "mixed",
    }
    .to_owned();
    for entry in &cli.backend_map {
        if let Some((module, backend)) = entry.split_once('=') {
            if module == "default" {
                default_backend = backend.to_owned();
            } else {
                by_module.insert(module.to_owned(), backend.to_owned());
            }
        }
    }
    let toolchain = coralc_metadata::Toolchain {
        rustc: option_env!("CARGO_PKG_RUST_VERSION")
            .unwrap_or("unknown")
            .to_owned(),
        llvm: if cfg!(feature = "llvm") {
            "llvm-sys 211.0.0".to_owned()
        } else {
            "absent".to_owned()
        },
        cranelift: CRANELIFT_VERSION.to_owned(),
        metadata_schema: coralc_metadata::FORMAT_VERSION,
    };
    coralc_metadata::BuildOptions {
        package_id: cli
            .input
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("coral.package")
            .to_owned(),
        package_version: env!("CARGO_PKG_VERSION").to_owned(),
        edition: "2024".to_owned(),
        toolchain,
        config_tags,
        target: coralc_metadata::Target {
            triple: cli.target.clone(),
            cpu_features: Vec::new(),
            gpu_backends: Vec::new(),
        },
        profile: coralc_metadata::Profile {
            name: if cli.release { "release" } else { "dev" }.to_owned(),
            opt_level: if cli.release { "2" } else { "0" }.to_owned(),
            panic: "abort".to_owned(),
            jit_default: false,
        },
        backend: coralc_metadata::Backend {
            default: default_backend,
            by_module,
        },
        runtime_features: Vec::new(),
        message_catalog: coralc_metadata::MessageCatalog {
            version: 1,
            default_locale: "en-US".to_owned(),
            locales: localizer.locales().map(str::to_owned).collect(),
        },
    }
}

/// Length-prefixed concatenation of every registered source text.
///
/// The JIT cache key must cover unit files loaded through `mod` declarations,
/// not just the entry file. Length prefixes keep the encoding unambiguous.
fn source_bundle(sources: &SourceMap) -> Vec<u8> {
    let mut bundle = Vec::new();
    for file in sources.files() {
        bundle.extend_from_slice(&(file.len() as u64).to_le_bytes());
        bundle.extend_from_slice(file.text().as_bytes());
    }
    bundle
}

fn lower_frontend(
    parsed: &AstFile,
    file: coralc_span::FileId,
    cli: &Cli,
    sources: &mut SourceMap,
    localizer: &Localizer,
    locale: &str,
    events: &mut EventSession,
) -> Result<Option<hir::HirCrate>> {
    let base = config_tags(cli);
    events.start_with_input(Role::CfgExpand, config_digest(&base))?;
    let cfg = {
        let Some(source) = sources.file(file) else {
            bail!("source file not registered");
        };
        match hir_cfg::cfg_for_file(&base, parsed, source) {
            Ok(cfg) => cfg,
            Err(mut diagnostics) => {
                sort_diagnostics(&mut diagnostics);
                write_diagnostics(&diagnostics, cli.error_format, sources, localizer, locale)?;
                events.fail(&diagnostics)?;
                return Ok(None);
            }
        }
    };
    events.finish()?;
    let krate = {
        let Some(source) = sources.file(file) else {
            bail!("source file not registered");
        };
        events.start(Role::ExpandMacros)?;
        let expanded = expand::expand(parsed, &cfg, source);
        let mut diagnostics = expanded.diagnostics;
        sort_diagnostics(&mut diagnostics);
        write_diagnostics(&diagnostics, cli.error_format, sources, localizer, locale)?;
        if diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error)
        {
            events.fail(&diagnostics)?;
            return Ok(None);
        }
        events.finish_with_hash(stage_digest(
            "expand_macros",
            sources,
            expanded.file.kind.items.len(),
            None,
        ))?;
        events.start(Role::LowerHir)?;
        let lowered = hir::lower(&expanded.file, &cfg, source);
        let mut diagnostics = lowered.diagnostics;
        sort_diagnostics(&mut diagnostics);
        write_diagnostics(&diagnostics, cli.error_format, sources, localizer, locale)?;
        if diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error)
        {
            events.fail(&diagnostics)?;
            return Ok(None);
        }
        (lowered.krate, lowered.node_count)
    };
    let (mut krate, node_count) = krate;
    let root_dir = cli.input.parent().unwrap_or(Path::new(".")).to_path_buf();
    let externs = cli::extern_pairs(cli);
    let mut diagnostics = loader::load_external_modules(
        &mut krate, &root_dir, &cli.input, file, node_count, &base, &externs, sources,
    );
    sort_diagnostics(&mut diagnostics);
    write_diagnostics(&diagnostics, cli.error_format, sources, localizer, locale)?;
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        events.fail(&diagnostics)?;
        return Ok(None);
    }
    if cli.aot_only {
        let mut diagnostics = aot_only_diagnostics(&krate);
        sort_diagnostics(&mut diagnostics);
        write_diagnostics(&diagnostics, cli.error_format, sources, localizer, locale)?;
        if diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error)
        {
            events.fail(&diagnostics)?;
            return Ok(None);
        }
    }
    let hir_dump = (cli.emit == Some(Emit::Hir)).then(|| coralc_hir::dump(&krate));
    events.finish_with_hash(stage_digest(
        "lower_hir",
        sources,
        krate.items.len(),
        hir_dump.as_deref(),
    ))?;
    Ok(Some(krate))
}

/// Stage output digest for the event stream.
///
/// The AST and HIR dumps grow quadratically on left-deep operator chains, so
/// they are only materialized when the dump itself is the requested artifact;
/// otherwise the digest covers the stage name, the sources it consumed and
/// its item count, which stays stable for identical compilations.
fn stage_digest(stage: &str, sources: &SourceMap, items: usize, dump: Option<&str>) -> u64 {
    if let Some(dump) = dump {
        return fnv1a(dump.as_bytes());
    }
    let mut hasher = ContentHasher::new();
    hasher.write_framed(stage.as_bytes());
    hasher.write(&fnv1a(&source_bundle(sources)).to_le_bytes());
    hasher.write(&(items as u64).to_le_bytes());
    hasher.finish()
}

/// Content hash of the configuration tag set (every tag length-prefixed, so
/// the digest covers exactly the tags that gate `#[when]` and file tags).
fn config_digest(cfg: &hir_cfg::CfgSet) -> u64 {
    let mut hasher = ContentHasher::new();
    for tag in cfg.iter() {
        hasher.write_framed(tag.as_bytes());
    }
    hasher.finish()
}

/// Rejects `#[jit]`/`#[hot_reload]` callables in an AOT-only build (§13.6).
fn aot_only_diagnostics(krate: &hir::HirCrate) -> Vec<Diagnostic> {
    fn attribute_name(attr: &coralc_ast::attr::Attribute) -> Option<&str> {
        match &attr.kind.path.kind.segments.last()?.kind {
            coralc_ast::path::PathIdentKind::Ident(name) => Some(name),
            _ => None,
        }
    }
    fn check_attrs(attrs: &[coralc_ast::attr::Attribute], item: &str, out: &mut Vec<Diagnostic>) {
        for attr in attrs {
            let Some(attribute) = attribute_name(attr) else {
                continue;
            };
            if attribute == "jit" || attribute == "hot_reload" {
                out.push(
                    Diagnostic::error(
                        messages::AOT_JIT_ATTRIBUTE_CODE,
                        messages::AOT_JIT_ATTRIBUTE,
                        attr.span,
                    )
                    .with_arg("attribute", attribute)
                    .with_arg("item", item.to_owned()),
                );
            }
        }
    }
    fn walk_items(items: &[hir::HirItem], out: &mut Vec<Diagnostic>) {
        for item in items {
            match &item.kind {
                hir::HirItemKind::Function(function) => {
                    check_attrs(&function.attrs, &function.name.kind.name, out);
                }
                hir::HirItemKind::Proc(proc_item) => {
                    check_attrs(&proc_item.attrs, &proc_item.name.kind.name, out);
                }
                hir::HirItemKind::Impl(implement) => {
                    for entry in &implement.items {
                        if let hir::HirImplItemKind::Method(method) = &entry.kind {
                            check_attrs(&method.attrs, &method.name.kind.name, out);
                        }
                    }
                }
                hir::HirItemKind::Module(module) => {
                    if let hir::HirModuleBody::Inline(children) = &module.body {
                        walk_items(children, out);
                    }
                }
                _ => {}
            }
        }
    }
    let mut diagnostics = Vec::new();
    walk_items(&krate.items, &mut diagnostics);
    diagnostics
}

/// Items a hot-reload session swaps when a new version commits (design §12.6):
/// callables carrying `#[hot_reload]` plus everything inside `#[hot_reload]`
/// modules.
///
/// Everything else — `#[aot]`, `#[jit]`, `#[auto]` and unannotated items — is
/// bound once to the initial image and keeps serving until the process exits,
/// mirroring the fixed-tier half of E-23 on the current JIT-only `--emit=run`
/// path.
#[derive(Clone, Debug, Default)]
struct HotScope {
    ids: BTreeSet<hir::HirId>,
    modules: Vec<Vec<String>>,
}

impl HotScope {
    /// Whether nothing is marked reloadable; such sessions reload every
    /// instance (the plain `--watch` behaviour).
    fn is_empty(&self) -> bool {
        self.ids.is_empty() && self.modules.is_empty()
    }

    /// Whether `instance` belongs to the reloadable scope.
    fn contains(&self, instance: &coralc_mono::Instance) -> bool {
        self.ids.contains(&instance.body.hir)
            || self
                .modules
                .iter()
                .any(|module| instance.body.module.starts_with(module))
    }
}

fn attribute_named(attrs: &[coralc_ast::attr::Attribute], name: &str) -> bool {
    attrs.iter().any(|attr| {
        matches!(
            attr.kind.path.kind.segments.last().map(|segment| &segment.kind),
            Some(coralc_ast::path::PathIdentKind::Ident(ident)) if ident == name
        )
    })
}

fn hot_reload_scope(krate: &hir::HirCrate) -> HotScope {
    fn walk_items(
        items: &[hir::HirItem],
        prefix: &mut Vec<String>,
        inherited: bool,
        scope: &mut HotScope,
    ) {
        for item in items {
            match &item.kind {
                hir::HirItemKind::Function(function) => {
                    if inherited || attribute_named(&function.attrs, "hot_reload") {
                        scope.ids.insert(item.id);
                    }
                }
                hir::HirItemKind::Proc(proc_item) => {
                    if inherited || attribute_named(&proc_item.attrs, "hot_reload") {
                        scope.ids.insert(item.id);
                    }
                }
                hir::HirItemKind::Impl(implement) => {
                    let hot = inherited || attribute_named(&implement.attrs, "hot_reload");
                    for entry in &implement.items {
                        if let hir::HirImplItemKind::Method(method) = &entry.kind
                            && (hot || attribute_named(&method.attrs, "hot_reload"))
                        {
                            scope.ids.insert(entry.id);
                        }
                    }
                }
                hir::HirItemKind::Module(module) => {
                    let hot = inherited || attribute_named(&module.attrs, "hot_reload");
                    prefix.push(module.name.kind.name.clone());
                    if hot {
                        scope.modules.push(prefix.clone());
                    }
                    if let hir::HirModuleBody::Inline(children) = &module.body {
                        walk_items(children, prefix, hot, scope);
                    }
                    prefix.pop();
                }
                _ => {}
            }
        }
    }
    let mut scope = HotScope::default();
    walk_items(&krate.items, &mut Vec::new(), false, &mut scope);
    scope
}

/// Callables that live in the JIT half of a hybrid executable (design §12.4):
/// `#[jit]` and `#[hot_reload]` items plus everything inside such modules.
/// `#[hot_reload]` implies `#[jit]`, so both attrs select the JIT image.
fn jit_scope(krate: &hir::HirCrate) -> HotScope {
    fn marked(attrs: &[coralc_ast::attr::Attribute]) -> bool {
        attribute_named(attrs, "jit") || attribute_named(attrs, "hot_reload")
    }
    fn walk_items(
        items: &[hir::HirItem],
        prefix: &mut Vec<String>,
        inherited: bool,
        scope: &mut HotScope,
    ) {
        for item in items {
            match &item.kind {
                hir::HirItemKind::Function(function) => {
                    if inherited || marked(&function.attrs) {
                        scope.ids.insert(item.id);
                    }
                }
                hir::HirItemKind::Proc(proc_item) => {
                    if inherited || marked(&proc_item.attrs) {
                        scope.ids.insert(item.id);
                    }
                }
                hir::HirItemKind::Impl(implement) => {
                    let scope_marked = inherited || marked(&implement.attrs);
                    for entry in &implement.items {
                        if let hir::HirImplItemKind::Method(method) = &entry.kind
                            && (scope_marked || marked(&method.attrs))
                        {
                            scope.ids.insert(entry.id);
                        }
                    }
                }
                hir::HirItemKind::Module(module) => {
                    let scope_marked = inherited || marked(&module.attrs);
                    prefix.push(module.name.kind.name.clone());
                    if scope_marked {
                        scope.modules.push(prefix.clone());
                    }
                    if let hir::HirModuleBody::Inline(children) = &module.body {
                        walk_items(children, prefix, scope_marked, scope);
                    }
                    prefix.pop();
                }
                _ => {}
            }
        }
    }
    let mut scope = HotScope::default();
    walk_items(&krate.items, &mut Vec::new(), false, &mut scope);
    scope
}

/// Builds the hybrid executable image when the program has JIT instances
/// (design §12.5): the `#[jit]`/`#[hot_reload]` instances become one embedded
/// Cranelift image booted through `coralrt_jit`, every other instance stays
/// AOT, and the AOT call sites bind to per-instance stubs.
///
/// Returns `None` for builds that keep the whole-program AOT image: non-`exe`
/// emitters, AOT-only builds (which reject `#[jit]` outright, E-AOT-001),
/// non-Cranelift backends (the stub/table machinery is backend-specific and
/// LLVM emission stays whole-program for v1), and programs without JIT
/// instances. The program entry always stays AOT.
fn hybrid_exe_image(
    cli: &Cli,
    krate: &hir::HirCrate,
    mono: &coralc_mono::MonoOutput,
) -> Result<Option<coralc_codegen::ObjectImage>> {
    if cli.emit != Some(Emit::Exe) || cli.aot_only || cli.backend != BackendChoice::Cranelift {
        return Ok(None);
    }
    let scope = jit_scope(krate);
    if scope.is_empty() {
        return Ok(None);
    }
    let jit: Vec<usize> = mono
        .instances
        .iter()
        .enumerate()
        .filter(|(_, instance)| scope.contains(instance))
        .filter(|(_, instance)| !(instance.body.module.is_empty() && instance.body.name == "main"))
        .map(|(index, _)| index)
        .collect();
    if jit.is_empty() {
        return Ok(None);
    }
    let host = coralc_codegen_cranelift::host_target().context("detecting the host target")?;
    let target = requested_target(cli, &host)?;
    let image = coralc_codegen_cranelift::compile_object_jit_selected(
        mono,
        &host,
        coralc_codegen_cranelift::JitTier::Baseline,
        &jit,
    )
    .context("compiling the embedded JIT image")?;
    let hybrid = coralc_codegen_cranelift::compile_hybrid(mono, &target, &jit, &image.bytes)
        .context("generating hybrid code")?;
    Ok(Some(hybrid))
}

/// Export table of one image under `scope`: the reloadable instances only,
/// or every symbol when nothing is marked reloadable.
fn reload_exports(
    mono: &coralc_mono::MonoOutput,
    image: &coralc_codegen_cranelift::JitProgram,
    scope: &HotScope,
) -> BTreeMap<String, usize> {
    if scope.is_empty() {
        return image.symbols().iter().cloned().collect();
    }
    let mut exports = BTreeMap::new();
    for instance in &mono.instances {
        if !scope.contains(instance) {
            continue;
        }
        let symbol = coralc_codegen_cranelift::mangle(&instance.symbol);
        if let Some(address) = image.symbol(&symbol) {
            exports.insert(symbol, address);
        }
    }
    exports
}

/// Result of the type checking, MIR and borrow checking pipeline shared by the
/// semantic emitters. Tag analysis and monomorphization run on top of it in
/// specification order (§11.1: borrow check, tags, code generation).
struct CheckedPipeline {
    checked: coralc_typeck::CheckOutput,
    bodies: Vec<coralc_mir::Body>,
}

fn check_pipeline(
    krate: &hir::HirCrate,
    cli: &Cli,
    sources: &SourceMap,
    localizer: &Localizer,
    locale: &str,
    events: &mut EventSession,
) -> Result<Option<CheckedPipeline>> {
    events.start(Role::Typeck)?;
    let resolved = coralc_resolve::resolve(krate, &[]);
    let mut diagnostics = resolved.diagnostics;
    sort_diagnostics(&mut diagnostics);
    write_diagnostics(&diagnostics, cli.error_format, sources, localizer, locale)?;
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        events.fail(&diagnostics)?;
        return Ok(None);
    }
    let checked = coralc_typeck::check_crate(krate, sources);
    let mut diagnostics = checked.diagnostics.clone();
    sort_diagnostics(&mut diagnostics);
    write_diagnostics(&diagnostics, cli.error_format, sources, localizer, locale)?;
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        events.fail(&diagnostics)?;
        return Ok(None);
    }
    events.finish()?;
    events.start(Role::BuildMir)?;
    let bodies = coralc_mir::build(krate, &checked, sources);
    events.finish_with_hash(fnv1a(
        coralc_mir::dump(&bodies, &checked.def_names).as_bytes(),
    ))?;
    events.start(Role::Borrowck)?;
    let mut diagnostics = coralc_borrowck::check(&bodies, &checked);
    sort_diagnostics(&mut diagnostics);
    write_diagnostics(&diagnostics, cli.error_format, sources, localizer, locale)?;
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        events.fail(&diagnostics)?;
        return Ok(None);
    }
    events.finish()?;
    // The verifier's move checks cross-check the borrow checker (§7.4), so it
    // runs once borrow checking has accepted the bodies; a failure afterwards
    // is a compiler bug, not a user error.
    let mut failures = Vec::new();
    for body in &bodies {
        for error in coralc_mir::verify(body) {
            failures.push(format!("{}: {error}", body.name));
        }
    }
    if !failures.is_empty() {
        bail!("MIR verification failed:\n{}", failures.join("\n"));
    }
    Ok(Some(CheckedPipeline { checked, bodies }))
}

fn run_mono(
    pipeline: &CheckedPipeline,
    cli: &Cli,
    sources: &SourceMap,
    localizer: &Localizer,
    locale: &str,
    events: &mut EventSession,
) -> Result<Option<coralc_mono::MonoOutput>> {
    events.start(Role::MonoInstance)?;
    let mono = coralc_mono::monomorphize(&pipeline.bodies, &pipeline.checked);
    let mut diagnostics = mono.diagnostics.clone();
    sort_diagnostics(&mut diagnostics);
    write_diagnostics(&diagnostics, cli.error_format, sources, localizer, locale)?;
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        events.fail(&diagnostics)?;
        return Ok(None);
    }
    events.finish_with_hash(fnv1a(
        coralc_mono::dump(&mono, &pipeline.checked.def_names).as_bytes(),
    ))?;
    Ok(Some(mono))
}

/// Callables that keep their call boundary during cross-procedure
/// optimization (design §B barriers): `#[jit]` and `#[hot_reload]` items,
/// keyed by module path and item name. A module-level attribute applies to
/// every callable below it; `hot_reload` wins when both apply.
fn optimization_barriers(krate: &hir::HirCrate) -> BTreeMap<(Vec<String>, String), String> {
    fn barrier_of(
        inherited: Option<&'static str>,
        attrs: &[coralc_ast::attr::Attribute],
    ) -> Option<&'static str> {
        if inherited == Some("hot_reload") || attribute_named(attrs, "hot_reload") {
            Some("hot_reload")
        } else if inherited == Some("jit") || attribute_named(attrs, "jit") {
            Some("jit")
        } else {
            None
        }
    }
    fn note(
        barriers: &mut BTreeMap<(Vec<String>, String), String>,
        module: &[String],
        name: &str,
        barrier: Option<&str>,
    ) {
        if let Some(barrier) = barrier {
            barriers.insert((module.to_vec(), name.to_owned()), barrier.to_owned());
        }
    }
    fn walk_items(
        items: &[hir::HirItem],
        prefix: &mut Vec<String>,
        inherited: Option<&'static str>,
        barriers: &mut BTreeMap<(Vec<String>, String), String>,
    ) {
        for item in items {
            match &item.kind {
                hir::HirItemKind::Function(function) => note(
                    barriers,
                    prefix,
                    &function.name.kind.name,
                    barrier_of(inherited, &function.attrs),
                ),
                hir::HirItemKind::Proc(proc_item) => note(
                    barriers,
                    prefix,
                    &proc_item.name.kind.name,
                    barrier_of(inherited, &proc_item.attrs),
                ),
                hir::HirItemKind::Trait(trait_item) => {
                    let inherited = barrier_of(inherited, &trait_item.attrs);
                    for member in &trait_item.items {
                        if let hir::HirTraitItemKind::Method(method) = &member.kind {
                            note(
                                barriers,
                                prefix,
                                &method.name.kind.name,
                                barrier_of(inherited, &method.attrs),
                            );
                        }
                    }
                }
                hir::HirItemKind::Impl(implement) => {
                    let inherited = barrier_of(inherited, &implement.attrs);
                    for entry in &implement.items {
                        if let hir::HirImplItemKind::Method(method) = &entry.kind {
                            note(
                                barriers,
                                prefix,
                                &method.name.kind.name,
                                barrier_of(inherited, &method.attrs),
                            );
                        }
                    }
                }
                hir::HirItemKind::Module(module) => {
                    prefix.push(module.name.kind.name.clone());
                    let inherited = barrier_of(inherited, &module.attrs);
                    if let hir::HirModuleBody::Inline(children) = &module.body {
                        walk_items(children, prefix, inherited, barriers);
                    }
                    prefix.pop();
                }
                _ => {}
            }
        }
    }
    let mut barriers = BTreeMap::new();
    walk_items(&krate.items, &mut Vec::new(), None, &mut barriers);
    barriers
}

/// Runs cross-procedure MIR optimization over the monomorphized instances
/// (design §7.5) and returns the report backing `--emit=opt-report`.
fn optimize_mono(
    krate: &hir::HirCrate,
    mono: &mut coralc_mono::MonoOutput,
    cli: &Cli,
) -> coralc_opt::OptReport {
    let backend = match cli.backend {
        BackendChoice::Cranelift => "cranelift",
        BackendChoice::Llvm => "llvm",
        BackendChoice::Mixed => "mixed",
    };
    let options = coralc_opt::OptOptions {
        barriers: optimization_barriers(krate),
        backend: backend.to_owned(),
        target: cli.target.clone(),
        aot_only: cli.aot_only,
        ..coralc_opt::OptOptions::default()
    };
    coralc_opt::optimize(mono, &options)
}

/// Compiles the program with the Cranelift JIT and runs it in this process.
///
/// The program's exit code becomes the process exit code; compiler failures
/// before execution still use the `coralc` exit codes. The JIT always targets
/// the host, so a differing `--target` is a usage error, never a guess.
///
/// With `--jit-tier=auto` the session runs instrumented JIT-0 and a monitor
/// thread promotes the program to a JIT-1 image once the profile hub reports
/// hot functions (compiler design §12.8). With `--watch` the session instead
/// hot-reloads recompiled source through versioned commits (§12.6).
///
/// With `--jit-cache-dir` (or the default `.coral/jit-cache` next to the
/// entry file) a fixed tier persists its object image: an entry whose key
/// (source, toolchain, target, CPU features, config tags, dependencies,
/// tier, layout) matches is relocated and run directly, and a miss
/// recompiles and stores a fresh entry (§12.7). The store prunes the
/// directory back to its entry/byte limits, and `--no-jit-cache` disables
/// the default directory entirely.
/// JIT cache directory of this session (§12.7).
///
/// An explicit `--jit-cache-dir` wins; otherwise fixed-tier runs default to
/// `.coral/jit-cache` next to the entry file. Watch sessions and the auto
/// tier never cache — reloaded versions bypass the cache and instrumented
/// tier-0 images are session-specific — and `--no-jit-cache` disables the
/// default directory.
fn effective_jit_cache_dir(cli: &Cli) -> Option<PathBuf> {
    if cli.no_jit_cache || cli.watch || cli.jit_tier == JitTierChoice::Auto {
        return None;
    }
    Some(cli.jit_cache_dir.clone().unwrap_or_else(|| {
        cli.input
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(".coral")
            .join("jit-cache")
    }))
}

fn run_jit_program(
    cli: &Cli,
    mono: coralc_mono::MonoOutput,
    source_bytes: &[u8],
    cache_input: &[u8],
    scope: &HotScope,
    locale: &str,
) -> Result<u8> {
    let host = coralc_codegen_cranelift::host_target().context("detecting the host target")?;
    if let Some(triple) = &cli.target
        && canonical_triple(&host.triple) != canonical_triple(triple)
    {
        eprintln!(
            "coralc: `--emit=run` executes on the host `{}`; the requested target `{triple}` needs `--emit=exe`",
            host.triple
        );
        return Ok(EXIT_USAGE);
    }
    if cli.watch {
        return run_watch_session(cli, mono, source_bytes, scope, host, locale);
    }
    let mono = Arc::new(mono);
    let registry = Arc::new(coralrt_jit::Registry::new());
    let mut hosts: Vec<coralc_codegen_cranelift::HostSymbol<'_>> = coralrt_jit::host_symbols()
        .into_iter()
        .map(|(name, address)| coralc_codegen_cranelift::HostSymbol { name, address })
        .collect();
    let (tier, options) = match cli.jit_tier {
        JitTierChoice::Jit0 => (
            coralc_codegen_cranelift::JitTier::Baseline,
            coralc_codegen_cranelift::JitOptions::default(),
        ),
        JitTierChoice::Jit1 => (
            coralc_codegen_cranelift::JitTier::Optimized,
            coralc_codegen_cranelift::JitOptions::default(),
        ),
        JitTierChoice::Auto => (
            coralc_codegen_cranelift::JitTier::Baseline,
            coralc_codegen_cranelift::JitOptions {
                indirect_calls: true,
                profile: true,
            },
        ),
    };
    let cache_dir = effective_jit_cache_dir(cli);
    let cache = cache_dir.as_ref().map(|dir| {
        let config = config_tags(cli).iter().collect::<Vec<_>>().join(",");
        (
            dir,
            jit_cache::key(
                cache_input,
                &host.triple,
                tier,
                &config,
                interface_digest(&mono),
                dependency_digest(&mono),
            ),
        )
    });
    // `cli::validate` keeps the cache off the watch and auto tiers, so a
    // cached image is always an uninstrumented fixed-tier image.
    if let Some((dir, key)) = &cache
        && let Some(payload) = jit_cache::read(dir, key)
        && let Some(code) = run_cached_image(&registry, &payload)?
    {
        let _ = io::stdout().flush();
        let _ = io::stderr().flush();
        std::process::exit(code);
    }
    if options.profile {
        // Tier-0 calls link through trampoline aliases; reserve every entry
        // before compiling so the JIT can bind the imports (design §12.5).
        hosts.extend(reserve_trampolines(&registry, &mono)?);
    }
    let program = coralc_codegen_cranelift::compile_jit(&mono, &host, tier, &hosts, options)
        .context("compiling JIT code")?;
    if let Some((dir, key)) = &cache {
        store_cache_entry(dir, key, &mono, &host, tier);
    }
    let token = u64::try_from(program.entry()).unwrap_or(u64::MAX);
    let mut artifact = coralrt_jit::Artifact::new(token);
    for (symbol, address) in program.symbols() {
        artifact.insert(symbol.clone(), *address);
    }
    coralrt_jit::load(&registry, &artifact).context("loading the JIT program")?;
    let promoter = if options.profile {
        let threshold = cli
            .jit_hot_threshold
            .unwrap_or(coralrt_profile::DEFAULT_HOT_THRESHOLD);
        coralrt_jit::register_profile_symbols(program.profile_symbols());
        coralrt_jit::profile_hub().set_hot_threshold(threshold);
        Some(Promoter::start(PromotionSpec {
            mono: Arc::clone(&mono),
            target: host.clone(),
            hosts,
            registry: Arc::clone(&registry),
            profile_symbols: program.profile_symbols().to_vec(),
        }))
    } else {
        None
    };
    let keeper = SessionKeeper {
        token,
        _program: program,
    };
    let code =
        coralrt_jit::run(&registry, &artifact, &keeper).context("running the JIT program")?;
    if let Some(mut promoter) = promoter {
        promoter.finish();
    }
    let _ = io::stdout().flush();
    let _ = io::stderr().flush();
    std::process::exit(code)
}

/// Runs a persisted object image: relocate, load and execute it, or `None`
/// when the entry fails to load and the caller must recompile (§12.7).
fn run_cached_image(registry: &coralrt_jit::Registry, payload: &[u8]) -> Result<Option<i32>> {
    let hosts = coralrt_jit::host_symbols();
    let image =
        match coralrt_jit::load_object(payload, coralc_codegen::symbols::ENTRY_SYMBOL, |name| {
            hosts
                .iter()
                .find(|(symbol, _)| *symbol == name)
                .map(|(_, address)| *address)
        }) {
            Ok(image) => image,
            Err(error) => {
                tracing::debug!(%error, "the JIT cache entry failed to load; recompiling");
                return Ok(None);
            }
        };
    let mut artifact = coralrt_jit::Artifact::new(image.token());
    for (symbol, address) in image.symbols() {
        artifact.insert(symbol.clone(), *address);
    }
    if let Err(error) = coralrt_jit::load(registry, &artifact) {
        tracing::debug!(%error, "the JIT cache entry failed to load; recompiling");
        return Ok(None);
    }
    tracing::debug!(
        bytes = image.mapping_len(),
        symbols = image.symbols().len(),
        "loaded the program from the JIT cache"
    );
    Ok(Some(
        coralrt_jit::run(registry, &artifact, &image).context("running the JIT program")?,
    ))
}

/// Compiles and stores the cacheable object of a fixed-tier session.
///
/// Cache failures only lose the next run's speedup; the program runs on the
/// in-process image either way.
fn store_cache_entry(
    dir: &Path,
    key: &coralrt_jit::CacheKey,
    mono: &coralc_mono::MonoOutput,
    host: &Target,
    tier: coralc_codegen_cranelift::JitTier,
) {
    match coralc_codegen_cranelift::compile_object_jit(mono, host, tier) {
        Ok(image) => match jit_cache::write(dir, key, &image.bytes) {
            Ok(()) => {
                jit_cache::prune(dir);
                tracing::debug!(
                    path = %jit_cache::entry_path(dir, key).display(),
                    "wrote the JIT cache entry"
                );
            }
            Err(error) => tracing::debug!(%error, "writing the JIT cache entry failed"),
        },
        Err(error) => tracing::debug!(%error, "the cacheable object could not be compiled"),
    }
}

/// Keeps the JIT code region alive while the program runs.
struct SessionKeeper {
    token: u64,
    _program: coralc_codegen_cranelift::JitProgram,
}

impl coralrt_jit::CodeKeeper for SessionKeeper {
    fn code_token(&self) -> u64 {
        self.token
    }
}

/// Inputs of a tier promotion: everything the monitor thread needs to compile
/// the JIT-1 image and swap the live trampolines.
struct PromotionSpec {
    mono: Arc<coralc_mono::MonoOutput>,
    target: Target,
    hosts: Vec<coralc_codegen_cranelift::HostSymbol<'static>>,
    registry: Arc<coralrt_jit::Registry>,
    profile_symbols: Vec<String>,
}

/// Promotes a running instrumented JIT-0 program to JIT-1 (design §12.8).
///
/// The monitor thread watches [`coralrt_jit::profile_hub`] for hot functions,
/// compiles one whole-program JIT-1 image off the hot path, rebinds every
/// trampoline through [`coralrt_jit::Registry::bind`] — stable entries mean
/// already-linked calls are redirected atomically — and keeps the image alive
/// until the program finishes. Promotion runs at most once per session; a
/// failed compilation leaves JIT-0 in place.
struct Promoter {
    stop: Arc<AtomicBool>,
    monitor: Option<std::thread::JoinHandle<()>>,
}

impl Promoter {
    fn start(spec: PromotionSpec) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let watching = Arc::clone(&stop);
        let monitor = std::thread::spawn(move || {
            let hub = coralrt_jit::profile_hub();
            let mut promoted: Option<coralc_codegen_cranelift::JitProgram> = None;
            while !watching.load(Ordering::Acquire) {
                if hub.hot_candidates().is_empty() {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                match coralc_codegen_cranelift::compile_jit(
                    &spec.mono,
                    &spec.target,
                    coralc_codegen_cranelift::JitTier::Optimized,
                    &spec.hosts,
                    coralc_codegen_cranelift::JitOptions::default(),
                ) {
                    Ok(image) => {
                        let mut rebound = 0usize;
                        for (symbol, address) in image.symbols() {
                            match spec.registry.bind(symbol, *address) {
                                Ok(_) => rebound += 1,
                                Err(error) => {
                                    tracing::debug!(symbol, %error, "tier promotion rebind failed");
                                }
                            }
                        }
                        for name in &spec.profile_symbols {
                            let _ = hub.mark_optimized(name);
                        }
                        tracing::debug!(
                            functions = rebound,
                            "promoted the program from JIT-0 to JIT-1"
                        );
                        promoted = Some(image);
                        break;
                    }
                    Err(error) => {
                        tracing::debug!(%error, "tier promotion failed; staying on JIT-0");
                        break;
                    }
                }
            }
            // The rebound trampolines point into the promoted image; hold it
            // until the session ends, then release it with `drop`.
            while !watching.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(1));
            }
            drop(promoted);
        });
        Self {
            stop,
            monitor: Some(monitor),
        }
    }

    fn finish(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(monitor) = self.monitor.take() {
            let _ = monitor.join();
        }
    }
}

impl Drop for Promoter {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Runs a hot-reload session: the program starts on a trampoline-routed image
/// and a watcher thread recompiles and commits new versions when the source
/// file changes (compiler design §12.6).
///
/// Accepted versions swap every export through the [`coralrt_jit::HotReloader`],
/// so calls already linked against the stable trampoline entries reach the new
/// code; superseded images are kept alive for the whole session. A version
/// with diagnostics, a compile failure, a changed layout or a narrowed export
/// set is rejected and the committed version keeps serving — the rollback
/// requirement of §12.6.
fn run_watch_session(
    cli: &Cli,
    mono: coralc_mono::MonoOutput,
    source_bytes: &[u8],
    scope: &HotScope,
    host: Target,
    locale: &str,
) -> Result<u8> {
    let reloader = Arc::new(coralrt_jit::HotReloader::new(coralrt_jit::Registry::new()));
    let tier = match cli.jit_tier {
        JitTierChoice::Jit1 => coralc_codegen_cranelift::JitTier::Optimized,
        JitTierChoice::Jit0 | JitTierChoice::Auto => coralc_codegen_cranelift::JitTier::Baseline,
    };
    let hosts = provision_trampolines(reloader.registry(), &mono)?;
    let options = coralc_codegen_cranelift::JitOptions {
        indirect_calls: true,
        profile: false,
    };
    let program = coralc_codegen_cranelift::compile_jit(&mono, &host, tier, &hosts, options)
        .context("compiling JIT code")?;
    let token = u64::try_from(program.entry()).unwrap_or(u64::MAX);
    let mut artifact = coralrt_jit::Artifact::new(token);
    for (symbol, address) in program.symbols() {
        artifact.insert(symbol.clone(), *address);
    }
    coralrt_jit::load(reloader.registry(), &artifact).context("loading the JIT program")?;
    reloader
        .commit(coralrt_jit::ModuleVersion {
            version: 1,
            layout_hash: interface_digest(&mono),
            dependency_hash: dependency_digest(&mono),
            exports: reload_exports(&mono, &program, scope),
        })
        .context("committing the initial program version")?;
    let watcher = Watcher::start(WatchSpec {
        cli: cli.clone(),
        locale: locale.to_owned(),
        version: 1,
        initial: source_bytes.to_vec(),
        tier,
        target: host,
        reloader: Arc::clone(&reloader),
        stop: Arc::new(AtomicBool::new(false)),
    });
    let keeper = WatchKeeper {
        token,
        _program: program,
    };
    let code = coralrt_jit::run(reloader.registry(), &artifact, &keeper)
        .context("running the JIT program")?;
    drop(watcher);
    let _ = io::stdout().flush();
    let _ = io::stderr().flush();
    std::process::exit(code)
}

/// Keeps the initial program's code alive while the session runs; images of
/// later reload versions live on the watcher thread.
struct WatchKeeper {
    token: u64,
    _program: coralc_codegen_cranelift::JitProgram,
}

impl coralrt_jit::CodeKeeper for WatchKeeper {
    fn code_token(&self) -> u64 {
        self.token
    }
}

/// Inputs of the background recompiler of a hot-reload session.
struct WatchSpec {
    cli: Cli,
    locale: String,
    /// Last committed version; the watcher commits strictly newer ones.
    version: u64,
    /// Source bytes the running image was compiled from. Snapshotting them
    /// before the watcher thread starts keeps a save that races the thread
    /// spawn observable.
    initial: Vec<u8>,
    tier: coralc_codegen_cranelift::JitTier,
    target: Target,
    reloader: Arc<coralrt_jit::HotReloader>,
    stop: Arc<AtomicBool>,
}

/// How often the watcher re-reads the source file.
const WATCH_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Outcome of one reload attempt.
enum ReloadOutcome {
    /// The new version is live.
    Committed(coralrt_jit::CommitOutcome),
    /// The attempt was refused; the committed version keeps serving.
    Rejected(String),
}

/// Background file watcher (§12.6).
///
/// The watcher polls the source file for byte changes. A changed file runs the
/// full front end; programs with diagnostics are rejected as-is, accepted
/// programs are compiled off the hot path, committed through the
/// [`coralrt_jit::HotReloader`] and kept alive for the session.
struct Watcher {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watcher {
    fn start(spec: WatchSpec) -> Self {
        let stop = Arc::clone(&spec.stop);
        let watching = Arc::clone(&stop);
        let thread = std::thread::spawn(move || watch_loop(spec, &watching));
        Self {
            stop,
            thread: Some(thread),
        }
    }

    fn finish(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.finish();
    }
}

fn watch_loop(mut spec: WatchSpec, stop: &AtomicBool) {
    let mut last = std::mem::take(&mut spec.initial);
    let mut version = spec.version;
    // Reloaded images must stay mapped while any trampoline targets them, so
    // the watcher keeps every committed version alive until the session ends.
    let mut images: Vec<coralc_codegen_cranelift::JitProgram> = Vec::new();
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(WATCH_POLL_INTERVAL);
        let Ok(bytes) = fs::read(&spec.cli.input) else {
            continue;
        };
        if bytes == last {
            continue;
        }
        last = bytes.clone();
        version += 1;
        match reload_once(&spec, version, &bytes, &mut images) {
            Ok(ReloadOutcome::Committed(outcome)) => {
                tracing::debug!(version, ?outcome, "committed hot reload version");
            }
            Ok(ReloadOutcome::Rejected(reason)) => {
                tracing::debug!(version, %reason, "hot reload rejected");
            }
            Err(error) => {
                tracing::debug!(version, %error, "hot reload rejected");
            }
        }
    }
}

/// Recompiles one changed source image and commits it as `version`.
fn reload_once(
    spec: &WatchSpec,
    version: u64,
    bytes: &[u8],
    images: &mut Vec<coralc_codegen_cranelift::JitProgram>,
) -> Result<ReloadOutcome> {
    let Some((mono, scope)) = reload_frontend(&spec.cli, &spec.locale, bytes)? else {
        return Ok(ReloadOutcome::Rejected(
            "the new program has diagnostics".to_owned(),
        ));
    };
    let hosts = provision_trampolines(spec.reloader.registry(), &mono)?;
    let image = coralc_codegen_cranelift::compile_jit(
        &mono,
        &spec.target,
        spec.tier,
        &hosts,
        coralc_codegen_cranelift::JitOptions {
            indirect_calls: true,
            profile: false,
        },
    )
    .context("compiling the reloaded program")?;
    let module = coralrt_jit::ModuleVersion {
        version,
        layout_hash: interface_digest(&mono),
        dependency_hash: dependency_digest(&mono),
        exports: reload_exports(&mono, &image, &scope),
    };
    match spec.reloader.commit(module) {
        Ok(outcome) => {
            images.push(image);
            Ok(ReloadOutcome::Committed(outcome))
        }
        Err(error) => Ok(ReloadOutcome::Rejected(error.to_string())),
    }
}

/// Host symbols of a trampoline-routed image: the runtime implementations
/// plus one reserved trampoline alias per instance.
fn provision_trampolines(
    registry: &coralrt_jit::Registry,
    mono: &coralc_mono::MonoOutput,
) -> Result<Vec<coralc_codegen_cranelift::HostSymbol<'static>>> {
    let mut hosts: Vec<coralc_codegen_cranelift::HostSymbol<'static>> = coralrt_jit::host_symbols()
        .into_iter()
        .map(|(name, address)| coralc_codegen_cranelift::HostSymbol { name, address })
        .collect();
    hosts.extend(reserve_trampolines(registry, mono)?);
    Ok(hosts)
}

/// Reserves one trampoline entry per mono instance and returns the alias
/// symbols that bind to them (design §12.5).
///
/// Alias names must outlive the JIT module (`JITBuilder::symbol` borrows
/// them), so they are leaked deliberately; the count is bounded by the
/// instance set of one compilation or reload attempt.
fn reserve_trampolines(
    registry: &coralrt_jit::Registry,
    mono: &coralc_mono::MonoOutput,
) -> Result<Vec<coralc_codegen_cranelift::HostSymbol<'static>>> {
    let mut entries = Vec::new();
    for instance in &mono.instances {
        let mangled = coralc_codegen_cranelift::mangle(&instance.symbol);
        let entry = registry
            .reserve(&mangled)
            .with_context(|| format!("reserving the trampoline of `{mangled}`"))?;
        let alias = coralc_codegen_cranelift::trampoline_alias(&mangled);
        let alias: &'static str = Box::leak(alias.into_boxed_str());
        entries.push(coralc_codegen_cranelift::HostSymbol {
            name: alias,
            address: entry,
        });
    }
    Ok(entries)
}

/// Digest of the ABI surface a program image exposes: every instance symbol
/// with its parameter and return types.
///
/// A change here means an old caller could misinterpret the new code, so the
/// hot-reload controller rejects the commit (§12.6 layout compatibility).
fn interface_digest(mono: &coralc_mono::MonoOutput) -> u64 {
    let mut hasher = DefaultHasher::new();
    for instance in &mono.instances {
        instance.symbol.hash(&mut hasher);
        let body = &instance.body;
        for local in body.locals.iter().skip(1).take(body.arg_count) {
            format!("{:?}", local.ty).hash(&mut hasher);
        }
        if let Some(ret) = body.locals.first() {
            format!("{:?}", ret.ty).hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// Digest of the inlined/generic dependency set of a program (§12.6).
fn dependency_digest(mono: &coralc_mono::MonoOutput) -> u64 {
    let mut hasher = DefaultHasher::new();
    for instance in &mono.instances {
        instance.symbol.hash(&mut hasher);
    }
    hasher.finish()
}

/// Runs the complete front end on fresh bytes for a reload attempt.
///
/// Diagnostics go through the same renderer as a normal build; `None` means
/// the program was rejected before code generation and the committed version
/// keeps serving.
fn reload_frontend(
    cli: &Cli,
    locale: &str,
    bytes: &[u8],
) -> Result<Option<(coralc_mono::MonoOutput, HotScope)>> {
    let localizer = Localizer::builtin().context("loading built-in diagnostics")?;
    let mut events = EventSession::disabled();
    let mut sources = SourceMap::new();
    let Ok(file) = sources.add_bytes(cli.input.clone(), bytes) else {
        tracing::debug!("hot reload rejected: the source is not valid UTF-8");
        return Ok(None);
    };
    let lexed = {
        let Some(source) = sources.file(file) else {
            bail!("source file not registered");
        };
        let mut output = lex(source);
        let trees = build_token_trees(source, &output.tokens);
        output.diagnostics.extend(trees.diagnostics);
        output
    };
    let mut diagnostics = lexed.diagnostics;
    sort_diagnostics(&mut diagnostics);
    write_diagnostics(&diagnostics, cli.error_format, &sources, &localizer, locale)?;
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        return Ok(None);
    }
    let parsed = {
        let Some(source) = sources.file(file) else {
            bail!("source file not registered");
        };
        coralc_parser::parse(source, &lexed.tokens)
    };
    let mut diagnostics = parsed.diagnostics;
    sort_diagnostics(&mut diagnostics);
    write_diagnostics(&diagnostics, cli.error_format, &sources, &localizer, locale)?;
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        return Ok(None);
    }
    let Some(krate) = lower_frontend(
        &parsed.file,
        file,
        cli,
        &mut sources,
        &localizer,
        locale,
        &mut events,
    )?
    else {
        return Ok(None);
    };
    let Some(pipeline) = check_pipeline(&krate, cli, &sources, &localizer, locale, &mut events)?
    else {
        return Ok(None);
    };
    if run_tags(
        &krate,
        &pipeline.bodies,
        cli,
        &sources,
        &localizer,
        locale,
        &mut events,
    )?
    .is_none()
    {
        return Ok(None);
    }
    let scope = hot_reload_scope(&krate);
    Ok(
        run_mono(&pipeline, cli, &sources, &localizer, locale, &mut events)?
            .map(|mono| (mono, scope)),
    )
}

/// One object image tagged with the codegen unit it was compiled from
/// (`""` marks a whole-program build).
struct UnitImage {
    unit: String,
    image: coralc_codegen::ObjectImage,
}

/// Content hash of a codegen image set: every unit name and object byte
/// string, length-prefixed (this is the `codegen_unit` task output hash and
/// the `link` task input hash of the event stream).
fn images_digest(images: &[UnitImage]) -> u64 {
    let mut hasher = ContentHasher::new();
    for unit in images {
        hasher.write_framed(unit.unit.as_bytes());
        hasher.write_framed(&unit.image.bytes);
    }
    hasher.finish()
}

/// Generates the object images of a monomorphized program: one whole-program
/// image for a single backend, one image per codegen unit for `mixed`
/// (design §14.2).
///
/// Backend failures are reported as internal compiler errors: the front end
/// accepted the program, so no user-visible diagnostic code applies (design
/// constraint C11).
fn compile_images(cli: &Cli, mono: &coralc_mono::MonoOutput) -> Result<Vec<UnitImage>> {
    let host = coralc_codegen_cranelift::host_target().context("detecting the host target")?;
    let target = requested_target(cli, &host)?;
    match cli.backend {
        BackendChoice::Cranelift => {
            let mut backend = coralc_codegen_cranelift::CraneliftBackend::new(&target)
                .with_context(|| format!("no Cranelift instruction set for `{}`", target.triple))?;
            let image = backend.compile(mono, &target).context("generating code")?;
            Ok(vec![UnitImage {
                unit: String::new(),
                image,
            }])
        }
        BackendChoice::Llvm => Ok(vec![UnitImage {
            unit: String::new(),
            image: llvm_image(mono, &target)?,
        }]),
        BackendChoice::Mixed => mixed_images(cli, mono, &target),
    }
}

/// Compiles every codegen unit with the backend `--backend-map` selects.
///
/// Units are named by their defining module (`crate` for the root module),
/// nested modules include the whole `::` path. A map key matches a unit and
/// every module nested below it; the longest matching key wins, `default`
/// covers the rest, and unmapped units fall back to LLVM (the AOT default of
/// design §11.1).
fn mixed_images(
    cli: &Cli,
    mono: &coralc_mono::MonoOutput,
    target: &Target,
) -> Result<Vec<UnitImage>> {
    let map = cli::backend_map_pairs(cli);
    let mut images = Vec::with_capacity(mono.units.len());
    for unit in &mono.units {
        let image = match mapped_backend(&unit.name, &map) {
            "cranelift" => {
                let mut backend = coralc_codegen_cranelift::CraneliftBackend::new(target)
                    .with_context(|| {
                        format!("no Cranelift instruction set for `{}`", target.triple)
                    })?;
                backend
                    .compile_selected(mono, target, &unit.instances)
                    .with_context(|| format!("generating Cranelift code for `{}`", unit.name))?
            }
            _ => llvm_unit_image(mono, target, &unit.instances)
                .with_context(|| format!("generating LLVM code for `{}`", unit.name))?,
        };
        images.push(UnitImage {
            unit: unit.name.clone(),
            image,
        });
    }
    Ok(images)
}

/// Backend for one codegen unit: longest matching map key, then `default`,
/// then LLVM.
fn mapped_backend<'a>(unit: &str, map: &'a [(String, String)]) -> &'a str {
    let mut best: Option<(usize, &'a str)> = None;
    for (module, backend) in map {
        if module == "default" {
            continue;
        }
        let matches = unit == module
            || unit
                .strip_prefix(module.as_str())
                .is_some_and(|rest| rest.starts_with("::"));
        if matches && best.is_none_or(|(length, _)| module.len() > length) {
            best = Some((module.len(), backend));
        }
    }
    if let Some((_, backend)) = best {
        return backend;
    }
    map.iter()
        .find(|(module, _)| module == "default")
        .map_or("llvm", |(_, backend)| backend.as_str())
}

/// Compiles through the LLVM backend, when this build carries it.
#[cfg(feature = "llvm")]
fn llvm_image(
    mono: &coralc_mono::MonoOutput,
    target: &Target,
) -> Result<coralc_codegen::ObjectImage> {
    use coralc_codegen::Backend;
    let mut backend = coralc_codegen_llvm::LlvmBackend::new(target)
        .with_context(|| format!("no LLVM backend for `{}`", target.triple))?;
    backend
        .compile(mono, target)
        .context("generating LLVM code")
}

/// Reports the missing feature instead of silently falling back to Cranelift.
#[cfg(not(feature = "llvm"))]
fn llvm_image(
    _mono: &coralc_mono::MonoOutput,
    _target: &Target,
) -> Result<coralc_codegen::ObjectImage> {
    bail!(
        "this coralc was built without the LLVM backend; rebuild with `--features llvm` and LLVM 21.1 installed"
    )
}

/// Compiles one codegen unit through the LLVM backend, when this build
/// carries it.
#[cfg(feature = "llvm")]
fn llvm_unit_image(
    mono: &coralc_mono::MonoOutput,
    target: &Target,
    selection: &[usize],
) -> Result<coralc_codegen::ObjectImage> {
    let mut backend = coralc_codegen_llvm::LlvmBackend::new(target)
        .with_context(|| format!("no LLVM backend for `{}`", target.triple))?;
    backend
        .compile_selected(mono, target, selection)
        .context("generating LLVM code")
}

/// Reports the missing feature instead of silently falling back to Cranelift.
#[cfg(not(feature = "llvm"))]
fn llvm_unit_image(
    _mono: &coralc_mono::MonoOutput,
    _target: &Target,
    _selection: &[usize],
) -> Result<coralc_codegen::ObjectImage> {
    bail!(
        "this coralc was built without the LLVM backend; rebuild with `--features llvm` and LLVM 21.1 installed"
    )
}

/// Writes the object image to `--output`, or next to the input file.
fn write_object(cli: &Cli, image: &coralc_codegen::ObjectImage) -> Result<PathBuf> {
    let path = cli
        .output
        .clone()
        .unwrap_or_else(|| cli.input.with_extension(object_extension(&image.format)));
    write_bytes(&path, &image.bytes)?;
    Ok(path)
}

/// Writes the object images and links them into a host executable.
///
/// Each object takes the executable path plus its unit name (mixed builds) or
/// the executable path with the object extension (whole-program builds). A
/// hybrid build (`hybrid`, design §12.5) additionally links the `coralrt_jit`
/// static library, which provides `coral_jit_boot` and the embedded-image
/// loader. The objects are removed after a successful link and kept only when
/// linking fails, so a failed link leaves them behind for inspection.
fn write_executable(cli: &Cli, images: &[UnitImage], hybrid: bool) -> Result<PathBuf> {
    let executable = cli
        .output
        .clone()
        .unwrap_or_else(|| cli.input.with_extension(env::consts::EXE_EXTENSION));
    let mut objects = Vec::with_capacity(images.len() + cli.link_objects.len());
    for named in images {
        let object = object_path(&executable, &named.unit, &named.image.format);
        write_bytes(&object, &named.image.bytes)?;
        objects.push(object);
    }
    let mut libraries = vec![link::runtime_library()?];
    if hybrid {
        libraries.push(link::jit_runtime_library()?);
    }
    let linker = link::Linker::discover()?;
    let mut linked = objects.clone();
    linked.extend(cli.link_objects.iter().cloned());
    linker.link(
        &linked,
        &libraries,
        &executable,
        hybrid,
        &unit_tag(&cli.input, &objects),
    )?;
    for object in objects {
        if object != executable {
            let _ = fs::remove_file(&object);
        }
    }
    Ok(executable)
}

/// Names the linker temporaries after the unit being linked, so two sources
/// sharing an output path can never pick up each other's leftovers.
fn unit_tag(input: &Path, objects: &[PathBuf]) -> String {
    let stem: String = input
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
                character
            } else {
                '-'
            }
        })
        .collect();
    let mut hasher = ContentHasher::new();
    for object in objects {
        let name = object.to_string_lossy();
        hasher.write_framed(name.as_bytes());
    }
    format!("{stem}-{:08x}", (hasher.finish() >> 32) as u32)
}

/// Path of one unit's object next to the executable.
fn object_path(executable: &Path, unit: &str, format: &ObjectFormat) -> PathBuf {
    let extension = object_extension(format);
    if unit.is_empty() {
        return executable.with_extension(extension);
    }
    let sanitized: String = unit
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' {
                character
            } else {
                '-'
            }
        })
        .collect();
    let stem = executable
        .file_stem()
        .map_or_else(|| "coral".into(), |stem| stem.to_os_string());
    executable.with_file_name(format!(
        "{}.{sanitized}.{extension}",
        stem.to_string_lossy()
    ))
}

fn object_extension(format: &ObjectFormat) -> &'static str {
    match format {
        ObjectFormat::Coff => "obj",
        ObjectFormat::Elf | ObjectFormat::MachO => "o",
        ObjectFormat::Wasm => "wasm",
    }
}

fn write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

fn run_tags(
    krate: &hir::HirCrate,
    bodies: &[coralc_mir::Body],
    cli: &Cli,
    sources: &SourceMap,
    localizer: &Localizer,
    locale: &str,
    events: &mut EventSession,
) -> Result<Option<coralc_tags::TagOutput>> {
    events.start(Role::TagCheck)?;
    let output = coralc_tags::check(krate, bodies, sources);
    let mut diagnostics = output.diagnostics.clone();
    sort_diagnostics(&mut diagnostics);
    write_diagnostics(&diagnostics, cli.error_format, sources, localizer, locale)?;
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        events.fail(&diagnostics)?;
        return Ok(None);
    }
    events.finish()?;
    Ok(Some(output))
}

fn write_diagnostics(
    diagnostics: &[Diagnostic],
    format: ErrorFormat,
    sources: &SourceMap,
    localizer: &Localizer,
    locale: &str,
) -> Result<()> {
    match format {
        ErrorFormat::Human => {
            let stderr = io::stderr();
            let mut output = stderr.lock();
            for diagnostic in diagnostics {
                let rendered = render::render_human(sources, localizer, locale, diagnostic);
                output
                    .write_all(rendered.as_bytes())
                    .context("writing human diagnostics")?;
            }
            output.flush().context("flushing human diagnostics")
        }
        ErrorFormat::Json => {
            let stdout = io::stdout();
            let mut output = stdout.lock();
            for diagnostic in diagnostics {
                let line = diagnostic
                    .to_json_line()
                    .context("serializing JSON diagnostic")?;
                writeln!(output, "{line}").context("writing JSON diagnostics")?;
            }
            output.flush().context("flushing JSON diagnostics")
        }
    }
}

fn resolve_locale(localizer: &Localizer, requested: Option<&str>) -> String {
    let requested = requested
        .map(str::to_owned)
        .or_else(|| env::var("CORAL_LANG").ok())
        .or_else(|| env::var("LC_ALL").ok())
        .or_else(|| env::var("LANG").ok())
        .map(|tag| normalize_locale(&tag));
    localizer.select_locale(requested.as_deref()).to_owned()
}

fn normalize_locale(tag: &str) -> String {
    let base = tag.split(['.', '@']).next().unwrap_or(tag).trim();
    if base.is_empty() {
        return "en-US".to_owned();
    }
    let mut parts = base.split(['-', '_']);
    let language = parts.next().unwrap_or("en").to_ascii_lowercase();
    match parts.next() {
        Some(region) if !region.is_empty() => {
            format!("{language}-{}", region.to_ascii_uppercase())
        }
        _ => language,
    }
}

fn workflow_plan(cli: &Cli) -> Workflow {
    let mut params = BuildParams::default();
    if let Some(target) = &cli.target {
        params.targets.push(target.clone());
    }
    params.backend = match cli.backend {
        BackendChoice::Llvm => BackendPolicy::Llvm,
        BackendChoice::Cranelift => BackendPolicy::Cranelift,
        // The per-module map is not represented in workflow plans yet.
        BackendChoice::Mixed => BackendPolicy::Auto,
    };
    let mut workflow = Workflow::new(params);
    if cli.keep_going {
        workflow.policies.keep_going = true;
    }
    if let Some(max_parallel) = cli.max_parallel {
        workflow.policies.max_parallel = max_parallel;
    }
    let name = cli
        .input
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("source");
    let parse = TaskId::new(format!("parse_file:{name}"));
    let cfg_expand = TaskId::new(format!("cfg_expand:{name}"));
    let expand = TaskId::new(format!("expand_macros:{name}"));
    let lower = TaskId::new("lower_hir");
    let typeck = TaskId::new("typeck");
    let build_mir = TaskId::new("build_mir");
    let borrowck = TaskId::new("borrowck");
    let tag_check = TaskId::new("tag_check");
    let mono = TaskId::new("mono_instance");
    let codegen = TaskId::new("codegen_unit");
    let link = TaskId::new("link");
    let agnostic = TargetPattern::Agnostic;
    let target = match &cli.target {
        Some(target) => TargetPattern::Exact(target.clone()),
        None => TargetPattern::Agnostic,
    };
    workflow.tasks.push(stage_task(
        &parse,
        "parse_file",
        &[],
        &[("sources", PortKind::SourceSet)],
        &[
            ("ast", PortKind::Ast),
            ("diagnostics", PortKind::Diagnostics),
        ],
        &agnostic,
    ));
    workflow.tasks.push(stage_task(
        &cfg_expand,
        "cfg_expand",
        &[&parse],
        &[("ast", PortKind::Ast), ("cfg", PortKind::CfgSet)],
        &[
            ("ast", PortKind::Ast),
            ("diagnostics", PortKind::Diagnostics),
        ],
        &target,
    ));
    workflow.tasks.push(stage_task(
        &expand,
        "expand_macros",
        &[&cfg_expand],
        &[("ast", PortKind::Ast)],
        &[
            ("ast", PortKind::Ast),
            ("diagnostics", PortKind::Diagnostics),
        ],
        &agnostic,
    ));
    workflow.tasks.push(stage_task(
        &lower,
        "lower_hir",
        &[&expand],
        &[("ast", PortKind::Ast)],
        &[("hir", PortKind::Hir)],
        &agnostic,
    ));
    workflow.tasks.push(stage_task(
        &typeck,
        "typeck",
        &[&lower],
        &[("hir", PortKind::Hir)],
        &[
            ("hir", PortKind::Hir),
            ("diagnostics", PortKind::Diagnostics),
        ],
        &agnostic,
    ));
    workflow.tasks.push(stage_task(
        &build_mir,
        "build_mir",
        &[&typeck],
        &[("hir", PortKind::Hir)],
        &[
            ("mir", PortKind::Mir),
            ("diagnostics", PortKind::Diagnostics),
        ],
        &agnostic,
    ));
    workflow.tasks.push(stage_task(
        &borrowck,
        "borrowck",
        &[&build_mir],
        &[("mir", PortKind::Mir)],
        &[
            ("mir", PortKind::Mir),
            ("diagnostics", PortKind::Diagnostics),
        ],
        &agnostic,
    ));
    workflow.tasks.push(stage_task(
        &tag_check,
        "tag_check",
        &[&borrowck],
        &[("mir", PortKind::Mir)],
        &[
            ("mir", PortKind::Mir),
            ("diagnostics", PortKind::Diagnostics),
        ],
        &agnostic,
    ));
    workflow.tasks.push(stage_task(
        &mono,
        "mono_instance",
        &[&tag_check],
        &[("mir", PortKind::Mir)],
        &[("mono", PortKind::MonoMir)],
        &target,
    ));
    workflow.tasks.push(stage_task(
        &codegen,
        "codegen_unit",
        &[&mono],
        &[("mono", PortKind::MonoMir)],
        &[("object", PortKind::Object)],
        &target,
    ));
    workflow.tasks.push(stage_task(
        &link,
        "link",
        &[&codegen],
        &[("object", PortKind::Object)],
        &[("binary", PortKind::Binary)],
        &target,
    ));
    workflow
}

/// Builds one pipeline-stage task with content-addressed caching.
fn stage_task(
    id: &TaskId,
    action: &str,
    deps: &[&TaskId],
    inputs: &[(&str, PortKind)],
    outputs: &[(&str, PortKind)],
    target: &TargetPattern,
) -> Task {
    let mut task = Task::new(id.clone(), action);
    task.deps = deps.iter().map(|id| (*id).clone()).collect();
    for (name, kind) in inputs {
        task.inputs.push(Port::new(*name, *kind));
    }
    for (name, kind) in outputs {
        task.outputs.push(Port::new(*name, *kind));
    }
    task.target = target.clone();
    task.cache = CacheMode::ContentAddressed;
    task
}

#[cfg(test)]
mod tests {
    use super::mapped_backend;

    fn entries(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(module, backend)| ((*module).to_owned(), (*backend).to_owned()))
            .collect()
    }

    #[test]
    fn backend_map_uses_the_longest_module_prefix() {
        let map = entries(&[
            ("physics", "cranelift"),
            ("physics::rigid", "llvm"),
            ("default", "llvm"),
        ]);
        assert_eq!(mapped_backend("physics", &map), "cranelift");
        assert_eq!(mapped_backend("physics::vec3", &map), "cranelift");
        assert_eq!(mapped_backend("physics::rigid::body", &map), "llvm");
        assert_eq!(mapped_backend("crate", &map), "llvm");
        assert_eq!(
            mapped_backend("physicsx", &map),
            "llvm",
            "a prefix must end on a module boundary"
        );
    }

    #[test]
    fn backend_map_falls_back_to_llvm_without_a_default() {
        assert_eq!(mapped_backend("math", &[]), "llvm");
        assert_eq!(
            mapped_backend("math", &entries(&[("default", "cranelift")])),
            "cranelift"
        );
    }
}
