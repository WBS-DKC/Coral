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
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use coralc_query::hash::{fnv1a, sha256_hex};

use crate::deps::{self, DepPackage};
use crate::manifest::Resolved;

/// Bumped whenever the key composition or the entry layout changes.
const CACHE_FORMAT: &[u8] = b"coral-build-cache-v3";

/// File inside an entry holding the artifact itself.
const ARTIFACT_FILE: &str = "artifact";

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
        let artifact = entry.join(ARTIFACT_FILE);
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
    /// The entry is assembled in a private sibling directory and renamed into
    /// place, so a concurrent reader either misses or sees a complete,
    /// verified entry; [`Self::restore`] can then treat every mismatch as
    /// poisoning instead of an interrupted write.
    pub(crate) fn store(&self, key: &str, output: &Path) -> Result<()> {
        let bytes = fs::read(output)
            .with_context(|| format!("cannot read artifact `{}`", output.display()))?;
        fs::create_dir_all(&self.root)
            .with_context(|| format!("cannot create `{}`", self.root.display()))?;
        let staged = self.root.join(unique_stage_name(key));
        let result = self.publish(&staged, key, &bytes);
        let _ = fs::remove_dir_all(&staged);
        result
    }

    fn publish(&self, staged: &Path, key: &str, bytes: &[u8]) -> Result<()> {
        fs::create_dir_all(staged)
            .with_context(|| format!("cannot create `{}`", staged.display()))?;
        fs::write(staged.join(ARTIFACT_FILE), bytes)
            .with_context(|| format!("cannot cache `{key}` in `{}`", staged.display()))?;
        fs::write(staged.join(DIGEST_FILE), format!("{}\n", sha256_hex(bytes)))
            .with_context(|| format!("cannot write the digest in `{}`", staged.display()))?;
        let entry = self.root.join(key);
        if let Err(error) = fs::rename(staged, &entry) {
            // A concurrent build published the same key from the same inputs;
            // its entry is byte-identical, so this store is done.
            if entry.is_dir() {
                return Ok(());
            }
            return Err(error)
                .with_context(|| format!("cannot publish the cache entry `{}`", entry.display()));
        }
        Ok(())
    }
}

/// Staging directory name unique per process and per call, so concurrent
/// stores of the same key never share a directory.
fn unique_stage_name(key: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{key}.{}.{sequence}.staged", std::process::id())
}

/// Computes the content-addressed key for the resolved build.
///
/// Returns `None` when `coralc` cannot be queried for its version; the build
/// itself then reports the spawn failure. The key covers the compiler identity
/// as the toolchain id (design §14.5), the manifest text, the effective
/// configuration, the host and target triples and every `.coral` source of the
/// root package and its dependencies.
pub(crate) fn key(
    coralc: &Path,
    resolved: &Resolved,
    packages: &[DepPackage],
) -> Result<Option<String>> {
    let Some(toolchain) = toolchain_id(coralc) else {
        return Ok(None);
    };
    let host = target_lexicon::HOST.to_string();
    let mut fields: Vec<Vec<u8>> = vec![
        CACHE_FORMAT.to_vec(),
        toolchain.into_bytes(),
        resolved.manifest_text.as_bytes().to_vec(),
        resolved.backend.as_str().as_bytes().to_vec(),
        vec![u8::from(resolved.jit), u8::from(resolved.release)],
        // The host belongs in the key because a cache directory can be synced
        // between machines: a foreign-architecture executable must miss.
        host.clone().into_bytes(),
        resolved
            .target
            .as_deref()
            .unwrap_or(host.as_str())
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

/// Runs `coralc --version` and joins its first line with the identity of the
/// binary itself: every build of the same package version prints the same
/// version line, so size and modification time separate them. Both change when
/// the binary is rebuilt and cost one `stat`, unlike a content digest of a
/// multi-megabyte compiler.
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
    Some(match binary_identity(coralc) {
        Some(identity) => format!("{line}\0{identity}"),
        // An installed `coralc` reached through `PATH` cannot be stat'ed by
        // this name; its version line is the only identity left.
        None => line.to_owned(),
    })
}

fn binary_identity(coralc: &Path) -> Option<String> {
    let metadata = fs::metadata(coralc).ok()?;
    let since_epoch = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(format!("{}:{}", metadata.len(), since_epoch.as_nanos()))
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
    fn concurrent_stores_and_restores_never_poison_an_entry() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = BuildCache::new(dir.path());
        let root = dir.path();
        let key = "abcd0123456789ef";
        let payload: Vec<u8> = (0..4096_u32).map(|byte| byte as u8).collect();
        let built = root.join("hello.exe");
        fs::write(&built, &payload).expect("artifact");
        let (cache, built, payload) = (&cache, &built, &payload);
        std::thread::scope(|scope| {
            for round in 0..8 {
                scope.spawn(move || {
                    let out = root.join(format!("restored-{round}.exe"));
                    for _ in 0..8 {
                        cache.store(key, built).expect("concurrent store");
                        match cache.restore(key, &out).expect("concurrent restore") {
                            // A racing build either misses or yields a whole,
                            // verified entry — never a false tampering report.
                            Restore::Miss => {}
                            Restore::Hit => {
                                assert_eq!(
                                    fs::read(&out).expect("restored bytes"),
                                    payload.as_slice()
                                );
                            }
                            Restore::Poisoned => {
                                panic!("a concurrent build must not poison the entry")
                            }
                        }
                    }
                });
            }
        });
        let leftovers: Vec<String> = fs::read_dir(dir.path().join("build"))
            .expect("cache dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            leftovers,
            vec![key.to_owned()],
            "staging directories are removed"
        );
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
