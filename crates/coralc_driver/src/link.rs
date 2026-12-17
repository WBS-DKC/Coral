//! Host linker discovery and invocation for `--emit=exe`.
//!
//! The compiler emits an object file and links it against the prebuilt
//! `coralrt_core` static library and the host C runtime (compiler design
//! §11.8). Windows hosts use the MSVC `link.exe`; Unix hosts drive `cc`,
//! which supplies the C runtime and the platform linker. Missing linkers are
//! reported as errors instead of guesses.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};

/// Overrides linker discovery with an explicit `link.exe` (Windows) or C
/// compiler driver (other hosts).
pub(crate) const LINKER_ENV: &str = "CORAL_LINKER";
/// Overrides the location of the prebuilt runtime library.
const RUNTIME_ENV: &str = "CORAL_RT_PATH";
/// Visual Studio installer query tool.
const VSWHERE: &str = "C:/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe";
/// Windows SDK library root.
const WINDOWS_KITS: &str = "C:/Program Files (x86)/Windows Kits/10/Lib";
/// C runtime libraries a Coral executable needs beyond the object file.
const SYSTEM_LIBRARIES: [&str; 3] = ["kernel32.lib", "msvcrt.lib", "oldnames.lib"];
/// Overrides the location of the prebuilt JIT runtime static library.
const JIT_RUNTIME_ENV: &str = "CORAL_RT_JIT_PATH";
/// Additional MSVC system libraries pulled in by the Rust standard library
/// linked into `coralrt_jit`'s staticlib (hybrid executables only).
const JIT_SYSTEM_LIBRARIES: [&str; 6] = [
    "advapi32.lib",
    "bcrypt.lib",
    "kernel32.lib",
    "ntdll.lib",
    "userenv.lib",
    "ws2_32.lib",
];
/// Additional Unix libraries needed by the Rust standard library inside the
/// JIT runtime staticlib (hybrid executables only).
const JIT_CC_LIBRARIES: [&str; 3] = ["-ldl", "-lpthread", "-lm"];
/// Lang-item shims defined by both `coralrt_core` and the std inside
/// `coralrt_jit`; the leading `*` covers the mangled panic entry, whose crate
/// hash changes from build to build.
#[cfg(target_os = "macos")]
const PRIVATE_LANG_ITEMS: &str = "*rust_begin_unwind\n_rust_eh_personality\n";
/// File name of the prebuilt AOT runtime static library.
#[cfg(target_os = "macos")]
const CORE_LIBRARY: &str = "libcoralrt_core.a";

/// Prelink temporaries created next to the executable, removed when dropped
/// so neither a failing nor an aborted link leaves them behind.
#[cfg(target_os = "macos")]
struct PrelinkTemp {
    list: PathBuf,
    object: Option<PathBuf>,
}

#[cfg(target_os = "macos")]
impl Drop for PrelinkTemp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.list);
        if let Some(object) = &self.object {
            let _ = fs::remove_file(object);
        }
    }
}

/// How the discovered program is invoked.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Driver {
    /// MSVC `link.exe`: option slashes, an explicit entry point, `.lib`
    /// inputs.
    Msvc,
    /// A C compiler driver (`cc`): links the C runtime and translates its
    /// own flags to the platform linker.
    Cc,
}

/// A discovered host linker.
pub(crate) struct Linker {
    program: PathBuf,
    driver: Driver,
    library_paths: Vec<PathBuf>,
}

