//! Content-addressed build cache for `coral build`/`run` (design §3.5.2,
//! §14.5).
//!
//! The cache key hashes the compiler version, the manifest, the effective
//! build configuration and every source the build reads; a hit restores the
//! linked executable instead of rerunning `coralc`. Entries live below
//! `<cache-dir>/build/<key>/`, where `cache-dir` comes from
//! `[workflow] cache-dir` (default `.coral/workflow`).
//!
//! The digest is FNV-1a 64, matching `Coral.lock`; it detects drift, it is
//! not a security boundary. Cached entries are keyed by content, so a
//! corrupted entry reproduces corrupted output — the cache directory is
//! build-local state and is safe to delete.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use coralc_query::hash::fnv1a;

use crate::deps::{self, DepPackage};
use crate::manifest::Resolved;

/// Bumped whenever the key composition or the entry layout changes.
const CACHE_FORMAT: &[u8] = b"coral-build-cache-v1";

/// Content-addressed artifact store.
pub(crate) struct BuildCache {
    root: PathBuf,
}

impl BuildCache {
    /// Creates a cache rooted at `cache_dir` (the `[workflow] cache-dir`).
    pub(crate) fn new(cache_dir: &Path) -> Self {
        Self {
            root: cache_dir.join("build"),
        }
    }

    /// Copies the cached artifact for `key` into `output`.
    ///
    /// Returns whether the entry existed. Restore failures are reported by
    /// the caller as cache misses, so a missing or unreadable entry never
    /// blocks a build.
    pub(crate) fn restore(&self, key: &str, output: &Path) -> Result<bool> {
        let artifact = self.root.join(key).join("artifact");
        if !artifact.is_file() {
            return Ok(false);
        }
        if let Some(parent) = output.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("cannot create `{}`", parent.display()))?;
        }
        fs::copy(&artifact, output).with_context(|| {
            format!(
                "cannot restore cached artifact `{}` to `{}`",
                artifact.display(),
                output.display()
            )
        })?;
        Ok(true)
    }

    /// Stores the artifact at `output` under `key`.
    pub(crate) fn store(&self, key: &str, output: &Path) -> Result<()> {
        let entry = self.root.join(key);
        fs::create_dir_all(&entry)
            .with_context(|| format!("cannot create `{}`", entry.display()))?;
        fs::copy(output, entry.join("artifact")).with_context(|| {
            format!(
                "cannot cache artifact `{}` in `{}`",
                output.display(),
                entry.display()
            )
        })?;
        Ok(())
    }
}

/// Computes the content-addressed key for the resolved build.
///
/// Returns `None` when `coralc` cannot be queried for its version; the build
/// itself then reports the spawn failure. The key covers the compiler
/// version as the toolchain id (design §14.5), the manifest text, the
/// effective configuration and every `.coral` source of the root package and
/// its dependencies.
pub(crate) fn key(
    coralc: &Path,
    resolved: &Resolved,
    packages: &[DepPackage],
) -> Result<Option<String>> {
    let Some(toolchain) = toolchain_id(coralc) else {
        return Ok(None);
    };
    let mut fields: Vec<Vec<u8>> = vec![
        CACHE_FORMAT.to_vec(),
        toolchain.into_bytes(),
        fs::read(resolved.root.join("Coral.toml"))
            .with_context(|| format!("cannot read `{}`", resolved.root.display()))?,
        resolved.backend.as_str().as_bytes().to_vec(),
        vec![u8::from(resolved.jit), u8::from(resolved.release)],
        resolved
            .target
            .as_deref()
            .unwrap_or("host")
            .as_bytes()
            .to_vec(),
        deps::fingerprint(&resolved.root.join("src"))?.into_bytes(),
    ];
    let mut tags = resolved.tags.clone();
    tags.sort();
    tags.dedup();
    for tag in tags {
        fields.push(tag.into_bytes());
    }
    for (module, backend) in &resolved.backend_map {
        fields.push(format!("{module}={backend}").into_bytes());
    }
    for package in packages {
        fields.push(package.module.as_bytes().to_vec());
        fields.push(package.checksum.as_bytes().to_vec());
    }
    Ok(Some(compose_key(&fields)))
}

/// Frames `fields` with length prefixes and hashes them with FNV-1a 64.
fn compose_key(fields: &[Vec<u8>]) -> String {
    let mut buffer = Vec::new();
    for field in fields {
        buffer.extend_from_slice(&(field.len() as u64).to_le_bytes());
        buffer.extend_from_slice(field);
    }
    format!("{:016x}", fnv1a(&buffer))
}

/// Runs `coralc --version` and returns the trimmed first line.
fn toolchain_id(coralc: &Path) -> Option<String> {
    let output = Command::new(coralc).arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next().unwrap_or_default().trim();
    if line.is_empty() {
        return None;
    }
    Some(line.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_stable_and_content_sensitive() {
        let fields = vec![b"v1".to_vec(), b"coralc 0.1.0".to_vec(), b"src".to_vec()];
        let first = compose_key(&fields);
        assert_eq!(first, compose_key(&fields));
        let mut changed = fields.clone();
        changed[2] = b"src2".to_vec();
        assert_ne!(first, compose_key(&changed));
        let reordered = vec![b"src".to_vec(), b"v1".to_vec(), b"coralc 0.1.0".to_vec()];
        assert_ne!(
            first,
            compose_key(&reordered),
            "field order is part of the key"
        );
    }

    #[test]
    fn cache_entries_round_trip_artifacts() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = BuildCache::new(dir.path());
        let built = dir.path().join("hello.exe");
        fs::write(&built, b"binary").expect("artifact");
        assert!(
            !cache.restore("0123456789abcdef", &built).expect("probe"),
            "an empty cache misses"
        );
        cache.store("0123456789abcdef", &built).expect("store");
        fs::remove_file(&built).expect("drop artifact");
        let restored = dir.path().join("out").join("hello.exe");
        assert!(
            cache.restore("0123456789abcdef", &restored).expect("hit"),
            "a stored entry hits"
        );
        assert_eq!(fs::read(&restored).expect("restored artifact"), b"binary");
    }
}
