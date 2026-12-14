//! `[dependencies]` graph resolution, `Coral.lock` maintenance and `--extern`
//! wiring (draft §9.2, design §14.1–14.3).
//!
//! Path dependencies are resolved relative to the depending package's root;
//! git sources are parsed but rejected until fetch support lands. Every
//! reachable package is spliced into the single `coralc` invocation as a
//! crate-level module named after its dependency key with `-` spelled `_`,
//! so a whole program compiles as one crate. `Coral.lock` pins each package's
//! exact version, source spelling and a content fingerprint of its sources;
//! `--locked` turns any drift into an error instead of a rewrite.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::manifest::Manifest;

/// Current `Coral.lock` format version.
const LOCK_VERSION: u32 = 1;

/// One resolved dependency package.
pub(crate) struct DepPackage {
    /// Crate-level module name: the dependency key with `-` spelled `_`.
    pub(crate) module: String,
    /// `package.name` from the dependency's own manifest.
    pub(crate) name: String,
    pub(crate) version: Option<String>,
    /// Root file passed to `coralc` as `--extern module=lib`.
    pub(crate) lib: PathBuf,
    /// Lock `source` entry (`path+../dep`).
    pub(crate) source: String,
    /// FNV-1a 64 fingerprint of the package's `.coral` sources.
    pub(crate) checksum: String,
}

/// `Coral.lock` contents.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
struct LockFile {
    version: u32,
    #[serde(default, rename = "package", skip_serializing_if = "Vec::is_empty")]
    packages: Vec<LockPackage>,
}

/// One pinned dependency in `Coral.lock`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct LockPackage {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    source: String,
    checksum: String,
}

/// Resolves the transitive path-dependency graph of `manifest`.
///
/// Packages appear in dependency-first (postorder) order; every package is
/// listed once even when reached through several dependents.
pub(crate) fn plan(root: &Path, manifest: &Manifest, offline: bool) -> Result<Vec<DepPackage>> {
    let mut resolver = Resolver {
        packages: Vec::new(),
        modules: BTreeMap::new(),
        done: BTreeMap::new(),
        stack: Vec::new(),
        offline,
    };
    resolver.visit(root, manifest)?;
    Ok(resolver.packages)
}

struct Resolver {
    packages: Vec<DepPackage>,
    /// Module name to canonical package root, for collision reporting.
    modules: BTreeMap<String, PathBuf>,
    /// Canonical package root to its index in `packages`.
    done: BTreeMap<PathBuf, usize>,
    /// Current DFS chain of (canonical root, module name).
    stack: Vec<(PathBuf, String)>,
    offline: bool,
}

impl Resolver {
    fn visit(&mut self, dependent_root: &Path, manifest: &Manifest) -> Result<()> {
        for (key, dependency) in &manifest.dependencies {
            self.visit_one(dependent_root, key, dependency)?;
        }
        Ok(())
    }

    fn visit_one(
        &mut self,
        dependent_root: &Path,
        key: &str,
        dependency: &crate::manifest::Dependency,
    ) -> Result<()> {
        if let Some(url) = &dependency.git {
            if self.offline {
                bail!("cannot resolve git dependency `{key}` ({url}) in `--offline` mode");
            }
            let rev = dependency.rev.as_deref().unwrap_or("<default branch>");
            bail!(
                "dependency `{key}` uses git source `{url}` (rev {rev}), which is not implemented yet; use a `path` dependency"
            );
        }
        let Some(path) = &dependency.path else {
            bail!(
                "dependency `{key}` needs a `path` entry; git sources are declared but not implemented yet"
            );
        };
        let module = key.replace('-', "_");
        if !is_module_identifier(&module) {
            bail!("dependency key `{key}` cannot be spelled as a module identifier");
        }
        let dep_root = dependent_root.join(path);
        let canonical = fs::canonicalize(&dep_root).with_context(|| {
            format!(
                "dependency `{key}` points at `{}`, which does not exist",
                dep_root.display()
            )
        })?;
        if let Some(previous) = self.modules.get(&module)
            && previous != &canonical
        {
            bail!(
                "dependency module `{module}` is provided by both `{}` and `{}`; rename one dependency key",
                previous.display(),
                canonical.display()
            );
        }
        self.modules.insert(module.clone(), canonical.clone());
        if self.done.contains_key(&canonical) {
            return Ok(());
        }
        if let Some(position) = self.stack.iter().position(|(root, _)| root == &canonical) {
            let mut chain: Vec<&str> = self.stack[position..]
                .iter()
                .map(|(_, name)| name.as_str())
                .collect();
            chain.push(&module);
            bail!("dependency cycle: {}", chain.join(" -> "));
        }
        let dep_manifest = Manifest::load(&canonical.join("Coral.toml"))
            .with_context(|| format!("dependency `{key}` has no readable `Coral.toml`"))?;
        let lib = canonical.join("src").join("lib.coral");
        if !lib.is_file() {
            bail!(
                "dependency `{key}` has no `src/lib.coral` entry at `{}`",
                lib.display()
            );
        }
        let checksum = fingerprint(&canonical.join("src"))?;
        self.stack.push((canonical.clone(), module.clone()));
        self.visit(&canonical, &dep_manifest)?;
        self.stack.pop();
        let index = self.packages.len();
        self.done.insert(canonical, index);
        self.packages.push(DepPackage {
            module,
            name: dep_manifest.package.name,
            version: dep_manifest.package.version,
            lib,
            source: format!("path+{}", path.replace('\\', "/")),
            checksum,
        });
        Ok(())
    }
}