impl Linker {
    /// Discovers the linker of the host toolchain.
    ///
    /// # Errors
    ///
    /// Fails when the host has no C toolchain; setting `CORAL_LINKER`
    /// bypasses discovery.
    pub(crate) fn discover() -> Result<Self> {
        let driver = if cfg!(windows) {
            Driver::Msvc
        } else {
            Driver::Cc
        };
        if let Some(program) = env::var_os(LINKER_ENV) {
            let library_paths = env::var_os("LIB").map_or_else(Vec::new, |value| {
                env::split_paths(&value)
                    .filter(|path| path.is_dir())
                    .collect()
            });
            return Ok(Self {
                program: PathBuf::from(program),
                driver,
                library_paths,
            });
        }
        if driver == Driver::Cc {
            let program = CcDriver::discover()?;
            return Ok(Self {
                program,
                driver,
                library_paths: Vec::new(),
            });
        }
        let installation = visual_studio_installation()?;
        let toolset = newest_subdirectory(&installation.join("VC/Tools/MSVC"))
            .context("no MSVC toolset in the Visual Studio installation")?;
        let program = toolset.join("bin/Hostx64/x64/link.exe");
        if !program.is_file() {
            bail!(
                "the MSVC toolset at {} has no x64 linker; set {LINKER_ENV} to override",
                toolset.display()
            );
        }
        let mut library_paths = vec![toolset.join("lib/x64")];
        if let Ok(kit) = newest_subdirectory(Path::new(WINDOWS_KITS)) {
            library_paths.push(kit.join("ucrt/x64"));
            library_paths.push(kit.join("um/x64"));
        }
        Ok(Self {
            program,
            driver,
            library_paths,
        })
    }

