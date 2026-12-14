//! Persistent JIT cache (compiler design §12.7).
//!
//! The cache key joins the source hash, the toolchain, the target triple and
//! host CPU features, the active config tags, the profile, the dependency
//! digest, the optimization level and the layout digest, so an entry is only
//! reused for an image that would have been compiled identically. The value
//! is the object file emitted at the tier's optimization level: loading it
//! relocates verified machine code instead of recompiling the program.
//!
//! Entries are untrusted input. Every read validates the magic, the length
//! and the payload digest, and the loader verifies the object before any of
//! it executes; a failing entry is discarded and the program recompiled.

use std::fs;
use std::path::{Path, PathBuf};

use coralrt_jit::{CacheKey, CacheKeyBuilder};

/// File magic of one encoded cache entry.
const MAGIC: &[u8; 8] = b"CORALJC1";

/// Profile recorded in the cache key. The driver has no profile selection
/// yet; the D10 build tool replaces this with the selected profile.
const PROFILE: &str = "dev";

/// Header size of an encoded entry: magic, payload length and digest.
const HEADER: usize = MAGIC.len() + 16;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Cache identity of one fixed-tier JIT image.
pub(crate) fn key(
    source_bytes: &[u8],
    target: &str,
    tier: coralc_codegen_cranelift::JitTier,
    config: &str,
    layout: u64,
    dependencies: u64,
) -> CacheKey {
    let toolchain = format!(
        "coralc {} cranelift {}",
        env!("CARGO_PKG_VERSION"),
        coralc_codegen_cranelift::CRANELIFT_VERSION
    );
    CacheKeyBuilder::new()
        .source(fnv1a(source_bytes))
        .toolchain(&toolchain)
        .target(target)
        .cpu_features(&cpu_features())
        .config(config)
        .profile(PROFILE)
        .dependencies(dependencies)
        .opt_level(tier.opt_level())
        .layout(layout)
        .finish()
}

/// Reads the object payload stored under `key`, or `None` when the entry is
/// absent or fails validation.
pub(crate) fn read(dir: &Path, key: &CacheKey) -> Option<Vec<u8>> {
    let path = entry_path(dir, key);
    let bytes = fs::read(&path).ok()?;
    match decode(&bytes) {
        Ok(payload) => Some(payload.to_vec()),
        Err(reason) => {
            tracing::debug!(path = %path.display(), %reason, "discarding the JIT cache entry");
            None
        }
    }
}

/// Writes the object payload under `key`.
///
/// The entry is written to a per-process temporary and renamed into place,
/// so a reader never observes a partial entry.
pub(crate) fn write(dir: &Path, key: &CacheKey, payload: &[u8]) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let temporary = dir.join(format!("{}.{}.tmp", key.as_str(), std::process::id()));
    fs::write(&temporary, encode(payload))?;
    match fs::rename(&temporary, entry_path(dir, key)) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            Err(error)
        }
    }
}

/// Path of the entry file of `key`.
pub(crate) fn entry_path(dir: &Path, key: &CacheKey) -> PathBuf {
    dir.join(format!("{}.coraljc", key.as_str()))
}

/// Maximum number of entries the cache keeps; the oldest are evicted first.
const MAX_ENTRIES: usize = 64;

/// Maximum total payload bytes the cache keeps.
const MAX_BYTES: u64 = 256 * 1024 * 1024;

/// Evicts the oldest entries so the directory stays bounded (§12.7).
///
/// The cache is an optimization, so a failed sweep never fails the run that
/// stored the entry; the errors are deliberately swallowed.
pub(crate) fn prune(dir: &Path) {
    let _ = prune_with(dir, MAX_ENTRIES, MAX_BYTES);
}

/// Evicts entries by modification time (oldest first) until both the entry
/// count and the total byte size are within their limits. Returns the number
/// of removed files.
fn prune_with(dir: &Path, max_entries: usize, max_bytes: u64) -> std::io::Result<usize> {
    let mut entries = Vec::new();
    let mut total: u64 = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        total = total.saturating_add(metadata.len());
        let modified = metadata
            .modified()
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        entries.push((modified, entry.path(), metadata.len()));
    }
    if entries.len() <= max_entries && total <= max_bytes {
        return Ok(0);
    }
    entries.sort_by_key(|(modified, _, _)| *modified);
    let mut removed = 0;
    let mut count = entries.len();
    for (_, path, len) in entries {
        if count <= max_entries && total <= max_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            count -= 1;
            total = total.saturating_sub(len);
            removed += 1;
        }
    }
    Ok(removed)
}

