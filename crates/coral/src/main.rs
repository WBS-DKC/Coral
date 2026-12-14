//! `coral` build tool: manifest-driven orchestration of `coralc`.

mod audit;
mod cache;
mod deps;
mod doctor;
mod fmt;
mod lsp;
mod manifest;
mod pipeline;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Parser, Subcommand};

use manifest::{Backend, Manifest, Overrides};
use pipeline::BuildOutcome;

const EXIT_SUCCESS: u8 = 0;
const EXIT_DIAGNOSTICS: u8 = 1;
const EXIT_USAGE: u8 = 2;

/// Parsed command line.
#[derive(Debug, Parser)]
#[command(
    name = "coral",
    version,
    about = "Coral build tool",
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Build the package into an executable.
    Build(BuildArgs),
    /// Build the package and run the executable.
    Run(RunArgs),
    /// Generate an HTML API document from doc comments.
    Doc(DocArgs),
    /// Serve the language protocol on stdin/stdout.
    Lsp,
    /// Format package sources canonically.
    Fmt(FmtArgs),
    /// Check the toolchain, host target and locale packs.
    Doctor,
    /// Report dependencies, macros, tag declarations and metadata integrity
    /// without building (supply-chain audit).
    Audit(AuditArgs),
}

/// Options accepted by `build` (and inherited by `run`).
#[derive(Debug, clap::Args)]
struct BuildArgs {
    /// Build profile (`dev` or `release` unless the manifest declares more).
    #[arg(long, default_value = "dev")]
    profile: String,
    /// Target triple; defaults to the manifest's first target, then the host.
    #[arg(long, value_name = "TRIPLE")]
    target: Option<String>,
    /// Code generator override.
    #[arg(long, value_enum)]
    backend: Option<BackendArg>,
    /// Keep the product JIT-free (equivalent to `[build] jit = false`).
    #[arg(long)]
    aot_only: bool,
    /// Enable a custom configuration tag (repeatable); passed to
    /// `coralc --tag`.
    #[arg(long = "tag", value_name = "TAG")]
    tags: Vec<String>,
    /// Require `Coral.lock` to match the resolved dependency graph; refuse
    /// to rewrite it.
    #[arg(long)]
    locked: bool,
    /// Resolve dependencies without network access.
    #[arg(long)]
    offline: bool,
    /// Emit the Workflow plan as JSON instead of building an executable
    /// (`--emit-workflow` is short for `--emit-workflow=json`).
    #[arg(
        long = "emit-workflow",
        value_name = "FORMAT",
        num_args = 0..=1,
        default_missing_value = "json"
    )]
    emit_workflow: Option<String>,
    /// Path to `Coral.toml` (defaults to `./Coral.toml`).
    #[arg(long, value_name = "PATH")]
    manifest_path: Option<PathBuf>,
    /// Write the executable to this path instead of `.coral/build/`.
    #[arg(short, long, value_name = "PATH")]
    output: Option<PathBuf>,
}

/// Backend name as typed on the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum BackendArg {
    Cranelift,
    Llvm,
    Mixed,
}

impl From<BackendArg> for Backend {
    fn from(value: BackendArg) -> Backend {
        match value {
            BackendArg::Cranelift => Backend::Cranelift,
            BackendArg::Llvm => Backend::Llvm,
            BackendArg::Mixed => Backend::Mixed,
        }
    }
}

#[derive(Debug, clap::Args)]
struct RunArgs {
    #[command(flatten)]
    build: BuildArgs,
    /// Arguments forwarded to the built program.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<String>,
}

#[derive(Debug, clap::Args)]
struct DocArgs {
    /// Write the document under this directory (defaults to `.coral/doc`).
    #[arg(long, value_name = "DIR")]
    output: Option<PathBuf>,
    /// Path to `Coral.toml` (defaults to `./Coral.toml`).
    #[arg(long, value_name = "PATH")]
    manifest_path: Option<PathBuf>,
}

#[derive(Debug, clap::Args)]
struct FmtArgs {
    /// Report files that would change instead of writing them.
    #[arg(long)]
    check: bool,
    /// Files or directories to format; defaults to the package's `src/`.
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,
    /// Path to `Coral.toml` (defaults to `./Coral.toml`); only used when no
    /// paths are given.
    #[arg(long, value_name = "PATH")]
    manifest_path: Option<PathBuf>,
}

