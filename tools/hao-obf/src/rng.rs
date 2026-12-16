//! A small deterministic pseudo-random generator.
//!
//! Obfuscation makes many arbitrary choices — generated names, split points,
//! key material, shuffles. Seeding them from one value makes a run
//! reproducible, which is what the tests rely on. This generator is
//! self-contained (no external crate) so the default build stays `hao`-only;
//! byte-for-byte parity with a specific obfuscator's RNG, if ever needed, is
//! a separate, feature-gated concern.
//!
//! [`Random::stream`] derives an independent sub-generator from a string id, so
//! each protection can draw from its own stream without the order of other
//! protections perturbing it.

/// A seeded [`SplitMix64`](https://prng.di.unimi.it/splitmix64.c) generator.
#[derive(Debug, Clone)]
pub struct Random {
    state: u64,
}

impl Random {
    /// A generator seeded with `seed`.
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    /// An independent generator for `id`, mixing this generator's seed with a
    /// hash of the id. Two different ids give unrelated streams; the same id
    /// gives the same stream from the same parent seed.
    pub fn stream(&self, id: &str) -> Random {
        // FNV-1a over the id bytes.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in id.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Random::new(self.state ^ h)
    }

    /// The next 64-bit value.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// The next 32-bit value.
    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// A value in `0..n` (empty range yields `0`), without modulo bias.
    pub fn below(&mut self, n: u32) -> u32 {
        if n <= 1 {
            return 0;
        }
        // Lemire's debiased bounded integer.
        let mut x = self.next_u32() as u64;
        let mut m = x * n as u64;
        let mut lo = m as u32;
        if lo < n {
            let threshold = n.wrapping_neg() % n;
            while lo < threshold {
                x = self.next_u32() as u64;
                m = x * n as u64;
                lo = m as u32;
            }
        }
        (m >> 32) as u32
    }

    /// A value in `[0, 1)`.
    pub fn next_f64(&mut self) -> f64 {
        // 53 bits of mantissa precision.
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// `true` with probability `p` (clamped to `[0, 1]`).
    pub fn chance(&mut self, p: f64) -> bool {
        self.next_f64() < p.clamp(0.0, 1.0)
    }

    /// Shuffles `slice` in place (Fisher–Yates).
    pub fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = self.below(i as u32 + 1) as usize;
            slice.swap(i, j);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_sequence() {
        let mut a = Random::new(42);
        let mut b = Random::new(42);
        for _ in 0..1000 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn different_seeds_differ() {
        let mut a = Random::new(1);
        let mut b = Random::new(2);
        let da: Vec<u64> = (0..8).map(|_| a.next_u64()).collect();
        let db: Vec<u64> = (0..8).map(|_| b.next_u64()).collect();
        assert_ne!(da, db);
    }

    #[test]
    fn streams_are_independent_and_reproducible() {
        let parent = Random::new(7);
        let mut x1 = parent.stream("rename");
        let mut x2 = parent.stream("rename");
        let mut y = parent.stream("control-flow");
        assert_eq!(x1.next_u64(), x2.next_u64(), "same id -> same stream");
        assert_ne!(
            x1.next_u64(),
            y.next_u64(),
            "different id -> different stream"
        );
    }

    #[test]
    fn below_is_in_range() {
        let mut r = Random::new(99);
        for n in 1..50u32 {
            for _ in 0..100 {
                assert!(r.below(n) < n);
            }
        }
        assert_eq!(r.below(0), 0);
        assert_eq!(r.below(1), 0);
    }

    #[test]
    fn shuffle_is_a_permutation() {
        let mut r = Random::new(123);
        let mut v: Vec<u32> = (0..20).collect();
        r.shuffle(&mut v);
        let mut sorted = v.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..20).collect::<Vec<_>>());
    }
}
