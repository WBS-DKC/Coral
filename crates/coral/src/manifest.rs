//! `Coral.toml` manifest model and profile resolution.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// Code generator selected by the manifest or the command line.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Backend {
    /// Cranelift AOT backend (the default).
    Cranelift,
    /// LLVM AOT backend; needs a `coralc` built with the `llvm` feature.
    Llvm,
    /// Per-module backend map; requires the build graph.
    Mixed,
}

impl Backend {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Backend::Cranelift => "cranelift",
            Backend::Llvm => "llvm",
            Backend::Mixed => "mixed",
        }
    }
}

/// The `[package]` table.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Package {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
}

/// The `[build]` table holding the baseline configuration.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BuildSection {
    #[serde(default)]
    pub(crate) backend: Option<Backend>,
    #[serde(default)]
    pub(crate) jit: Option<bool>,
    #[serde(default)]
    pub(crate) targets: Vec<String>,
}

/// One `[profile.<name>]` table; unset fields fall back to `[build]`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    #[serde(default)]
    pub(crate) backend: Option<Backend>,
    #[serde(default)]
    pub(crate) jit: Option<bool>,
    #[serde(default, rename = "opt-level")]
    pub(crate) opt_level: Option<u8>,
}

/// Parsed manifest root. Unknown top-level tables are tolerated so that
/// declared-but-not-yet-wired tables such as `[tags]` or `[workflow]` do not
/// reject an otherwise valid manifest.
#[derive(Debug, Deserialize)]
pub(crate) struct Manifest {
    pub(crate) package: Package,
    #[serde(default)]
    pub(crate) build: BuildSection,
    #[serde(default)]
    pub(crate) profile: BTreeMap<String, Profile>,
}

/// Command-line overrides applied on top of a manifest.
pub(crate) struct Overrides<'a> {
    pub(crate) profile: &'a str,
    pub(crate) target: Option<&'a str>,
    pub(crate) backend: Option<Backend>,
    pub(crate) aot_only: bool,
    pub(crate) output: Option<&'a Path>,
}

/// A fully resolved build request.
#[derive(Debug)]
pub(crate) struct Resolved {
    pub(crate) entry: PathBuf,
    pub(crate) backend: Backend,
    pub(crate) jit: bool,
    pub(crate) target: Option<String>,
    pub(crate) output: PathBuf,
}

impl Manifest {
    pub(crate) fn load(manifest_path: &Path) -> Result<Manifest> {
        let text = fs::read_to_string(manifest_path)
            .with_context(|| format!("cannot read `{}`", manifest_path.display()))?;
        toml::from_str(&text)
            .with_context(|| format!("invalid manifest `{}`", manifest_path.display()))
    }

    /// Resolves CLI overrides and the selected profile into a build request.
    pub(crate) fn resolve(&self, root: &Path, overrides: &Overrides<'_>) -> Result<Resolved> {
        if self.package.name.trim().is_empty() {
            bail!("`package.name` must not be empty");
        }
        if let Some(version) = &self.package.version
            && version.trim().is_empty()
        {
            bail!("`package.version` must not be empty when present");
        }
        let profile = self.select_profile(overrides.profile)?;
        if let Some(level) = profile.opt_level
            && level > 3
        {
            bail!("`opt-level` must be 0 through 3, got {level}");
        }
        let backend = overrides
            .backend
            .or(profile.backend)
            .or(self.build.backend)
            .unwrap_or(Backend::Cranelift);
        if backend == Backend::Mixed {
            bail!(
                "`backend = \"mixed\"` needs the per-module build graph, which is not implemented yet; use `cranelift` or `llvm`"
            );
        }
        let jit = !overrides.aot_only && profile.jit.or(self.build.jit).unwrap_or(true);
        let target = overrides
            .target
            .map(str::to_owned)
            .or_else(|| self.build.targets.first().cloned());
        let entry = root.join("src").join("main.coral");
        if !entry.is_file() {
            bail!(
                "missing entry source `{}` (expected `src/main.coral` next to `Coral.toml`)",
                entry.display()
            );
        }
        let output = match overrides.output {
            Some(path) => path.to_path_buf(),
            None => root
                .join(".coral")
                .join("build")
                .join(overrides.profile)
                .join(target.as_deref().unwrap_or("host"))
                .join(format!(
                    "{}{}",
                    self.package.name,
                    executable_suffix(target.as_deref())
                )),
        };
        Ok(Resolved {
            entry,
            backend,
            jit,
            target,
            output,
        })
    }

    fn select_profile(&self, name: &str) -> Result<Profile> {
        match self.profile.get(name) {
            Some(profile) => Ok(profile.clone()),
            None if name == "dev" || name == "release" => Ok(Profile::default()),
            None => {
                let declared: Vec<&str> = self.profile.keys().map(String::as_str).collect();
                bail!(
                    "unknown profile `{name}`; declared profiles: {declared:?} (`dev` and `release` are implicit)"
                );
            }
        }
    }
}