#[derive(Debug, clap::Args)]
struct AuditArgs {
    /// Build profile to audit (`dev` or `release` unless the manifest
    /// declares more).
    #[arg(long, default_value = "dev")]
    profile: String,
    /// Target triple; defaults to the manifest's first target, then the host.
    #[arg(long, value_name = "TRIPLE")]
    target: Option<String>,
    /// Enable a custom configuration tag (repeatable).
    #[arg(long = "tag", value_name = "TAG")]
    tags: Vec<String>,
    /// Path to `Coral.toml` (defaults to `./Coral.toml`).
    #[arg(long, value_name = "PATH")]
    manifest_path: Option<PathBuf>,
}

fn main() -> ExitCode {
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
    match run(cli) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("coral: {error:#}");
            ExitCode::from(EXIT_USAGE)
        }
    }
}

fn run(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::Doctor => doctor::run(),
        Command::Doc(args) => run_doc(args),
        Command::Lsp => lsp::run(),
        Command::Fmt(args) => run_fmt(args),
        Command::Build(args) => run_build(args, Vec::new(), false),
        Command::Run(args) => run_build(args.build, args.args, true),
        Command::Audit(args) => {
            let manifest_path = args
                .manifest_path
                .unwrap_or_else(|| PathBuf::from("Coral.toml"));
            audit::run(
                &manifest_path,
                &args.profile,
                args.target.as_deref(),
                &args.tags,
            )
        }
    }
}

fn run_doc(args: DocArgs) -> Result<u8> {
    let manifest_path = args
        .manifest_path
        .unwrap_or_else(|| PathBuf::from("Coral.toml"));
    let manifest = Manifest::load(&manifest_path)?;
    let root = match manifest_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let overrides = Overrides {
        profile: "dev",
        target: None,
        backend: None,
        aot_only: false,
        output: None,
        tags: &[],
        locked: false,
        offline: false,
    };
    let resolved = manifest.resolve(&root, &overrides)?;
    let name = manifest.package.name.trim().to_owned();
    if name.is_empty() || name.contains(['/', '\\']) || matches!(name.as_str(), "." | "..") {
        anyhow::bail!("`package.name` `{name}` cannot name a document directory");
    }
    let out_dir = args
        .output
        .unwrap_or_else(|| root.join(".coral").join("doc"));
    pipeline::doc(&resolved, &name, &out_dir)
}

fn run_fmt(args: FmtArgs) -> Result<u8> {
    let paths = if args.paths.is_empty() {
        let manifest_path = args
            .manifest_path
            .unwrap_or_else(|| PathBuf::from("Coral.toml"));
        Manifest::load(&manifest_path)?;
        let root = match manifest_path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        };
        vec![root.join("src")]
    } else {
        args.paths
    };
    fmt::run(args.check, &paths)
}

fn run_build(args: BuildArgs, program_args: Vec<String>, execute: bool) -> Result<u8> {
    if let Some(format) = &args.emit_workflow {
        if format != "json" {
            anyhow::bail!("`--emit-workflow` only supports `json`, got `{format}`");
        }
        if execute {
            anyhow::bail!("`--emit-workflow` cannot be combined with `run`");
        }
        if args.output.is_some() {
            anyhow::bail!("`--output` cannot be combined with `--emit-workflow`");
        }
    }
    let workflow = args.emit_workflow.is_some();
    let manifest_path = args
        .manifest_path
        .clone()
        .unwrap_or_else(|| PathBuf::from("Coral.toml"));
    let manifest = Manifest::load(&manifest_path)?;
    let root = match manifest_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let overrides = Overrides {
        profile: &args.profile,
        target: args.target.as_deref(),
        backend: args.backend.map(Backend::from),
        aot_only: args.aot_only,
        output: args.output.as_deref(),
        tags: &args.tags,
        locked: args.locked,
        offline: args.offline,
    };
    let resolved = manifest.resolve(&root, &overrides)?;
    let packages = deps::plan(&root, &manifest, resolved.offline)?;
    deps::sync_lock(&root, &packages, resolved.locked)?;
    match pipeline::build(&resolved, &packages, workflow)? {
        BuildOutcome::Failed(code) => Ok(code),
        BuildOutcome::Success if execute => pipeline::execute(&resolved.output, &program_args),
        BuildOutcome::Success if workflow => Ok(EXIT_SUCCESS),
        BuildOutcome::Success => {
            if let Some(path) = resolved.output.to_str() {
                println!("{path}");
            }
            Ok(EXIT_SUCCESS)
        }
    }
}
