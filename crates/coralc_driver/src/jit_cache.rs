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
}
