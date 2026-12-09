//! Deterministic RNGs, coordinate hashing, and weighted selection tables.

use alloc::vec::Vec;

use crate::float;

/// `RandomSupport.GOLDEN_RATIO_64` in Minecraft, also the `SplitMix64` increment.
pub(crate) const GOLDEN_RATIO_64: u64 = 0x9E37_79B9_7F4A_7C15;
/// `RandomSupport.SILVER_RATIO_64` in Minecraft.
const SILVER_RATIO_64: u64 = 0x6A09_E667_F3BC_C909;
/// Multipliers of Stafford's Mix13 (`RandomSupport.mixStafford13`).
pub(crate) const MIX13_M1: u64 = 0xBF58_476D_1CE4_E5B9;
const MIX13_M2: u64 = 0x94D0_49BB_1331_11EB;

/// `SplitMix64` mixer used for seed expansion and fast 64-bit hashing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    #[inline]
    #[must_use]
    pub const fn mix(mut z: u64) -> u64 {
        z = (z ^ (z >> 30)).wrapping_mul(MIX13_M1);
        z = (z ^ (z >> 27)).wrapping_mul(MIX13_M2);
        z ^ (z >> 31)
    }

    #[inline]
    pub const fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(GOLDEN_RATIO_64);
        Self::mix(self.state)
    }
}

/// Reduces independent 64-bit words to a uniform offset below a nonzero bound.
pub(crate) fn uniform_below(bound: u64, mut next: impl FnMut() -> u64) -> u64 {
    let threshold = bound.wrapping_neg() % bound;
    loop {
        let word = next();
        if word >= threshold {
            return word % bound;
        }
    }
}

/// Allocation-free deterministic 2D coordinate hash.
#[inline]
#[must_use]
pub const fn pos_hash_2d(seed: u64, x: i32, z: i32) -> u64 {
    let h = SplitMix64::mix(seed ^ (x as i64 as u64).wrapping_mul(GOLDEN_RATIO_64));
    SplitMix64::mix(h ^ (z as i64 as u64).wrapping_mul(MIX13_M1))
}

/// Allocation-free deterministic 3D coordinate hash.
#[inline]
#[must_use]
pub const fn pos_hash_3d(seed: u64, x: i32, y: i32, z: i32) -> u64 {
    let h = SplitMix64::mix(seed ^ (x as i64 as u64).wrapping_mul(GOLDEN_RATIO_64));
    let h = SplitMix64::mix(h ^ (y as i64 as u64).wrapping_mul(MIX13_M2));
    SplitMix64::mix(h ^ (z as i64 as u64).wrapping_mul(MIX13_M1))
}

/// Maps a 64-bit hash to a uniform `f64` in `[0.0, 1.0)`.
#[inline]
#[must_use]
pub fn hash_to_unit_f64(hash: u64) -> f64 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "top 53 bits fit in f64 mantissa"
    )]
    {
        ((hash >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }
}

/// Maps a 64-bit hash to a uniform `f32` in `[0.0, 1.0)`.
#[inline]
#[must_use]
pub fn hash_to_unit_f32(hash: u64) -> f32 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "top 24 bits fit in f32 mantissa"
    )]
    {
        ((hash >> 40) as f32) * (1.0 / ((1u32 << 24) as f32))
    }
}

/// Xoroshiro128++ PRNG (Blackman & Vigna).
///
/// Seeding, `next_u64`, `next_i32_bound`, `next_f32`, `next_f64`, `next_bool` and
/// `next_gaussian` produce the same streams as Minecraft's `XoroshiroRandomSource`. Gaussians
/// go through the platform `ln` and `sqrt`, so they can differ from Java in the last bit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Xoroshiro128 {
    lo: u64,
    hi: u64,
    spare_gaussian: Option<f64>,
}

impl Xoroshiro128 {
    #[must_use]
    pub const fn from_seed(seed: u64) -> Self {
        let unmixed_lo = seed ^ SILVER_RATIO_64;
        let unmixed_hi = unmixed_lo.wrapping_add(GOLDEN_RATIO_64);
        Self::from_state(SplitMix64::mix(unmixed_lo), SplitMix64::mix(unmixed_hi))
    }

    #[must_use]
    pub const fn from_state(lo: u64, hi: u64) -> Self {
        if lo == 0 && hi == 0 {
            Self {
                lo: GOLDEN_RATIO_64,
                hi: SILVER_RATIO_64,
                spare_gaussian: None,
            }
        } else {
            Self {
                lo,
                hi,
                spare_gaussian: None,
            }
        }
    }

    #[inline]
    pub const fn next_u64(&mut self) -> u64 {
        let s0 = self.lo;
        let mut s1 = self.hi;
        let result = s0.wrapping_add(s1).rotate_left(17).wrapping_add(s0);

        s1 ^= s0;
        self.lo = s0.rotate_left(49) ^ s1 ^ (s1 << 21);
        self.hi = s1.rotate_left(28);
        result
    }

