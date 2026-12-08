//! Small, fast, non-cryptographic hasher (FNV-1a) for short identifier keys.
//! HashMap's default SipHash is DoS-resistant but slow for the variable-name lookups the VM does
//! constantly; scope keys come from the program text, not from untrusted network input.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default, Clone, Copy)]
pub struct FnvHasher(u64);

impl Hasher for FnvHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = if self.0 == 0 { 0xcbf29ce484222325 } else { self.0 };
        for b in bytes {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        self.0 = h;
    }

    // Whole integers (instruction indexes, function starts, cache-key words) in one widening multiply
    // instead of eight byte steps: the method inline cache, the function JIT's tables and the memo
    // cache probe these on every call (#91). The two halves of the 128-bit product are folded
    // together, so every input bit reaches both the low bits (the table index) and the top bits
    // (the tag): keys that differ only in their high bits (number bit patterns, shifted values)
    // spread as well as small counters. Byte input (`write`, and `write_u8`, which ends every
    // string) is unchanged, so string-keyed maps hash and iterate exactly as before.
    #[inline]
    fn write_u64(&mut self, x: u64) {
        let seed = if self.0 == 0 { 0xcbf29ce484222325 } else { self.0 };
        let m = ((seed ^ x) as u128).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = (m as u64) ^ ((m >> 64) as u64);
    }

    #[inline]
    fn write_usize(&mut self, x: usize) {
        self.write_u64(x as u64);
    }

    #[inline]
    fn write_u32(&mut self, x: u32) {
        self.write_u64(x as u64);
    }

    #[inline]
    fn write_i64(&mut self, x: i64) {
        self.write_u64(x as u64);
    }

    #[inline]
    fn write_isize(&mut self, x: isize) {
        self.write_u64(x as u64);
    }
}

pub type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FnvHasher>>;
pub type FastSet<K> = std::collections::HashSet<K, BuildHasherDefault<FnvHasher>>;

#[cfg(test)]
mod integer_hash_tests {
    use super::*;
    use std::hash::{BuildHasher, Hash};

    fn h<T: Hash>(v: T) -> u64 {
        BuildHasherDefault::<FnvHasher>::default().hash_one(v)
    }

    /// Low 10 bits (a 1024-bucket table index) of `keys` hit at least `min` distinct buckets.
    fn spread(keys: impl Iterator<Item = u64>, min: usize) {
        let mut seen = std::collections::HashSet::new();
        for k in keys {
            seen.insert(h(k) & 1023);
        }
        assert!(seen.len() >= min, "only {} buckets", seen.len());
    }

    #[test]
    fn integer_keys_spread_over_the_table() {
        spread(0..1024u64, 600); // instruction indexes
        spread((0..1024u64).map(|i| 0x7ff6_1234_0000 + i * 16), 600); // aligned addresses
        spread((0..1024u64).map(|i| i << 40), 600); // only high bits differ
        spread((0..1024u64).map(|i| (i as f64).to_bits()), 600); // cached numbers
        spread((0..1024u64).map(|i| (i as f64 * 0.5).to_bits()), 600);
    }

    #[test]
    fn tuple_keys_differ_and_strings_hash_as_before() {
        assert_ne!(h((5usize, 0u8)), h((5usize, 128u8)));
        assert_ne!(h((5usize, 0u8)), h((6usize, 0u8)));
        // byte input keeps plain FNV-1a (string-keyed maps iterate in the same order as before)
        let mut f = FnvHasher::default();
        f.write(b"ab");
        let mut x: u64 = 0xcbf29ce484222325;
        for b in b"ab" {
            x ^= *b as u64;
            x = x.wrapping_mul(0x100000001b3);
        }
        assert_eq!(f.finish(), x);
    }
}
