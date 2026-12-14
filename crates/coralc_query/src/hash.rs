//! Content hashing shared by query keys, the JIT cache and the build cache.
//!
//! All content fingerprints in Coral use streaming FNV-1a 64: it is fast,
//! dependency-free and adequate for cache identity and change detection
//! (the untrusted-input defenses live in the caches themselves, not in the
//! hash width; see the compiler design §12.7).

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Streaming FNV-1a 64 hasher.
#[derive(Clone, Debug)]
pub struct Hasher {
    state: u64,
}

impl Hasher {
    /// Creates a hasher in its initial state.
    #[must_use]
    pub const fn new() -> Self {
        Self { state: FNV_OFFSET }
    }

    /// Feeds one byte string into the hash.
    pub fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.state ^= u64::from(*byte);
            self.state = self.state.wrapping_mul(FNV_PRIME);
        }
    }

    /// Feeds a length-prefixed byte string into the hash.
    ///
    /// The `u64` little-endian length keeps concatenations unambiguous:
    /// `("ab", "c")` and `("a", "bc")` hash differently.
    pub fn write_framed(&mut self, bytes: &[u8]) {
        self.write(&(bytes.len() as u64).to_le_bytes());
        self.write(bytes);
    }

    /// Returns the hash of everything written so far.
    #[must_use]
    pub const fn finish(&self) -> u64 {
        self.state
    }
}

impl Default for Hasher {
    fn default() -> Self {
        Self::new()
    }
}

/// Hashes one byte string.
#[must_use]
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hasher = Hasher::new();
    hasher.write(bytes);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_fnv1a_reference_vectors() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn streaming_matches_the_one_shot_form() {
        let mut hasher = Hasher::new();
        hasher.write(b"foo");
        hasher.write(b"bar");
        assert_eq!(hasher.finish(), fnv1a(b"foobar"));
    }

    #[test]
    fn framing_keeps_concatenations_unambiguous() {
        let framed = |left: &[u8], right: &[u8]| {
            let mut hasher = Hasher::new();
            hasher.write_framed(left);
            hasher.write_framed(right);
            hasher.finish()
        };
        assert_ne!(framed(b"ab", b"c"), framed(b"a", b"bc"));
        assert_eq!(framed(b"ab", b"c"), framed(b"ab", b"c"));
    }
}