    #[inline]
    pub const fn next_u32(&mut self) -> u32 {
        self.next_u64() as u32
    }

    #[inline]
    pub const fn next_bool(&mut self) -> bool {
        (self.next_u64() & 1) != 0
    }

    fn next_bounded_u32(&mut self, bound: u32) -> u32 {
        loop {
            let product = u64::from(self.next_u32()) * u64::from(bound);
            let low = product as u32;
            if low >= bound || low >= bound.wrapping_neg() % bound {
                return (product >> 32) as u32;
            }
        }
    }

    /// Returns a uniform integer in `[0, bound)`. Returns zero without drawing if `bound <= 0`.
    #[inline]
    pub fn next_i32_bound(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        self.next_bounded_u32(bound.cast_unsigned()).cast_signed()
    }

    /// Returns a uniform integer in `[min, max]` inclusive, or `min` if the range is reversed.
    #[inline]
    pub fn next_i32_range(&mut self, min: i32, max: i32) -> i32 {
        if max < min {
            return min;
        }
        let width = max.abs_diff(min);
        let offset = match width.checked_add(1) {
            Some(bound) => self.next_bounded_u32(bound),
            None => self.next_u32(),
        };
        min.wrapping_add_unsigned(offset)
    }

    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        hash_to_unit_f32(self.next_u64())
    }

    #[inline]
    pub fn next_f64(&mut self) -> f64 {
        hash_to_unit_f64(self.next_u64())
    }

    /// Returns a standard normal sample (mean `0.0`, stddev `1.0`) via Marsaglia polar method.
    pub fn next_gaussian(&mut self) -> f64 {
        if let Some(spare) = self.spare_gaussian.take() {
            return spare;
        }
        loop {
            let u = 2.0 * self.next_f64() - 1.0;
            let v = 2.0 * self.next_f64() - 1.0;
            let s = u * u + v * v;
            if s > 0.0 && s < 1.0 {
                let mul = float::sqrt(-2.0 * float::ln(s) / s);
                self.spare_gaussian = Some(v * mul);
                return u * mul;
            }
        }
    }

    /// Forks a deterministic child RNG keyed to `(x, y, z)`.
    ///
    /// This is a Pumpkin-specific fork, not Minecraft's `PositionalRandomFactory`.
    #[must_use]
    pub const fn fork_positional(&self, x: i32, y: i32, z: i32) -> Self {
        let h = pos_hash_3d(self.lo ^ self.hi, x, y, z);
        Self::from_state(h ^ self.lo, SplitMix64::mix(h) ^ self.hi)
    }
}

/// Java-compatible 48-bit Linear Congruential Generator (legacy Minecraft RNG).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyRand {
    seed: u64,
}

impl LegacyRand {
    const MULTIPLIER: u64 = 0x5_DEEC_E66D;
    const ADDEND: u64 = 11;
    const MASK: u64 = (1u64 << 48) - 1;

    #[must_use]
    pub const fn from_seed(seed: u64) -> Self {
        Self {
            seed: (seed ^ Self::MULTIPLIER) & Self::MASK,
        }
    }

    /// Advances the LCG and returns the top `bits` bits (`bits` is clamped to `0..=32`).
    #[inline]
    pub const fn next_bits(&mut self, bits: u32) -> u32 {
        self.seed = self
            .seed
            .wrapping_mul(Self::MULTIPLIER)
            .wrapping_add(Self::ADDEND)
            & Self::MASK;
        if bits == 0 {
            return 0;
        }
        let clamped = if bits > 32 { 32 } else { bits };
        (self.seed >> (48 - clamped)) as u32
    }

    #[inline]
    pub const fn next_i32(&mut self) -> i32 {
        self.next_bits(32).cast_signed()
    }

    /// Matches Java for positive bounds. Nonpositive bounds return zero without a draw.
    #[inline]
    pub fn next_i32_bound(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        let ubound = bound.cast_unsigned();
        if ubound.is_power_of_two() {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "result is strictly less than bound (i32)"
            )]
            return ((u64::from(ubound).wrapping_mul(u64::from(self.next_bits(31)))) >> 31) as i32;
        }
        loop {
            let bits = self.next_bits(31);
            let val = bits % ubound;
            if bits.wrapping_sub(val).wrapping_add(ubound - 1) < (1u32 << 31) {
                return val.cast_signed();
            }
        }
    }

    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        #[expect(clippy::cast_precision_loss, reason = "24 bits fit in f32 mantissa")]
        {
            (self.next_bits(24) as f32) * (1.0 / ((1u32 << 24) as f32))
        }
    }

    #[inline]
    pub fn next_f64(&mut self) -> f64 {
        let hi = u64::from(self.next_bits(26)) << 27;
        let lo = u64::from(self.next_bits(27));
        #[expect(clippy::cast_precision_loss, reason = "53 bits fit in f64 mantissa")]
        {
            ((hi | lo) as f64) * (1.0 / ((1u64 << 53) as f64))
        }
    }
}

