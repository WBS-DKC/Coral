//! Locates `coralc` and runs the build/execute steps.

use std::env;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::cache::{self, BuildCache, Restore};
use crate::deps::DepPackage;
use crate::fsutil;
use crate::manifest::{Backend, Resolved};

/// Outcome of a compiler invocation.
pub(crate) enum BuildOutcome {
    Success,
    Failed(u8),
}

/// Per-process staging path for one output.
///
/// Concurrent builds of the same target must not write the same file: a reader
/// would copy a half-linked executable and a rewrite would truncate a binary
/// another process is running. The file is renamed onto the requested output
/// once it is complete, and removed if the build never got that far.
struct Staged {
    path: PathBuf,
}

impl Staged {
    fn new(output: &Path) -> Self {
        let name = output
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("coral");
        Self {
            path: output.with_file_name(format!("{name}.{}.part", std::process::id())),
        }
    }

    /// Atomically moves the completed artifact onto `output`.
    fn publish(&self, output: &Path) -> Result<()> {
        if let Some(parent) = output.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("cannot create `{}`", parent.display()))?;
        }
        fs::rename(&self.path, output).with_context(|| {
            format!(
                "cannot move the built artifact onto `{}` (is it running elsewhere?)",
                output.display()
            )
        })?;
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// The `coralc` executable: `CORALC` override, a sibling of `coral`, then
/// `PATH`.
pub(crate) fn coralc_command() -> PathBuf {
    if let Some(path) = env::var_os("CORALC") {
        return PathBuf::from(path);
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let mut candidates = vec![dir.join(format!("coralc{}", env::consts::EXE_SUFFIX))];
        if let Some(up) = dir.parent() {
            candidates.push(up.join(format!("coralc{}", env::consts::EXE_SUFFIX)));
        }
        for candidate in candidates {
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from("coralc")
}

/// Compiles the addressed package into its executable, splicing every
/// resolved dependency in as a crate-level `--extern` module. With
/// `workflow` set, emits the Workflow plan as JSON instead of linking.
pub(crate) fn build(
    resolved: &Resolved,
    packages: &[DepPackage],
    workflow: bool,
) -> Result<BuildOutcome> {
    let coralc = coralc_command();
    let cache = BuildCache::new(&resolved.cache_dir());
    let staged = Staged::new(&resolved.output);
    let cache_key = if workflow {
        None
    } else {
        cache::key(&coralc, resolved, packages)?
    };
    if let Some(key) = &cache_key {
        match cache.restore(key, &staged.path) {
            Ok(Restore::Hit) => {
                cache_log(&format!("hit {key}"));
                staged.publish(&resolved.output)?;
                return Ok(BuildOutcome::Success);
            }
            Ok(Restore::Miss) => cache_log(&format!("miss {key}")),
            Ok(Restore::Poisoned) => {
                eprintln!(
                    "coral: warning: build cache entry {key} failed its integrity check \
                     and was removed (compiler design §16.8)"
                );
                cache_log(&format!("miss {key} (poisoned entry removed)"));
            }
            Err(error) => {
                eprintln!("coral: warning: {error:#}");
                cache_log(&format!("miss {key} (restore failed)"));
            }
        }
    }
    if !workflow && let Some(parent) = staged.path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create `{}`", parent.display()))?;
    }
    let mut command = Command::new(&coralc);
    command.arg(&resolved.entry);
    if workflow {
        command.arg("--emit=workflow");
        if resolved.backend == Backend::Mixed {
            // A plan cannot record a per-module backend map yet, and coralc
            // refuses `--backend=mixed` outside `--emit=exe`: emitting a
            // Cranelift-only plan would misreport the build instead.
            bail!(
                "`--emit-workflow` cannot plan `backend = \"mixed\"`; the Workflow plan has no \
                 per-module backend policy (design §14.2)"
            );
        }
        command.arg("--backend").arg(resolved.backend.as_str());
        if let Some(policy) = &resolved.workflow {
            if policy.keep_going {
                command.arg("--keep-going");
            }
            command
                .arg("--max-parallel")
                .arg(policy.max_parallel.to_string());
        }
    } else {
        command
            .arg("--emit=exe")
            .arg("--backend")
            .arg(resolved.backend.as_str())
            .arg("-o")
            .arg(&staged.path);
        for (module, backend) in &resolved.backend_map {
            command
                .arg("--backend-map")
                .arg(format!("{module}={backend}"));
        }
    }
    if let Some(target) = &resolved.target {
        command.arg("--target").arg(target);
    }
    if resolved.release {
        command.arg("--release");
    }
    for tag in &resolved.tags {
        command.arg("--tag").arg(tag);
    }
    if !resolved.jit {
        command.arg("--aot-only");
    }
    for package in packages {
        command
            .arg("--extern")
            .arg(format!("{}={}", package.module, package.lib.display()));
    }
    let status = command.status().with_context(|| {
        format!(
            "failed to spawn `{}`; build it with `cargo build -p coralc_driver` or set `CORALC`",
            coralc.display()
        )
    })?;
    if status.success() {
        if workflow {
            return Ok(BuildOutcome::Success);
        }
        if let Some(key) = &cache_key {
            match cache.store(key, &staged.path) {
                Ok(()) => cache_log(&format!("stored {key}")),
                Err(error) => eprintln!("coral: warning: {error:#}"),
            }
        }
        staged.publish(&resolved.output)?;
        Ok(BuildOutcome::Success)
    } else {
        match status.code() {
            Some(code) => Ok(BuildOutcome::Failed(
                u8::try_from(code).unwrap_or(super::EXIT_DIAGNOSTICS),
            )),
            None => bail!("`{}` terminated without an exit code", coralc.display()),
        }
    }
}

/// Renders the package API document to `out_dir/<name>/index.html`.
///
/// The driver runs with `--emit=doc`: doc comments and signatures only, no
/// code generation (design §14.4 “coraldoc extracts doc comments and
/// signatures; it does not execute code”). The dependency crates are spliced
/// in exactly as `build` does them, otherwise every `dep::item` path in the
/// documented sources fails name resolution before any doc comment is read.
pub(crate) fn doc(
    resolved: &Resolved,
    packages: &[DepPackage],
    name: &str,
    out_dir: &Path,
) -> Result<u8> {
    let coralc = coralc_command();
    let mut command = Command::new(&coralc);
    command
        .arg(&resolved.entry)
        .arg("--emit=doc")
        .arg("--doc-title")
        .arg(name);
    if resolved.release {
        command.arg("--release");
    }
    for tag in &resolved.tags {
        command.arg("--tag").arg(tag);
    }
    for package in packages {
        command
            .arg("--extern")
            .arg(format!("{}={}", package.module, package.lib.display()));
    }
    let output = command.output().with_context(|| {
        format!(
            "failed to spawn `{}`; build it with `cargo build -p coralc_driver` or set `CORALC`",
            coralc.display()
        )
    })?;
    if !output.status.success() {
        io::stderr()
            .write_all(&output.stderr)
            .context("forwarding compiler diagnostics")?;
        return Ok(output
            .status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(super::EXIT_DIAGNOSTICS));
    }
    let target = out_dir.join(name).join("index.html");
    fsutil::write_atomic(&target, &output.stdout)
        .with_context(|| format!("cannot write `{}`", target.display()))?;
    println!("{}", target.display());
    Ok(super::EXIT_SUCCESS)
}

/// Runs a built program, forwarding its exit code.
pub(crate) fn execute(exe: &Path, args: &[String]) -> Result<u8> {
    let status = Command::new(exe)
        .args(args)
        .status()
        .with_context(|| format!("failed to spawn `{}`", exe.display()))?;
    Ok(match status.code() {
        Some(code) => u8::try_from(code).unwrap_or(1),
        None => 1,
    })
}

/// Emits cache activity on stderr when `CORAL_LOG` is set.
fn cache_log(message: &str) {
    if env::var_os("CORAL_LOG").is_some() {
        eprintln!("coral: cache: {message}");
    }
}