/// Compares the resolved graph against `Coral.lock`, rewrites the file when
/// it drifts, and rejects drift under `--locked`.
pub(crate) fn sync_lock(root: &Path, packages: &[DepPackage], locked: bool) -> Result<()> {
    let path = root.join("Coral.lock");
    let mut entries: Vec<LockPackage> = packages
        .iter()
        .map(|package| LockPackage {
            name: package.name.clone(),
            version: package.version.clone(),
            source: package.source.clone(),
            checksum: package.checksum.clone(),
        })
        .collect();
    entries.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.source.cmp(&right.source))
    });
    let computed = LockFile {
        version: LOCK_VERSION,
        packages: entries,
    };
    let existing = fs::read_to_string(&path)
        .ok()
        .and_then(|text| toml::from_str::<LockFile>(&text).ok());
    if existing.as_ref() == Some(&computed) {
        return Ok(());
    }
    if locked {
        bail!(
            "`Coral.lock` is missing or out of date; run `coral build` without `--locked` to refresh it"
        );
    }
    let body = toml::to_string(&computed).context("cannot serialize `Coral.lock`")?;
    fs::write(
        &path,
        format!("# Generated by `coral`; commit this file for reproducible builds.\n\n{body}"),
    )
    .with_context(|| format!("cannot write `{}`", path.display()))
}

/// Fingerprints every `.coral` file below `src` (sorted by relative path).
///
/// The lock stores this FNV-1a 64 digest so `--locked` detects edited
/// dependency sources; cryptographic checksums arrive with registry support.
pub(crate) fn fingerprint(src: &Path) -> Result<String> {
    let mut files = Vec::new();
    collect_coral_files(src, &mut files)?;
    let mut tagged: Vec<(String, Vec<u8>)> = Vec::new();
    for file in files {
        let relative = file
            .strip_prefix(src)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let bytes = fs::read(&file)
            .with_context(|| format!("cannot read dependency source `{}`", file.display()))?;
        tagged.push((relative, bytes));
    }
    tagged.sort_by(|left, right| left.0.cmp(&right.0));
    let mut buffer = Vec::new();
    for (relative, bytes) in tagged {
        buffer.extend_from_slice(&(relative.len() as u64).to_le_bytes());
        buffer.extend_from_slice(relative.as_bytes());
        buffer.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        buffer.extend_from_slice(&bytes);
    }
    Ok(format!("{:016x}", fnv1a(&buffer)))
}

fn collect_coral_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let entries = fs::read_dir(dir).with_context(|| format!("cannot list `{}`", dir.display()))?;
    for entry in entries {
        let path = entry
            .with_context(|| format!("cannot list `{}`", dir.display()))?
            .path();
        if path.is_dir() {
            collect_coral_files(&path, out)?;
        } else if path
            .extension()
            .is_some_and(|extension| extension == "coral")
        {
            out.push(path);
        }
    }
    Ok(())
}

pub(crate) fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Whether `name` is spellable as a single module identifier.
fn is_module_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_')
        && chars.all(|rest| rest.is_alphanumeric() || rest == '_')
}