/// Per-chunk deterministic RNG salted by phase or feature tag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChunkRng {
    inner: Xoroshiro128,
}

impl ChunkRng {
    #[must_use]
    pub const fn new(world_seed: u64, chunk_x: i32, chunk_z: i32, salt: u64) -> Self {
        let seed = pos_hash_2d(world_seed ^ SplitMix64::mix(salt), chunk_x, chunk_z);
        Self {
            inner: Xoroshiro128::from_seed(seed),
        }
    }

    #[inline]
    pub const fn next_u64(&mut self) -> u64 {
        self.inner.next_u64()
    }

    #[inline]
    pub const fn next_u32(&mut self) -> u32 {
        self.inner.next_u32()
    }

    #[inline]
    pub fn next_i32_bound(&mut self, bound: i32) -> i32 {
        self.inner.next_i32_bound(bound)
    }

    #[inline]
    pub fn next_i32_range(&mut self, min: i32, max: i32) -> i32 {
        self.inner.next_i32_range(min, max)
    }

    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        self.inner.next_f32()
    }

    #[inline]
    pub fn next_f64(&mut self) -> f64 {
        self.inner.next_f64()
    }

    #[inline]
    pub fn next_gaussian(&mut self) -> f64 {
        self.inner.next_gaussian()
    }

    #[inline]
    pub const fn next_bool(&mut self) -> bool {
        self.inner.next_bool()
    }

    #[must_use]
    pub const fn fork_positional(&self, x: i32, y: i32, z: i32) -> Xoroshiro128 {
        self.inner.fork_positional(x, y, z)
    }

    #[must_use]
    pub const fn into_inner(self) -> Xoroshiro128 {
        self.inner
    }
}

/// Prefix-sum weighted selection table with O(log n) lookup.
#[derive(Debug, Clone)]
pub struct WeightedTable<T> {
    items: Vec<T>,
    prefix: Vec<u64>,
    total: u64,
}

impl<T> WeightedTable<T> {
    /// Builds a table from `(weight, item)` pairs. Entries with `weight == 0` are skipped.
    ///
    /// The `u64` total cannot overflow before the table holds 2^32 entries.
    #[must_use]
    pub fn new(entries: impl IntoIterator<Item = (u32, T)>) -> Self {
        let mut items = Vec::new();
        let mut prefix = Vec::new();
        let mut total = 0u64;
        for (weight, item) in entries {
            if weight == 0 {
                continue;
            }
            total += u64::from(weight);
            items.push(item);
            prefix.push(total);
        }
        Self {
            items,
            prefix,
            total,
        }
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.total == 0
    }

    #[must_use]
    pub const fn total_weight(&self) -> u64 {
        self.total
    }

    fn at_offset(&self, target: u64) -> Option<&T> {
        let idx = self.prefix.partition_point(|&sum| sum <= target);
        self.items.get(idx)
    }

    /// Maps one word to a table entry by its high bits. Use [`Self::pick`] for unbiased sampling.
    #[must_use]
    pub fn pick_by_u64(&self, random_value: u64) -> Option<&T> {
        if self.total == 0 {
            return None;
        }
        let target = ((u128::from(random_value) * u128::from(self.total)) >> 64) as u64;
        self.at_offset(target)
    }

