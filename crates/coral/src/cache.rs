//! Content-addressed build cache for `coral build`/`run` (design §3.5.2,
//! §14.5).
//!
//! The cache key hashes the compiler version, the manifest, the effective
//! build configuration and every source the build reads; a hit restores the
//! linked executable instead of rerunning `coralc`. Entries live below
//! `<cache-dir>/build/<key>/`, where `cache-dir` comes from
//! `[workflow] cache-dir` (default `.coral/workflow`).
//!
//! The key digest is FNV-1a 64, matching `Coral.lock`; it detects drift, it
//! is not a security boundary. Entry integrity uses SHA-256 instead: every
//! entry carries a `digest` file over its artifact, and a restore whose
//! digest is missing or mismatched is treated as cache poisoning — the entry
//! is removed and the build recomputes it (compiler design §16.2 T6, §16.8).

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use coralc_query::hash::{fnv1a, sha256_hex};

use crate::deps::{self, DepPackage};
use crate::manifest::Resolved;

/// Bumped whenever the key composition or the entry layout changes.
const CACHE_FORMAT: &[u8] = b"coral-build-cache-v2";

/// File inside an entry holding the artifact's SHA-256, lowercase hex.
const DIGEST_FILE: &str = "digest";

/// Outcome of a cache probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Restore {
    /// The entry existed and verified; the artifact was copied to the output.
    Hit,
    /// No entry exists for the key.
    Miss,
    /// The entry failed its integrity check and was removed.
    Poisoned,
}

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

    /// Verifies the cached artifact for `key` and copies it into `output`.
    ///
    /// I/O failures while verifying are reported as errors (the caller then
    /// treats the probe as a miss); an entry whose digest file is missing or
    /// does not match its artifact is removed and reported as
    /// [`Restore::Poisoned`].
    pub(crate) fn restore(&self, key: &str, output: &Path) -> Result<Restore> {
        let entry = self.root.join(key);
        let artifact = entry.join("artifact");
        if !artifact.is_file() {
            return Ok(Restore::Miss);
        }
        let bytes = fs::read(&artifact)
            .with_context(|| format!("cannot verify cached artifact `{}`", artifact.display()))?;
        let verified = match fs::read_to_string(entry.join(DIGEST_FILE)) {
            Ok(expected) => sha256_hex(&bytes) == expected.trim(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("cannot verify cached artifact `{}`", artifact.display())
                });
            }
        };
        if !verified {
            // Cache poisoning defense (design §16.2 T6, §16.8): a mismatched
            // entry is rejected and removed so the build recomputes it.
            let _ = fs::remove_dir_all(&entry);
            return Ok(Restore::Poisoned);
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
        // The stored artifact carries no execute bit, and `fs::copy` inherits
        // the source mode, so the restored executable would not run on Unix.
        #[cfg(unix)]
        fs::set_permissions(output, fs::Permissions::from_mode(0o755))
            .with_context(|| format!("cannot make `{}` executable", output.display()))?;
        Ok(Restore::Hit)
    }

    /// Stores the artifact at `output` under `key`, with its digest.
    ///
    /// The digest is written after the artifact, so an interrupted store
    /// leaves an entry that fails verification instead of an unverified hit.
    pub(crate) fn store(&self, key: &str, output: &Path) -> Result<()> {
        let entry = self.root.join(key);
        fs::create_dir_all(&entry)
            .with_context(|| format!("cannot create `{}`", entry.display()))?;
        let bytes = fs::read(output)
            .with_context(|| format!("cannot read artifact `{}`", output.display()))?;
        fs::write(entry.join("artifact"), &bytes).with_context(|| {
            format!(
                "cannot cache artifact `{}` in `{}`",
                output.display(),
                entry.display()
            )
        })?;
        fs::write(entry.join(DIGEST_FILE), format!("{}\n", sha256_hex(&bytes)))
            .with_context(|| format!("cannot write the digest in `{}`", entry.display()))?;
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
        assert_eq!(
            cache.restore("0123456789abcdef", &built).expect("probe"),
            Restore::Miss,
            "an empty cache misses"
        );
        cache.store("0123456789abcdef", &built).expect("store");
        fs::remove_file(&built).expect("drop artifact");
        let restored = dir.path().join("out").join("hello.exe");
        assert_eq!(
            cache.restore("0123456789abcdef", &restored).expect("hit"),
            Restore::Hit,
            "a stored entry hits"
        );
        assert_eq!(fs::read(&restored).expect("restored artifact"), b"binary");
    }

    #[test]
    fn tampered_entries_are_rejected_and_removed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = BuildCache::new(dir.path());
        let key = "fedcba9876543210";
        let built = dir.path().join("hello.exe");
        fs::write(&built, b"binary").expect("artifact");
        cache.store(key, &built).expect("store");
        fs::write(dir.path().join("build").join(key).join("artifact"), b"evil").expect("tamper");
        let out = dir.path().join("out.exe");
        assert_eq!(
            cache.restore(key, &out).expect("probe"),
            Restore::Poisoned,
            "a digest mismatch is poisoning"
        );
        assert!(
            !dir.path().join("build").join(key).exists(),
            "the poisoned entry is removed"
        );
        assert_eq!(
            cache.restore(key, &out).expect("reprobe"),
            Restore::Miss,
            "the next probe misses and rebuilds"
        );
        cache.store(key, &built).expect("restore stores again");
        assert_eq!(cache.restore(key, &out).expect("hit"), Restore::Hit);
    }

    #[test]
    fn entries_without_a_digest_are_rejected() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = BuildCache::new(dir.path());
        let key = "0011223344556677";
        let built = dir.path().join("hello.exe");
        fs::write(&built, b"binary").expect("artifact");
        cache.store(key, &built).expect("store");
        fs::remove_file(dir.path().join("build").join(key).join(DIGEST_FILE)).expect("drop digest");
        assert_eq!(
            cache
                .restore(key, &dir.path().join("out.exe"))
                .expect("probe"),
            Restore::Poisoned,
            "an entry without a digest cannot be authenticated"
        );
        assert!(!dir.path().join("build").join(key).exists());
    }
}