/// Executable extension for the selected target (host when unset).
fn executable_suffix(target: Option<&str>) -> &'static str {
    match target {
        Some(triple) if triple.contains("windows") => ".exe",
        Some(_) => "",
        None => std::env::consts::EXE_SUFFIX,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_text(build: &str, profiles: &str) -> String {
        format!("[package]\nname = \"hello\"\nversion = \"0.1.0\"\n\n[build]\n{build}\n{profiles}")
    }

    fn parse(text: &str) -> Manifest {
        toml::from_str(text).expect("manifest parses")
    }

    fn root_with_entry() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(dir.path().join("src")).expect("src dir");
        std::fs::write(
            dir.path().join("src/main.coral"),
            "fn main() -> i32 { 0 }\n",
        )
        .expect("entry source");
        dir
    }

    fn overrides<'a>(profile: &'a str) -> Overrides<'a> {
        Overrides {
            profile,
            target: None,
            backend: None,
            aot_only: false,
            output: None,
        }
    }

    #[test]
    fn defaults_are_cranelift_with_jit() {
        let dir = root_with_entry();
        let manifest = parse(&manifest_text("", ""));
        let resolved = manifest
            .resolve(dir.path(), &overrides("dev"))
            .expect("resolves");
        assert_eq!(resolved.backend, Backend::Cranelift);
        assert!(resolved.jit);
        assert_eq!(resolved.target, None);
        assert!(
            resolved.output.ends_with(
                Path::new(".coral")
                    .join("build")
                    .join("dev")
                    .join("host")
                    .join(format!("hello{}", std::env::consts::EXE_SUFFIX))
            )
        );
    }

    #[test]
    fn profile_overrides_build_and_cli_overrides_profile() {
        let dir = root_with_entry();
        let manifest = parse(&manifest_text(
            "jit = true",
            "[profile.dev]\nbackend = \"llvm\"\njit = false\n",
        ));
        let resolved = manifest
            .resolve(dir.path(), &overrides("dev"))
            .expect("resolves");
        assert_eq!(resolved.backend, Backend::Llvm);
        assert!(!resolved.jit);
        let mut cli = overrides("dev");
        cli.backend = Some(Backend::Cranelift);
        cli.aot_only = true;
        let resolved = manifest.resolve(dir.path(), &cli).expect("resolves");
        assert_eq!(resolved.backend, Backend::Cranelift);
        assert!(!resolved.jit);
    }

    #[test]
    fn manifest_targets_supply_the_default_and_cli_wins() {
        let dir = root_with_entry();
        let manifest = parse(&manifest_text(
            "targets = [\"x86_64-unknown-linux-gnu\", \"x86_64-pc-windows-msvc\"]",
            "",
        ));
        let resolved = manifest
            .resolve(dir.path(), &overrides("dev"))
            .expect("resolves");
        assert_eq!(resolved.target.as_deref(), Some("x86_64-unknown-linux-gnu"));
        assert!(resolved.output.to_string_lossy().contains("linux"));
        let mut cli = overrides("dev");
        cli.target = Some("x86_64-pc-windows-msvc");
        let resolved = manifest.resolve(dir.path(), &cli).expect("resolves");
        assert_eq!(resolved.target.as_deref(), Some("x86_64-pc-windows-msvc"));
        assert!(resolved.output.ends_with("hello.exe"));
    }

    #[test]
    fn mixed_backend_waits_for_the_build_graph() {
        let dir = root_with_entry();
        let manifest = parse(&manifest_text("backend = \"mixed\"", ""));
        let error = manifest.resolve(dir.path(), &overrides("dev")).unwrap_err();
        assert!(error.to_string().contains("mixed"), "{error}");
    }

    #[test]
    fn unknown_profile_and_opt_level_are_usage_errors() {
        let dir = root_with_entry();
        let manifest = parse(&manifest_text("", "[profile.fast]\nopt-level = 9\n"));
        assert!(manifest.resolve(dir.path(), &overrides("dev")).is_ok());
        assert!(manifest.resolve(dir.path(), &overrides("release")).is_ok());
        let error = manifest
            .resolve(dir.path(), &overrides("bench"))
            .unwrap_err();
        assert!(error.to_string().contains("unknown profile"), "{error}");
        let error = manifest
            .resolve(dir.path(), &overrides("fast"))
            .unwrap_err();
        assert!(error.to_string().contains("opt-level"), "{error}");
    }

    #[test]
    fn missing_entry_source_is_reported() {
        let dir = tempfile::tempdir().expect("temp dir");
        let manifest = parse(&manifest_text("", ""));
        let error = manifest.resolve(dir.path(), &overrides("dev")).unwrap_err();
        assert!(error.to_string().contains("src/main.coral"), "{error}");
    }
}