    /// Picks an item with probability proportional to its weight.
    #[must_use]
    pub fn pick(&self, rng: &mut Xoroshiro128) -> Option<&T> {
        if self.total == 0 {
            return None;
        }
        self.at_offset(uniform_below(self.total, || rng.next_u64()))
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    #[test]
    fn xoroshiro_matches_vanilla_streams() {
        // Outputs of Minecraft's XoroshiroRandomSource seeded with 0.
        let mut rng = Xoroshiro128::from_seed(0);
        for expected in [
            3_038_984_756_725_240_190i64,
            -3_694_039_286_755_638_414,
            4_633_751_808_701_151_732,
            2_160_572_957_309_072_155,
        ] {
            assert_eq!(rng.next_u64().cast_signed(), expected);
        }

        let mut rng = Xoroshiro128::from_seed(0);
        for expected in [9, 1, 1, 3, 8, 9, 0, 3, 6, 3] {
            assert_eq!(rng.next_i32_bound(10), expected);
        }

        let mut rng = Xoroshiro128::from_seed(0);
        for expected in [99, 59, 57, 65, 94, 100, 54, 66, 83, 68] {
            assert_eq!(rng.next_i32_range(50, 100), expected);
        }

        let mut rng = Xoroshiro128::from_seed(0);
        for expected in [
            0.164_743_693_769_591_86,
            0.799_745_729_002_636_6,
            0.251_196_188_887_621_2,
        ] {
            assert_eq!(rng.next_f64(), expected);
        }

        let mut rng = Xoroshiro128::from_seed(0);
        for expected in [0.164_743_66f32, 0.799_745_7, 0.251_196_15] {
            assert_eq!(rng.next_f32(), expected);
        }

        let mut rng = Xoroshiro128::from_seed(0);
        for expected in [false, false, false, true, true, true, false, true] {
            assert_eq!(rng.next_bool(), expected);
        }

        let mut rng = Xoroshiro128::from_seed(0);
        for expected in [
            -0.485_406_906_997_800_15,
            0.433_992_275_453_202_96,
            -0.328_326_525_101_959_9,
            -0.505_249_707_820_257_5,
            -0.377_251_282_863_080_7,
        ] {
            assert_eq!(rng.next_gaussian(), expected);
        }
    }

    #[test]
    fn xoroshiro_zero_state_and_extreme_ranges() {
        let mut zero = Xoroshiro128::from_state(0, 0);
        assert_ne!(zero.next_u64(), 0);

        let mut rng = Xoroshiro128::from_seed(42);
        assert_eq!(rng.next_i32_bound(0), 0);
        assert_eq!(rng.next_i32_bound(-5), 0);
        assert_eq!(rng.next_i32_bound(1), 0);
        assert_eq!(rng.next_i32_range(7, 3), 7);
        for _ in 0..256 {
            assert!((-10..=10).contains(&rng.next_i32_range(-10, 10)));
            let _ = rng.next_i32_range(i32::MIN, i32::MAX);
        }
    }

    #[test]
    fn legacy_rand_matches_java_util_random_and_clamps_bits() {
        // Known outputs of `new java.util.Random(42L)`.
        let mut r = LegacyRand::from_seed(42);
        assert_eq!(r.next_i32(), -1_170_105_035);
        assert_eq!(r.next_i32_bound(100), 63);
        assert_eq!(r.next_i32_bound(16), 10);

        assert_eq!(r.next_bits(0), 0);
        let mut clamped = r;
        assert_eq!(clamped.next_bits(64), r.next_bits(32));
    }

    #[test]
    fn chunk_rng_salting_and_positional_fork() {
        let mut c1 = ChunkRng::new(99, 4, -7, 1);
        let mut c2 = ChunkRng::new(99, 4, -7, 2);
        let mut c3 = ChunkRng::new(99, 5, -7, 1);
        assert_ne!(c1.next_u64(), c2.next_u64());
        assert_ne!(c1.next_u32(), c3.next_u32());

        let mut f1 = c1.fork_positional(1, 64, 2);
        let mut f2 = c1.fork_positional(1, 64, 2);
        let mut f3 = c1.fork_positional(1, 65, 2);
        assert_eq!(f1.next_u64(), f2.next_u64());
        assert_ne!(f1.next_u64(), f3.next_u64());
    }

    #[test]
    fn weighted_table_respects_weights_and_word_boundaries() {
        let empty: WeightedTable<&str> = WeightedTable::new(Vec::new());
        let mut rng = Xoroshiro128::from_seed(7);
        assert!(empty.is_empty());
        assert_eq!(empty.pick(&mut rng), None);
        assert_eq!(empty.pick_by_u64(123), None);

        let large = WeightedTable::new([(u32::MAX, "a"), (u32::MAX, "b")]);
        assert_eq!(large.total_weight(), 2 * u64::from(u32::MAX));
        assert_eq!(large.pick_by_u64(0), Some(&"a"));
        assert_eq!(large.pick_by_u64(u64::MAX), Some(&"b"));

        let table = WeightedTable::new([(90, "common"), (10, "rare"), (0, "zero")]);
        assert_eq!(table.pick_by_u64(u64::MAX), Some(&"rare"));
        let mut common = 0usize;
        let mut rare = 0usize;
        let mut unexpected = 0usize;
        for _ in 0..2000 {
            match table.pick(&mut rng) {
                Some(&"common") => common += 1,
                Some(&"rare") => rare += 1,
                _ => unexpected += 1,
            }
        }
        assert_eq!(unexpected, 0);
        assert!(common > 1600 && rare > 100);

        // Reflected odd lattice coordinates must not collide.
        assert_ne!(pos_hash_2d(42, 1, 1), pos_hash_2d(42, -1, -1));
        assert_ne!(pos_hash_3d(42, 1, 3, 1), pos_hash_3d(42, -1, 3, -1));
    }
}
