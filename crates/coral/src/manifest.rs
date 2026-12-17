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
    /// Accepted for draft §9.2 manifests; the first generation has one
    /// edition, so only its shape is validated.
    #[serde(default)]
    pub(crate) edition: Option<String>,
}

/// One `[dependencies]` entry (draft §9.2). Exactly one of `path` and `git`
/// may be present; git sources are parsed but rejected until fetch support
/// lands.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Dependency {
    #[serde(default)]
    pub(crate) path: Option<String>,
    #[serde(default)]
    pub(crate) git: Option<String>,
    #[serde(default)]
    pub(crate) rev: Option<String>,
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
    /// `[build.backend-map]`: per-module backend overrides for
    /// `backend = "mixed"` (design §14.2); `default` names the fallback.
    #[serde(default, rename = "backend-map")]
    pub(crate) backend_map: BTreeMap<String, String>,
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

/// The `[workflow]` table (design §14.2): Workflow plan and execution
/// policy. `keep-going`/`max-parallel` shape the emitted plan;
/// `distribute` only accepts `off` until distributed execution lands;
/// `cache-dir` names the executor cache location (wired with the workflow
/// cache slice).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkflowSection {
    #[serde(default = "default_workflow_cache_dir", rename = "cache-dir")]
    pub(crate) cache_dir: String,
    #[serde(default, rename = "keep-going")]
    pub(crate) keep_going: bool,
    #[serde(default = "default_workflow_distribute")]
    pub(crate) distribute: String,
    #[serde(default, rename = "max-parallel")]
    pub(crate) max_parallel: u32,
}

/// Default `[workflow] cache-dir` (design §14.2); also hosts the
/// content-addressed build cache.
pub(crate) const DEFAULT_WORKFLOW_CACHE_DIR: &str = ".coral/workflow";

fn default_workflow_cache_dir() -> String {
    DEFAULT_WORKFLOW_CACHE_DIR.to_owned()
}

fn default_workflow_distribute() -> String {
    "off".to_owned()
}

/// The `[device]` table (design §10.5): device families included in this
/// deployment. Each family enables its `gpu_<family>` configuration tag
/// (the tags are deployment facts, not backend selection).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeviceSection {
    #[serde(default)]
    pub(crate) families: Vec<String>,
}

/// GPU backend families of v1 (design §10.5; NPU/TPU is explicitly out).
const DEVICE_FAMILIES: [&str; 4] = ["cuda", "metal", "rocm", "vulkan"];

/// Parsed manifest root. Unknown top-level tables are tolerated so that
/// declared-but-not-yet-wired tables do not reject an otherwise valid
/// manifest.
#[derive(Debug, Deserialize)]
pub(crate) struct Manifest {
    pub(crate) package: Package,
    #[serde(default)]
    pub(crate) build: BuildSection,
    #[serde(default)]
    pub(crate) profile: BTreeMap<String, Profile>,
    /// `[tags]`: custom configuration tags declared by the package. Values
    /// are reserved for future default-value semantics; activation happens
    /// through `coral build --tag <NAME>` (draft §9.2).
    #[serde(default)]
    pub(crate) tags: BTreeMap<String, Vec<String>>,
    /// `[dependencies]`: dependency table keyed by the module name the
    /// dependency's items live under (draft §9.2).
    #[serde(default)]
    pub(crate) dependencies: BTreeMap<String, Dependency>,
    /// `[workflow]`: Workflow plan and execution policy (design §14.2).
    #[serde(default)]
    pub(crate) workflow: Option<WorkflowSection>,
    /// `[device]`: device families included in this deployment (design
    /// §10.5).
    #[serde(default)]
    pub(crate) device: DeviceSection,
}

/// Command-line overrides applied on top of a manifest.
pub(crate) struct Overrides<'a> {
    pub(crate) profile: &'a str,
    pub(crate) target: Option<&'a str>,
    pub(crate) backend: Option<Backend>,
    pub(crate) aot_only: bool,
    pub(crate) output: Option<&'a Path>,
    pub(crate) tags: &'a [String],
    pub(crate) locked: bool,
    pub(crate) offline: bool,
}