fn encode(payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER + payload.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&fnv1a(payload).to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

fn decode(bytes: &[u8]) -> Result<&[u8], String> {
    if bytes.len() < HEADER {
        return Err("the entry is truncated".to_owned());
    }
    if &bytes[..MAGIC.len()] != MAGIC {
        return Err("the entry has a foreign magic".to_owned());
    }
    let mut length = [0u8; 8];
    length.copy_from_slice(&bytes[MAGIC.len()..MAGIC.len() + 8]);
    let length = usize::try_from(u64::from_le_bytes(length))
        .map_err(|_| "the entry length overflows".to_owned())?;
    let end = HEADER
        .checked_add(length)
        .ok_or_else(|| "the entry length overflows".to_owned())?;
    let Some(payload) = bytes.get(HEADER..end) else {
        return Err("the entry is truncated".to_owned());
    };
    let mut digest = [0u8; 8];
    digest.copy_from_slice(&bytes[MAGIC.len() + 8..HEADER]);
    if fnv1a(payload) != u64::from_le_bytes(digest) {
        return Err("the payload digest does not match".to_owned());
    }
    Ok(payload)
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// CPU feature tag of the host: the `--target-cpu` component of the key.
///
/// Compiled code embeds instructions selected for the host CPU, so an entry
/// must not travel between microarchitectures.
fn cpu_features() -> String {
    let mut features: Vec<&str> = Vec::new();
    #[cfg(target_arch = "x86_64")]
    {
        for (name, present) in [
            ("sse2", std::arch::is_x86_feature_detected!("sse2")),
            ("sse4.2", std::arch::is_x86_feature_detected!("sse4.2")),
            ("avx", std::arch::is_x86_feature_detected!("avx")),
            ("avx2", std::arch::is_x86_feature_detected!("avx2")),
            ("avx512f", std::arch::is_x86_feature_detected!("avx512f")),
            ("fma", std::arch::is_x86_feature_detected!("fma")),
            ("bmi1", std::arch::is_x86_feature_detected!("bmi1")),
            ("bmi2", std::arch::is_x86_feature_detected!("bmi2")),
            ("popcnt", std::arch::is_x86_feature_detected!("popcnt")),
            ("lzcnt", std::arch::is_x86_feature_detected!("lzcnt")),
        ] {
            if present {
                features.push(name);
            }
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        if std::arch::is_aarch64_feature_detected!("neon") {
            features.push("neon");
        }
    }
    if features.is_empty() {
        "generic".to_owned()
    } else {
        features.join("+")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_key(tier: coralc_codegen_cranelift::JitTier) -> CacheKey {
        key(
            b"fn main() -> i32 { 0 }",
            "x86_64-unknown-linux-gnu",
            tier,
            "debug",
            1,
            2,
        )
    }

    #[test]
    fn entries_round_trip() {
        let payload = b"\x7fELF a pretend object".as_slice();
        assert_eq!(decode(&encode(payload)).expect("decodes"), payload);
    }

    #[test]
    fn corrupt_entries_are_rejected() {
        let encoded = encode(b"payload");
        assert!(decode(&encoded[..4]).is_err(), "a short header is rejected");
        let mut wrong_magic = encoded.clone();
        wrong_magic[0] = b'X';
        assert!(decode(&wrong_magic).is_err(), "a foreign magic is rejected");
        let mut wrong_digest = encoded.clone();
        let last = wrong_digest.len() - 1;
        wrong_digest[last] ^= 1;
        assert!(
            decode(&wrong_digest).is_err(),
            "a changed payload is rejected"
        );
        let mut overlong = encoded.clone();
        overlong[MAGIC.len()] = 0xff;
        assert!(decode(&overlong).is_err(), "an overlong entry is rejected");
    }

    #[test]
    fn read_and_write_round_trip_through_the_filesystem() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let key = sample_key(coralc_codegen_cranelift::JitTier::Baseline);
        assert!(read(dir.path(), &key).is_none(), "an absent entry misses");
        write(dir.path(), &key, b"object").expect("the entry writes");
        assert_eq!(
            read(dir.path(), &key).as_deref(),
            Some(b"object".as_slice())
        );
    }

    #[test]
    fn the_key_covers_every_cacheable_dimension() {
        let baseline = sample_key(coralc_codegen_cranelift::JitTier::Baseline);
        let same = sample_key(coralc_codegen_cranelift::JitTier::Baseline);
        assert!(baseline.matches(&same));
        let variants = [
            sample_key(coralc_codegen_cranelift::JitTier::Optimized),
            key(
                b"fn main() -> i32 { 1 }",
                "x86_64-unknown-linux-gnu",
                coralc_codegen_cranelift::JitTier::Baseline,
                "debug",
                1,
                2,
            ),
            key(
                b"fn main() -> i32 { 0 }",
                "aarch64-unknown-linux-gnu",
                coralc_codegen_cranelift::JitTier::Baseline,
                "debug",
                1,
                2,
            ),
            key(
                b"fn main() -> i32 { 0 }",
                "x86_64-unknown-linux-gnu",
                coralc_codegen_cranelift::JitTier::Baseline,
                "release",
                1,
                2,
            ),
            key(
                b"fn main() -> i32 { 0 }",
                "x86_64-unknown-linux-gnu",
                coralc_codegen_cranelift::JitTier::Baseline,
                "debug",
                2,
                2,
            ),
            key(
                b"fn main() -> i32 { 0 }",
                "x86_64-unknown-linux-gnu",
                coralc_codegen_cranelift::JitTier::Baseline,
                "debug",
                1,
                3,
            ),
        ];
        for variant in variants {
            assert!(!baseline.matches(&variant));
        }
    }

    fn write_sized_entry(dir: &std::path::Path, name: &str, age: std::time::Duration, len: usize) {
        let path = dir.join(name);
        fs::write(&path, vec![b'x'; len]).expect("write entry");
        let file = fs::File::options()
            .write(true)
            .open(&path)
            .expect("open entry");
        file.set_times(fs::FileTimes::new().set_modified(std::time::SystemTime::now() - age))
            .expect("set mtime");
    }

    #[test]
    fn prune_evicts_the_oldest_entries_beyond_the_count_limit() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        for (name, minutes) in [("a", 50), ("b", 40), ("c", 30), ("d", 20), ("e", 10)] {
            write_sized_entry(
                dir.path(),
                &format!("{name}.coraljc"),
                std::time::Duration::from_secs(minutes * 60),
                8,
            );
        }
        let removed = prune_with(dir.path(), 3, u64::MAX).expect("prune");
        assert_eq!(removed, 2);
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .expect("cache directory")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        assert_eq!(names, ["c.coraljc", "d.coraljc", "e.coraljc"]);
    }

    #[test]
    fn prune_evicts_by_total_size() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        for (name, minutes) in [("old", 30), ("middle", 20), ("new", 10)] {
            write_sized_entry(
                dir.path(),
                &format!("{name}.coraljc"),
                std::time::Duration::from_secs(minutes * 60),
                10,
            );
        }
        let removed = prune_with(dir.path(), usize::MAX, 15).expect("prune");
        assert_eq!(removed, 2);
        let names: Vec<_> = fs::read_dir(dir.path())
            .expect("cache directory")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, ["new.coraljc"]);
    }

    #[test]
    fn prune_keeps_entries_within_the_limits() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        write_sized_entry(
            dir.path(),
            "a.coraljc",
            std::time::Duration::from_secs(60),
            4,
        );
        write_sized_entry(
            dir.path(),
            "b.coraljc",
            std::time::Duration::from_secs(30),
            4,
        );
        let removed = prune_with(dir.path(), 2, 8).expect("prune");
        assert_eq!(removed, 0);
        assert_eq!(fs::read_dir(dir.path()).expect("cache dir").count(), 2);
    }
}
