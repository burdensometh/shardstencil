//! Deterministic 64-bit content fingerprint used by group boundary lists.
//!
//! The archive format's CRC-32 is the integrity check carried by every group
//! directory entry. The boundary list additionally records an FNV-1a 64-bit
//! digest of the complete physical group extent (group header, channel
//! descriptors and encoded rows). Two archives that share a layout but hold
//! different measurements produce different digests, so a list saved from one
//! archive can never be accepted against the other.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fnv64(u64);

impl Default for Fnv64 {
    fn default() -> Self {
        Self::new()
    }
}

impl Fnv64 {
    /// FNV-1a with the 64-bit offset basis and prime.
    pub const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    pub fn update(&mut self, bytes: &[u8]) {
        let mut hash = self.0;
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.0 = hash;
    }

    pub const fn finish(self) -> u64 {
        self.0
    }

    pub fn digest(bytes: &[u8]) -> u64 {
        let mut hasher = Self::new();
        hasher.update(bytes);
        hasher.finish()
    }

    pub fn hex(self) -> String {
        format!("{:016x}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::Fnv64;

    #[test]
    fn known_fnv1a_vectors() {
        assert_eq!(Fnv64::digest(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(Fnv64::digest(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(Fnv64::digest(b"foobar"), 0x8594_4171_f739_67e8);
        let mut streaming = Fnv64::new();
        streaming.update(b"foo");
        streaming.update(b"bar");
        assert_eq!(streaming.finish(), Fnv64::digest(b"foobar"));
    }

    #[test]
    fn value_changes_change_digest() {
        let same_layout_a = [0u8, 1, 2, 3, 4];
        let same_layout_b = [0u8, 1, 2, 3, 5];
        assert_ne!(Fnv64::digest(&same_layout_a), Fnv64::digest(&same_layout_b));
    }
}