/// A fully resolved build request.
#[derive(Debug)]
pub(crate) struct Resolved {
    /// Package root (the directory holding `Coral.toml`).
    pub(crate) root: PathBuf,
    /// The manifest file this build was resolved from (`--manifest-path`).
    pub(crate) manifest: PathBuf,
    /// Exact text of `manifest`; the cache key hashes what was parsed.
    pub(crate) manifest_text: String,
    pub(crate) entry: PathBuf,
    pub(crate) backend: Backend,
    pub(crate) jit: bool,
    pub(crate) target: Option<String>,
    pub(crate) output: PathBuf,
    /// Custom configuration tags passed through to `coralc --tag`.
    pub(crate) tags: Vec<String>,
    /// Whether the selected profile is `release` (`coralc --release`).
    pub(crate) release: bool,
    /// `--locked`: reject dependency drift instead of rewriting `Coral.lock`.
    pub(crate) locked: bool,
    /// `--offline`: resolve dependencies without network access.
    pub(crate) offline: bool,
    /// Validated `[build.backend-map]` entries, passed to `coralc` as
    /// `--backend-map MODULE=BACKEND` for `backend = "mixed"`.
    pub(crate) backend_map: BTreeMap<String, String>,
    /// `[workflow]` policy values for `--emit-workflow` (`None` when the
    /// table is absent).
    pub(crate) workflow: Option<WorkflowSection>,
}

impl Resolved {
    /// Resolved cache directory for content-addressed build artifacts:
    /// `[workflow] cache-dir`, defaulting to `.coral/workflow`.
    pub(crate) fn cache_dir(&self) -> PathBuf {
        self.root.join(
            self.workflow
                .as_ref()
                .map(|workflow| workflow.cache_dir.clone())
                .unwrap_or_else(default_workflow_cache_dir),
        )
    }
}

/// One loaded `Coral.toml`: where it came from, its exact text and the parse.
///
/// The text travels with the parse so the build cache key covers the manifest
/// the build actually used, which `--manifest-path` can name differently from
/// `Coral.toml`.
pub(crate) struct ManifestSource {
    /// Path the manifest was loaded from.
    pub(crate) path: PathBuf,
    /// Text read from `path`.
    pub(crate) text: String,
    /// Parsed manifest.
    pub(crate) manifest: Manifest,
}

impl ManifestSource {
    /// Package root: the directory holding the manifest.
    pub(crate) fn root(&self) -> PathBuf {
        match self.path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        }
    }

    /// Resolves CLI overrides and the selected profile into a build request.
    pub(crate) fn resolve(&self, overrides: &Overrides<'_>) -> Result<Resolved> {
        self.manifest
            .resolve_at(&self.root(), &self.path, &self.text, overrides)
    }
}

impl Manifest {
    pub(crate) fn load(manifest_path: &Path) -> Result<ManifestSource> {
        let text = fs::read_to_string(manifest_path)
            .with_context(|| format!("cannot read `{}`", manifest_path.display()))?;
        let manifest = toml::from_str(&text)
            .with_context(|| format!("invalid manifest `{}`", manifest_path.display()))?;
        Ok(ManifestSource {
            path: manifest_path.to_path_buf(),
            text,
            manifest,
        })
    }

    #[cfg(test)]
    pub(crate) fn resolve(&self, root: &Path, overrides: &Overrides<'_>) -> Result<Resolved> {
        self.resolve_at(root, &root.join("Coral.toml"), "", overrides)
    }

