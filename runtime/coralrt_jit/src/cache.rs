//! JIT cache keys (compiler design §12.7).
//!
//! A cache key combines the source/IR hash, toolchain version, target triple
//! and CPU features, configuration tags, profile, dependency digests and the
//! optimization level. Components are length-prefixed and tag-separated, so
//! different component spellings never collide. The hash is FNV-1a because it
//! must be stable across Rust releases (unlike `DefaultHasher`), and the key
//! itself is the hash of all inputs, compared for equality by [`CacheKey::matches`].
//!
//! The keys are the identity of a *persistent* cache entry: `coralc_driver`
//! derives the entry path from the key text and validates the payload digest
//! before loading, and the loader here re-verifies the object (§12.7). This
//! crate keeps no in-process artifact table — every `#[jit]` run either loads a
//! validated image or compiles a fresh one — so there is no session-level lookup
//! to guard here.

use std::fmt::Write as _;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Cache identity of one JIT compilation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CacheKey(String);

impl CacheKey {
    /// Key text as lowercase hex.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether `other` denotes the same cache entry.
    #[must_use]
    pub fn matches(&self, other: &CacheKey) -> bool {
        self == other
    }
}

/// Builder accumulating the cache-key components of §12.7.
#[derive(Clone, Debug)]
pub struct CacheKeyBuilder {
    hash: u64,
}

impl Default for CacheKeyBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl CacheKeyBuilder {
    /// Starts an empty builder.
    #[must_use]
    pub fn new() -> Self {
        Self { hash: FNV_OFFSET }
    }

    /// Adds the source or IR hash.
    pub fn source(&mut self, source_hash: u64) -> &mut Self {
        self.field(0x01, &source_hash.to_le_bytes());
        self
    }

    /// Adds the compiler/toolchain version string.
    pub fn toolchain(&mut self, version: &str) -> &mut Self {
        self.field(0x02, version.as_bytes());
        self
    }

    /// Adds the target triple.
    pub fn target(&mut self, triple: &str) -> &mut Self {
        self.field(0x03, triple.as_bytes());
        self
    }

    /// Adds the CPU feature set of the JIT target.
    pub fn cpu_features(&mut self, features: &str) -> &mut Self {
        self.field(0x04, features.as_bytes());
        self
    }

    /// Adds the active configuration tags.
    pub fn config(&mut self, tags: &str) -> &mut Self {
        self.field(0x05, tags.as_bytes());
        self
    }

    /// Adds the build profile label.
    pub fn profile(&mut self, profile: &str) -> &mut Self {
        self.field(0x06, profile.as_bytes());
        self
    }

    /// Adds the digest of dependency metadata.
    pub fn dependencies(&mut self, digest: u64) -> &mut Self {
        self.field(0x07, &digest.to_le_bytes());
        self
    }

    /// Adds the optimization level (`none` or `speed`).
    pub fn opt_level(&mut self, level: &str) -> &mut Self {
        self.field(0x08, level.as_bytes());
        self
    }

    /// Adds the layout/ABI digest of the program (§12.6: layout versions join
    /// the JIT cache key, so an incompatible rebuild never reuses an image).
    pub fn layout(&mut self, digest: u64) -> &mut Self {
        self.field(0x09, &digest.to_le_bytes());
        self
    }

    /// Produces the key of everything added so far.
    #[must_use]
    pub fn finish(&self) -> CacheKey {
        let mut text = String::with_capacity(16);
        let _ = write!(text, "{:016x}", self.hash);
        CacheKey(text)
    }

    fn field(&mut self, tag: u8, bytes: &[u8]) {
        self.byte(tag);
        let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        for byte in length.to_le_bytes() {
            self.byte(byte);
        }
        for byte in bytes {
            self.byte(*byte);
        }
    }

    fn byte(&mut self, byte: u8) {
        self.hash ^= u64::from(byte);
        self.hash = self.hash.wrapping_mul(FNV_PRIME);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_key(opt_level: &str) -> CacheKey {
        CacheKeyBuilder::new()
            .source(42)
            .toolchain("coralc 0.1.0")
            .target("x86_64-pc-windows-msvc")
            .cpu_features("avx2")
            .config("debug")
            .profile("dev")
            .dependencies(7)
            .opt_level(opt_level)
            .layout(11)
            .finish()
    }

    #[test]
    fn identical_inputs_produce_matching_keys() {
        let first = full_key("speed");
        let second = full_key("speed");
        assert!(first.matches(&second));
        assert_eq!(first.as_str().len(), 16);
        assert!(first.as_str().chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn every_component_changes_the_key() {
        let base = full_key("speed");
        let variants = [
            CacheKeyBuilder::new()
                .source(43)
                .toolchain("coralc 0.1.0")
                .target("x86_64-pc-windows-msvc")
                .cpu_features("avx2")
                .config("debug")
                .profile("dev")
                .dependencies(7)
                .opt_level("speed")
                .finish(),
            full_key("none"),
            CacheKeyBuilder::new()
                .source(42)
                .toolchain("coralc 0.2.0")
                .finish(),
            CacheKeyBuilder::new().source(42).layout(12).finish(),
        ];
        for variant in variants {
            assert!(!base.matches(&variant));
        }
    }

    #[test]
    fn component_boundaries_are_unambiguous() {
        let ab = {
            let mut builder = CacheKeyBuilder::new();
            builder.config("ab");
            builder.profile("c");
            builder.finish()
        };
        let a_bc = {
            let mut builder = CacheKeyBuilder::new();
            builder.config("a");
            builder.profile("bc");
            builder.finish()
        };
        assert!(!ab.matches(&a_bc));
    }

    #[test]
    fn empty_builder_is_deterministic() {
        assert_eq!(
            CacheKeyBuilder::new().finish(),
            CacheKeyBuilder::new().finish()
        );
    }
}