    /// Prelinks `coralrt_core` with its lang-item shims made private.
    ///
    /// Apple's linker rejects the shims that `coralrt_core` and the std inside
    /// `coralrt_jit` both define, and no longer honours `-multiply_defined
    /// suppress`. A relocatable prelink keeps the AOT side's own panic
    /// boundary as a local symbol, so std's copy serves the JIT side.
    ///
    /// # Errors
    ///
    /// Fails when the symbol list cannot be written or the prelink reports a
    /// non-zero exit status. The returned guard deletes both temporaries,
    /// including on these error paths.
    #[cfg(target_os = "macos")]
    fn private_lang_items(
        &self,
        libraries: &[PathBuf],
        output: &Path,
        hybrid: bool,
        temp_tag: &str,
    ) -> Result<(Vec<PathBuf>, Option<PrelinkTemp>)> {
        if !hybrid {
            return Ok((libraries.to_vec(), None));
        }
        let Some(index) = libraries
            .iter()
            .position(|library| library.file_name().is_some_and(|name| name == CORE_LIBRARY))
        else {
            return Ok((libraries.to_vec(), None));
        };
        let mut temp = PrelinkTemp {
            list: output.with_extension(format!("{temp_tag}.lang-items")),
            object: None,
        };
        fs::write(&temp.list, PRIVATE_LANG_ITEMS)
            .with_context(|| format!("cannot write `{}`", temp.list.display()))?;
        let object = output.with_extension(format!("{temp_tag}.coralrt_core.o"));
        temp.object = Some(object.clone());
        let result = Command::new(&self.program)
            .arg("-nostdlib")
            .arg("-Wl,-r")
            .arg("-o")
            .arg(&object)
            .arg(format!("-Wl,-force_load,{}", libraries[index].display()))
            .arg(format!(
                "-Wl,-unexported_symbols_list,{}",
                temp.list.display()
            ))
            .output()
            .context("starting the `coralrt_core` prelink")?;
        if !result.status.success() {
            bail!(
                "the `coralrt_core` prelink failed with {}:\n{}\n{}",
                result.status,
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
        }
        let mut libraries = libraries.to_vec();
        libraries[index] = object;
        Ok((libraries, Some(temp)))
    }

    /// Links objects and libraries into an executable.
    ///
    /// `hybrid` marks executables that embed the JIT runtime (`coralrt_jit`);
    /// its staticlib embeds the Rust standard library, so the link needs the
    /// platform system libraries that library depends on. `temp_tag` names the
    /// linker temporaries after the unit being linked.
    ///
    /// # Errors
    ///
    /// Fails when the linker cannot be started or reports a non-zero exit
    /// status; the linker output is included in the error.
    pub(crate) fn link(
        &self,
        objects: &[PathBuf],
        libraries: &[PathBuf],
        output: &Path,
        hybrid: bool,
        temp_tag: &str,
    ) -> Result<()> {
        #[cfg(not(target_os = "macos"))]
        let _ = temp_tag;
        let mut command = Command::new(&self.program);
        // The prelink guard is held for the whole link: its object is a linker
        // input and must outlive the command below.
        #[cfg(target_os = "macos")]
        let (prelinked, _temp) = self.private_lang_items(libraries, output, hybrid, temp_tag)?;
        #[cfg(target_os = "macos")]
        let libraries: &[PathBuf] = &prelinked;
        match self.driver {
            Driver::Msvc => {
                if !self.library_paths.is_empty() {
                    command.env(
                        "LIB",
                        env::join_paths(&self.library_paths).context("library paths")?,
                    );
                }
                command.arg("/NOLOGO");
                command.arg("/ENTRY:mainCRTStartup");
                // Reproducible builds (design §14.5): hash-based timestamps
                // instead of the clock, so identical inputs link byte-identical
                // executables.
                command.arg("/Brepro");
                command.arg(format!("/OUT:{}", output.display()));
                command.args(objects);
                command.args(libraries);
                command.args(SYSTEM_LIBRARIES);
                if hybrid {
                    // Both runtimes are Rust static libraries; the compiler
                    // emits fixed-symbol lang-item shims (`rust_begin_unwind`)
                    // in each. `coralrt_core` is linked first, so its panic
                    // boundary is the one that wins; the std copy inside
                    // `coralrt_jit` stays unreferenced.
                    command.arg("/FORCE:MULTIPLE");
                    command.args(JIT_SYSTEM_LIBRARIES);
                }
            }
            Driver::Cc => {
                command.arg("-o").arg(output);
                command.args(objects);
                command.args(libraries);
                if hybrid {
                    // Same duplicate-shim situation as MSVC above; first
                    // definition (`coralrt_core`) wins. macOS resolves it by
                    // prelinking instead (see `private_lang_items`).
                    #[cfg(not(target_os = "macos"))]
                    command.arg("-Wl,--allow-multiple-definition");
                    command.args(JIT_CC_LIBRARIES);
                }
            }
        }
        let result = command.output().context("starting the host linker")?;
        if !result.status.success() {
            bail!(
                "the host linker failed with {}:\n{}\n{}",
                result.status,
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
        }
        Ok(())
    }
}

/// Finds the C compiler driver used as the Unix linker front end.
struct CcDriver;

impl CcDriver {
    fn discover() -> Result<PathBuf> {
        if let Some(program) = env::var_os("CC") {
            let program = PathBuf::from(program);
            if program.is_file() || which(&program).is_some() {
                return Ok(which(&program).unwrap_or(program));
            }
        }
        for candidate in ["cc", "gcc", "clang"] {
            let path = PathBuf::from(candidate);
            if let Some(found) = which(&path) {
                return Ok(found);
            }
        }
        bail!(
            "no C compiler driver (`cc`, `gcc` or `clang`) was found; set {LINKER_ENV} to override"
        );
    }
}

/// Resolves a bare program name through `PATH`.
fn which(program: &Path) -> Option<PathBuf> {
    if program.components().count() > 1 {
        return program.is_file().then(|| program.to_path_buf());
    }
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .map(|directory| directory.join(program))
        .find(|candidate| candidate.is_file())
}

/// Resolves a library-location override: a directory is joined with `name`,
/// a file is used as is.
fn env_override(variable: &str, name: &str) -> Option<Result<PathBuf>> {
    let location = env::var_os(variable)?;
    let path = PathBuf::from(location);
    let candidate = if path.is_dir() { path.join(name) } else { path };
    if !candidate.is_file() {
        return Some(Err(anyhow!("{} does not exist", candidate.display())));
    }
    Some(Ok(candidate))
}

/// Locates the prebuilt `coralrt_core` static library.
///
/// The runtime is a standalone `#![no_std]` package outside the compiler
/// workspace because a freestanding static library must be built with
/// `panic = "abort"`.
///
/// # Errors
///
/// Fails when no candidate exists; the message names the build command.
pub(crate) fn runtime_library() -> Result<PathBuf> {
    let name = runtime_library_name();
    if let Some(candidate) = env_override(RUNTIME_ENV, name) {
        return candidate;
    }
    let runtime_target =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/coralrt_core/target");
    let mut candidates = vec![
        runtime_target.join("debug").join(name),
        runtime_target.join("release").join(name),
    ];
    if let Ok(executable) = env::current_exe()
        && let Some(directory) = executable.parent()
    {
        candidates.push(directory.join(name));
    }
    candidates
        .into_iter()
        .find(|candidate| candidate.is_file())
        .with_context(|| {
            format!(
                "the runtime library {name} was not found; build it with \
                 `cargo build --manifest-path runtime/coralrt_core/Cargo.toml`"
            )
        })
}

fn runtime_library_name() -> &'static str {
    if cfg!(windows) {
        "coralrt_core.lib"
    } else {
        "libcoralrt_core.a"
    }
}

/// Locates the prebuilt `coralrt_jit` static library (hybrid executables,
/// compiler design §12.5).
///
/// Unlike the `no_std` core runtime, the JIT runtime is a workspace member and
/// a regular `cargo build` of the workspace produces its `staticlib` variant
/// in the shared target directory. The executable's own directory is also
/// searched so an installed toolchain can ship both libraries side by side.
///
/// # Errors
///
/// Fails when no candidate exists; the message names the build command.
pub(crate) fn jit_runtime_library() -> Result<PathBuf> {
    let name = jit_runtime_library_name();
    if let Some(candidate) = env_override(JIT_RUNTIME_ENV, name) {
        return candidate;
    }
    let workspace_target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let mut candidates = vec![
        workspace_target.join("debug").join(name),
        workspace_target.join("release").join(name),
    ];
    if let Ok(executable) = env::current_exe()
        && let Some(directory) = executable.parent()
    {
        candidates.push(directory.join(name));
    }
    candidates
        .into_iter()
        .find(|candidate| candidate.is_file())
        .with_context(|| {
            format!(
                "the JIT runtime library {name} was not found; build it with \
                 `cargo build -p coralrt_jit`"
            )
        })
}

fn jit_runtime_library_name() -> &'static str {
    if cfg!(windows) {
        "coralrt_jit.lib"
    } else {
        "libcoralrt_jit.a"
    }
}

fn visual_studio_installation() -> Result<PathBuf> {
    let vswhere = Path::new(VSWHERE);
    if !vswhere.is_file() {
        bail!("`vswhere.exe` was not found; set {LINKER_ENV} to a linker path");
    }
    let output = Command::new(vswhere)
        .args([
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ])
        .output()
        .context("running vswhere.exe")?;
    if !output.status.success() {
        bail!(
            "vswhere.exe failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if path.is_empty() {
        bail!("no Visual Studio installation provides the C++ toolset");
    }
    Ok(PathBuf::from(path))
}

/// Returns the highest-numbered subdirectory, used to pick a toolset or SDK.
fn newest_subdirectory(root: &Path) -> Result<PathBuf> {
    let entries = fs::read_dir(root).with_context(|| format!("reading {}", root.display()))?;
    let mut directories: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect();
    directories.sort_by_key(|path| version_key(path));
    directories
        .pop()
        .with_context(|| format!("{} has no version directory", root.display()))
}

/// Numeric components of a directory name, so `14.51.1` sorts after `14.9.2`.
fn version_key(path: &Path) -> Vec<u64> {
    path.file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default()
        .split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect()
}