    /// Resolves CLI overrides and the selected profile into a build request.
    fn resolve_at(
        &self,
        root: &Path,
        manifest: &Path,
        manifest_text: &str,
        overrides: &Overrides<'_>,
    ) -> Result<Resolved> {
        if !is_path_component(self.package.name.trim()) {
            bail!(
                "`package.name` `{}` must be one path component: not empty, no `/`, `\\` or `:`, \
                 not `.` or `..`",
                self.package.name
            );
        }
        if let Some(version) = &self.package.version
            && version.trim().is_empty()
        {
            bail!("`package.version` must not be empty when present");
        }
        if let Some(edition) = &self.package.edition
            && edition.trim().is_empty()
        {
            bail!("`package.edition` must not be empty when present");
        }
        if !is_path_component(overrides.profile) {
            bail!(
                "profile `{}` must be one path component: no `/`, `\\` or `:`",
                overrides.profile
            );
        }
        let profile = self.select_profile(overrides.profile)?;
        if let Some(level) = profile.opt_level {
            bail!(
                "`[profile.{}] opt-level = {level}` is not supported yet: nothing consumes an \
                 optimization level, so the key is rejected instead of silently ignored \
                 (`--release` selects the release profile)",
                overrides.profile
            );
        }
        for name in self.tags.keys() {
            if !is_tag_identifier(name) {
                bail!("`[tags]` key `{name}` must be a simple identifier");
            }
        }
        if let Some(workflow) = &self.workflow {
            if workflow.cache_dir.trim().is_empty() {
                bail!("`[workflow] cache-dir` must not be empty");
            }
            if workflow.distribute != "off" {
                bail!(
                    "`[workflow] distribute` only supports `off` until distributed execution lands; got `{}`",
                    workflow.distribute
                );
            }
        }
        for family in &self.device.families {
            if !DEVICE_FAMILIES.contains(&family.as_str()) {
                bail!(
                    "`[device] families` entry `{family}` must be one of cuda, metal, rocm, vulkan"
                );
            }
        }
        let backend = overrides
            .backend
            .or(profile.backend)
            .or(self.build.backend)
            .unwrap_or(Backend::Cranelift);
        if backend != Backend::Mixed && !self.build.backend_map.is_empty() {
            bail!("`[build.backend-map]` requires `backend = \"mixed\"`");
        }
        for (module, value) in &self.build.backend_map {
            if module != "default" && !is_module_path(module) {
                bail!(
                    "`[build.backend-map]` key `{module}` must be `default` or `::`-separated identifiers"
                );
            }
            if !matches!(value.as_str(), "cranelift" | "llvm") {
                bail!(
                    "`[build.backend-map]` value `{value}` for `{module}` must be `cranelift` or `llvm`"
                );
            }
        }
        let jit = !overrides.aot_only && profile.jit.or(self.build.jit).unwrap_or(true);
        let target = overrides
            .target
            .map(str::to_owned)
            .or_else(|| self.build.targets.first().cloned());
        if let Some(triple) = &target
            && !is_path_component(triple)
        {
            bail!("target `{triple}` must be one path component: no `/`, `\\` or `:`");
        }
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
        if overrides.tags.iter().any(|tag| tag.trim().is_empty()) {
            bail!("`--tag` must not be empty");
        }
        let mut tags = overrides.tags.to_vec();
        for family in &self.device.families {
            let tag = format!("gpu_{family}");
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        let release = overrides.profile == "release";
        Ok(Resolved {
            root: root.to_path_buf(),
            manifest: manifest.to_path_buf(),
            manifest_text: manifest_text.to_owned(),
            entry,
            backend,
            jit,
            target,
            output,
            tags,
            release,
            locked: overrides.locked,
            offline: overrides.offline,
            backend_map: self.build.backend_map.clone(),
            workflow: self.workflow.clone(),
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

/// Whether `value` is safe as one path component of a generated output path.
///
/// `PathBuf::join` lets an absolute component replace the base and `..` climb
/// out of the package, so every manifest-derived component is checked here.
pub(crate) fn is_path_component(value: &str) -> bool {
    !value.is_empty() && !value.contains(['/', '\\', ':']) && !matches!(value, "." | "..")
}

/// Whether `name` is spellable as a single `#[when]` identifier.
fn is_tag_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_')
        && chars.all(|rest| rest.is_alphanumeric() || rest == '_')
}

/// Whether `path` is a `::`-separated module path.
fn is_module_path(path: &str) -> bool {
    !path.is_empty() && path.split("::").all(is_tag_identifier)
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
        fs::create_dir_all(dir.path().join("src")).expect("src dir");
        fs::write(
            dir.path().join("src/main.coral"),
            "fn main() -> i32 { 0 }\n",
        )
        .expect("entry source");
        dir
    }

    fn overrides(profile: &str) -> Overrides<'_> {
        Overrides {
            profile,
            target: None,
            backend: None,
            aot_only: false,
            output: None,
            tags: &[],
            locked: false,
            offline: false,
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
    fn mixed_backend_resolves_with_its_module_map() {
        let dir = root_with_entry();
        let manifest = parse(&manifest_text(
            "backend = \"mixed\"",
            "[build.backend-map]\ndefault = \"cranelift\"\nmath = \"llvm\"\n",
        ));
        let resolved = manifest
            .resolve(dir.path(), &overrides("dev"))
            .expect("resolves");
        assert_eq!(resolved.backend, Backend::Mixed);
        assert_eq!(
            resolved.backend_map.get("default").map(String::as_str),
            Some("cranelift")
        );
        assert_eq!(
            resolved.backend_map.get("math").map(String::as_str),
            Some("llvm")
        );
    }

    #[test]
    fn backend_map_entries_are_validated() {
        let dir = root_with_entry();
        let manifest = parse(&manifest_text("", "[build.backend-map]\nmath = \"llvm\"\n"));
        let error = manifest.resolve(dir.path(), &overrides("dev")).unwrap_err();
        assert!(error.to_string().contains("backend = \"mixed\""), "{error}");
        let manifest = parse(&manifest_text(
            "backend = \"mixed\"",
            "[build.backend-map]\nmath = \"gcc\"\n",
        ));
        let error = manifest.resolve(dir.path(), &overrides("dev")).unwrap_err();
        assert!(error.to_string().contains("cranelift"), "{error}");
        let manifest = parse(&manifest_text(
            "backend = \"mixed\"",
            "[build.backend-map]\n\"math::\" = \"llvm\"\n",
        ));
        let error = manifest.resolve(dir.path(), &overrides("dev")).unwrap_err();
        assert!(error.to_string().contains("`::`"), "{error}");
    }

    #[test]
    fn workflow_table_resolves_with_its_defaults() {
        let dir = root_with_entry();
        let manifest = parse(&manifest_text("", ""));
        let resolved = manifest
            .resolve(dir.path(), &overrides("dev"))
            .expect("resolves");
        assert!(resolved.workflow.is_none());
        let manifest = parse(&format!("{}[workflow]\n", manifest_text("", "")));
        let resolved = manifest
            .resolve(dir.path(), &overrides("dev"))
            .expect("resolves");
        let workflow = resolved.workflow.expect("workflow table");
        assert_eq!(workflow.cache_dir, ".coral/workflow");
        assert!(!workflow.keep_going);
        assert_eq!(workflow.distribute, "off");
        assert_eq!(workflow.max_parallel, 0);
        let manifest = parse(&format!(
            "{}[workflow]\nkeep-going = true\nmax-parallel = 4\n",
            manifest_text("", "")
        ));
        let resolved = manifest
            .resolve(dir.path(), &overrides("dev"))
            .expect("resolves");
        let workflow = resolved.workflow.expect("workflow table");
        assert!(workflow.keep_going);
        assert_eq!(workflow.max_parallel, 4);
    }

    #[test]
    fn workflow_table_is_validated() {
        let dir = root_with_entry();
        let manifest = parse(&format!(
            "{}[workflow]\ndistribute = \"auto\"\n",
            manifest_text("", "")
        ));
        let error = manifest.resolve(dir.path(), &overrides("dev")).unwrap_err();
        assert!(error.to_string().contains("only supports `off`"), "{error}");
        let manifest = parse(&format!(
            "{}[workflow]\ncache-dir = \"\"\n",
            manifest_text("", "")
        ));
        let error = manifest.resolve(dir.path(), &overrides("dev")).unwrap_err();
        assert!(error.to_string().contains("cache-dir"), "{error}");
        let text = format!("{}[workflow]\nsandbox = true\n", manifest_text("", ""));
        assert!(toml::from_str::<Manifest>(&text).is_err());
    }

    #[test]
    fn device_families_extend_the_config_tags() {
        let dir = root_with_entry();
        let manifest = parse(&format!(
            "{}[device]\nfamilies = [\"cuda\", \"vulkan\"]\n",
            manifest_text("", "")
        ));
        let tags = vec!["experimental".to_owned()];
        let mut cli = overrides("dev");
        cli.tags = &tags;
        let resolved = manifest.resolve(dir.path(), &cli).expect("resolves");
        assert_eq!(resolved.tags, ["experimental", "gpu_cuda", "gpu_vulkan"]);
        let manifest = parse(&format!(
            "{}[device]\nfamilies = [\"cuda\", \"cuda\"]\n",
            manifest_text("", "")
        ));
        let tags = vec!["gpu_cuda".to_owned()];
        let mut cli = overrides("dev");
        cli.tags = &tags;
        let resolved = manifest.resolve(dir.path(), &cli).expect("resolves");
        assert_eq!(resolved.tags, ["gpu_cuda"], "duplicates collapse");
        let manifest = parse(&format!(
            "{}[device]\nfamilies = [\"tpu\"]\n",
            manifest_text("", "")
        ));
        let error = manifest.resolve(dir.path(), &overrides("dev")).unwrap_err();
        assert!(
            error.to_string().contains("cuda, metal, rocm, vulkan"),
            "{error}"
        );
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

    #[test]
    fn tags_and_release_resolve_into_the_build_request() {
        let dir = root_with_entry();
        let manifest = parse(&manifest_text("", "[tags]\nexperimental = []\n"));
        assert!(manifest.tags.contains_key("experimental"));
        let tags = vec!["experimental".to_owned()];
        let mut cli = overrides("dev");
        cli.tags = &tags;
        let resolved = manifest.resolve(dir.path(), &cli).expect("resolves");
        assert_eq!(resolved.tags, ["experimental"]);
        assert!(!resolved.release);
        let resolved = manifest
            .resolve(dir.path(), &overrides("release"))
            .expect("resolves");
        assert!(resolved.release);
    }

    #[test]
    fn empty_tag_override_is_a_usage_error() {
        let dir = root_with_entry();
        let manifest = parse(&manifest_text("", ""));
        let tags = vec![String::new()];
        let mut cli = overrides("dev");
        cli.tags = &tags;
        let error = manifest.resolve(dir.path(), &cli).unwrap_err();
        assert!(error.to_string().contains("--tag"), "{error}");
    }

    #[test]
    fn declared_tags_must_be_identifiers() {
        let dir = root_with_entry();
        let manifest = parse(&manifest_text("", "[tags]\n1bad = []\n"));
        let error = manifest.resolve(dir.path(), &overrides("dev")).unwrap_err();
        assert!(error.to_string().contains("simple identifier"), "{error}");
    }

    #[test]
    fn a_hostile_name_cannot_escape_the_package_root() {
        let dir = root_with_entry();
        for name in [
            "pwn/../../../../tmp/pwn",
            "x/../../y",
            "..",
            ".",
            "",
            "C:\\\\temp\\\\pwn",
            "/etc/passwd",
        ] {
            let manifest = parse(&format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[build]\n\n"
            ));
            let error = manifest
                .resolve(dir.path(), &overrides("dev"))
                .expect_err("`{name}` must not name an output");
            assert!(
                error.to_string().contains("one path component"),
                "`{name}`: {error}"
            );
        }
    }

    #[test]
    fn a_hostile_profile_or_target_cannot_escape_the_output_path() {
        let dir = root_with_entry();
        let manifest = parse(&manifest_text("", "[profile.\"x/../../y\"]\njit = false\n"));
        let error = manifest
            .resolve(dir.path(), &overrides("x/../../y"))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("profile `x/../../y` must be one path component"),
            "{error}"
        );

        let manifest = parse(&manifest_text("", ""));
        let mut cli = overrides("dev");
        cli.target = Some("../../outside");
        let error = manifest.resolve(dir.path(), &cli).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("target `../../outside` must be one path component"),
            "{error}"
        );

        // A declared profile whose *table name* escapes is rejected too, even
        // though the manifest itself is otherwise valid.
        let manifest = parse(&manifest_text("", "[profile.\"a:b\"]\njit = true\n"));
        let mut cli = overrides("a:b");
        cli.target = Some("x86_64-pc-windows-msvc");
        let error = manifest.resolve(dir.path(), &cli).unwrap_err();
        assert!(error.to_string().contains("profile `a:b`"), "{error}");
    }

    #[test]
    fn loading_keeps_the_manifest_path_and_its_exact_text() {
        let dir = root_with_entry();
        let text = manifest_text("jit = true", "");
        let alt = dir.path().join("Alt.toml");
        fs::write(&alt, &text).expect("alt manifest");
        let source = Manifest::load(&alt).expect("loads");
        assert_eq!(source.path, alt);
        assert_eq!(source.text, text);
        assert_eq!(source.root(), dir.path());
        let resolved = source.resolve(&overrides("dev")).expect("resolves");
        assert_eq!(resolved.manifest, alt);
        assert_eq!(resolved.manifest_text, text);
        assert!(resolved.output.starts_with(dir.path()));
    }
}
