//! Deterministic 2D and 3D procedural noise primitives.

use alloc::vec::Vec;

use crate::float;
use crate::rng::{
    GOLDEN_RATIO_64, MIX13_M1, SplitMix64, hash_to_unit_f64, pos_hash_2d, pos_hash_3d,
    uniform_below,
};

/// 2D continuous noise source. Value, Simplex and Perlin noise stay within about `[-1.0, 1.0]`.
pub trait Noise2D {
    fn sample_2d(&self, x: f64, z: f64) -> f64;
}

/// 3D continuous noise source. Value and Simplex noise stay within `[-1.0, 1.0]`;
/// 3D Perlin peaks near `±1.036`.
pub trait Noise3D {
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64;
}

impl<N: Noise2D + ?Sized> Noise2D for &N {
    #[inline]
    fn sample_2d(&self, x: f64, z: f64) -> f64 {
        (**self).sample_2d(x, z)
    }
}

impl<N: Noise3D + ?Sized> Noise3D for &N {
    #[inline]
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64 {
        (**self).sample_3d(x, y, z)
    }
}

#[inline]
fn fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Interpolation for bounded noise values, where `b - a` cannot overflow.
#[inline]
fn noise_lerp(a: f64, b: f64, t: f64) -> f64 {
    a + t * (b - a)
}

/// Hash indices wrap every 2^32 cells; distances always use local coordinates.
#[inline]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the hash uses the low 32 lattice bits"
)]
fn lattice_axis(x: f64) -> (i32, f64) {
    let base = float::floor(x);
    let index = if base >= f64::from(i32::MIN) && base <= f64::from(i32::MAX) {
        base as i32
    } else {
        ((base % 4_294_967_296.0) as i64) as i32
    };
    (index, x - base)
}

#[inline]
fn perlin_axis(x: f64, origin: f64) -> (i32, f64) {
    let (index, frac) = lattice_axis(x);
    lattice_axis(f64::from(index & 255) + frac + origin)
}

/// Ken Perlin's improved 3D gradient table (each vector has length sqrt(2)).
const GRADIENTS_3D: [[f64; 3]; 16] = [
    [1.0, 1.0, 0.0],
    [-1.0, 1.0, 0.0],
    [1.0, -1.0, 0.0],
    [-1.0, -1.0, 0.0],
    [1.0, 0.0, 1.0],
    [-1.0, 0.0, 1.0],
    [1.0, 0.0, -1.0],
    [-1.0, 0.0, -1.0],
    [0.0, 1.0, 1.0],
    [0.0, -1.0, 1.0],
    [0.0, 1.0, -1.0],
    [0.0, -1.0, -1.0],
    [1.0, 1.0, 0.0],
    [0.0, -1.0, 1.0],
    [-1.0, 1.0, 0.0],
    [0.0, -1.0, -1.0],
];

/// 8 evenly distributed 2D gradients on the unit circle.
const GRADIENTS_2D: [[f64; 2]; 8] = [
    [1.0, 0.0],
    [-1.0, 0.0],
    [0.0, 1.0],
    [0.0, -1.0],
    [
        core::f64::consts::FRAC_1_SQRT_2,
        core::f64::consts::FRAC_1_SQRT_2,
    ],
    [
        -core::f64::consts::FRAC_1_SQRT_2,
        core::f64::consts::FRAC_1_SQRT_2,
    ],
    [
        core::f64::consts::FRAC_1_SQRT_2,
        -core::f64::consts::FRAC_1_SQRT_2,
    ],
    [
        -core::f64::consts::FRAC_1_SQRT_2,
        -core::f64::consts::FRAC_1_SQRT_2,
    ],
];

#[inline]
fn grad_dot_2d(hash: u8, x: f64, z: f64) -> f64 {
    let g = GRADIENTS_2D[(hash & 7) as usize];
    g[0] * x + g[1] * z
}

#[inline]
fn grad_dot_3d(hash: u8, x: f64, y: f64, z: f64) -> f64 {
    dot_3d(GRADIENTS_3D[(hash & 15) as usize], x, y, z)
}

#[inline]
fn dot_3d(g: [f64; 3], x: f64, y: f64, z: f64) -> f64 {
    g[0] * x + g[1] * y + g[2] * z
}

/// Fast lattice value noise in `[-1.0, 1.0]` using quintic interpolation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValueNoise {
    seed: u64,
}

impl ValueNoise {
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self { seed }
    }

    #[inline]
    fn lattice_2d(self, x: i32, z: i32) -> f64 {
        hash_to_unit_f64(pos_hash_2d(self.seed, x, z)) * 2.0 - 1.0
    }

    #[inline]
    fn lattice_3d(self, x: i32, y: i32, z: i32) -> f64 {
        hash_to_unit_f64(pos_hash_3d(self.seed, x, y, z)) * 2.0 - 1.0
    }
}

impl Noise2D for ValueNoise {
    fn sample_2d(&self, x: f64, z: f64) -> f64 {
        let (x0, fx) = lattice_axis(x);
        let (z0, fz) = lattice_axis(z);
        let x1 = x0.wrapping_add(1);
        let z1 = z0.wrapping_add(1);
        let u = fade(fx);
        let v = fade(fz);

        let a = noise_lerp(self.lattice_2d(x0, z0), self.lattice_2d(x1, z0), u);
        let b = noise_lerp(self.lattice_2d(x0, z1), self.lattice_2d(x1, z1), u);
        noise_lerp(a, b, v)
    }
}

impl Noise3D for ValueNoise {
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64 {
        let (x0, fx) = lattice_axis(x);
        let (y0, fy) = lattice_axis(y);
        let (z0, fz) = lattice_axis(z);
        let x1 = x0.wrapping_add(1);
        let y1 = y0.wrapping_add(1);
        let z1 = z0.wrapping_add(1);
        let u = fade(fx);
        let v = fade(fy);
        let w = fade(fz);

        let c00 = noise_lerp(self.lattice_3d(x0, y0, z0), self.lattice_3d(x1, y0, z0), u);
        let c10 = noise_lerp(self.lattice_3d(x0, y1, z0), self.lattice_3d(x1, y1, z0), u);
        let c01 = noise_lerp(self.lattice_3d(x0, y0, z1), self.lattice_3d(x1, y0, z1), u);
        let c11 = noise_lerp(self.lattice_3d(x0, y1, z1), self.lattice_3d(x1, y1, z1), u);
        noise_lerp(noise_lerp(c00, c10, v), noise_lerp(c01, c11, v), w)
    }
}

/// Improved gradient Perlin noise (2D and 3D) with a seeded permutation table and a domain
/// origin offset.
///
/// The lattice repeats every 256 cells on each axis. 2D output peaks at 1 and 3D output near
/// `±1.036`; octave stacks built on it inherit that range.
#[derive(Debug, Clone)]
pub struct Perlin {
    perm: [u8; 512],
    origin_x: f64,
    origin_y: f64,
    origin_z: f64,
}

impl Perlin {
    /// Builds a seeded Perlin noise instance with a Fisher-Yates permutation table.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        let mut sm = SplitMix64::new(seed);
        let origin_x = hash_to_unit_f64(sm.next_u64()) * 256.0;
        let origin_y = hash_to_unit_f64(sm.next_u64()) * 256.0;
        let origin_z = hash_to_unit_f64(sm.next_u64()) * 256.0;

        let mut base = [0u8; 256];
        for (i, slot) in base.iter_mut().enumerate() {
            #[expect(clippy::cast_possible_truncation, reason = "i is in 0..256")]
            {
                *slot = i as u8;
            }
        }
        for i in (1..256).rev() {
            #[expect(clippy::cast_possible_truncation, reason = "modulo <= 256")]
            let j = (uniform_below(i as u64 + 1, || sm.next_u64())) as usize;
            base.swap(i, j);
        }

        let mut perm = [0u8; 512];
        perm[..256].copy_from_slice(&base);
        perm[256..].copy_from_slice(&base);

        Self {
            perm,
            origin_x,
            origin_y,
            origin_z,
        }
    }

    #[inline]
    fn p(&self, idx: i32) -> usize {
        usize::from(self.perm[(idx & 255) as usize])
    }

    /// Local cell coordinates and the gradients at the eight cell corners, ordered
    /// `000, 100, 010, 110, 001, 101, 011, 111` by `xyz` offset.
    fn cell_3d(&self, x: f64, y: f64, z: f64) -> ([f64; 3], [[f64; 3]; 8]) {
        let (x0, fx) = perlin_axis(x, self.origin_x);
        let (y0, fy) = perlin_axis(y, self.origin_y);
        let (z0, fz) = perlin_axis(z, self.origin_z);

        let a = self.p(x0) + (y0 & 255) as usize;
        let aa = self.perm[a] as usize + (z0 & 255) as usize;
        let ab = self.perm[a + 1] as usize + (z0 & 255) as usize;
        let b = self.p(x0.wrapping_add(1)) + (y0 & 255) as usize;
        let ba = self.perm[b] as usize + (z0 & 255) as usize;
        let bb = self.perm[b + 1] as usize + (z0 & 255) as usize;

        let grad = |idx: usize| GRADIENTS_3D[(self.perm[idx] & 15) as usize];
        (
            [fx, fy, fz],
            [
                grad(aa),
                grad(ba),
                grad(ab),
                grad(bb),
                grad(aa + 1),
                grad(ba + 1),
                grad(ab + 1),
                grad(bb + 1),
            ],
        )
    }

    /// Samples 3D Perlin noise along with its analytical partial derivatives `[value, dx, dy, dz]`.
    ///
    /// The value is bit-identical to [`Noise3D::sample_3d`].
    #[must_use]
    pub fn sample_3d_with_grad(&self, x: f64, y: f64, z: f64) -> [f64; 4] {
        let ([fx, fy, fz], g) = self.cell_3d(x, y, z);
        let n = corner_dots([fx, fy, fz], &g);

        let u = fade(fx);
        let v = fade(fy);
        let w = fade(fz);
        let du = 30.0 * fx * fx * (fx - 1.0) * (fx - 1.0);
        let dv = 30.0 * fy * fy * (fy - 1.0) * (fy - 1.0);
        let dw = 30.0 * fz * fz * (fz - 1.0) * (fz - 1.0);

        let [n000, n100, n010, n110, n001, n101, n011, n111] = n;
        let k1 = n100 - n000;
        let k2 = n010 - n000;
        let k3 = n001 - n000;
        let k4 = n000 - n100 - n010 + n110;
        let k5 = n000 - n010 - n001 + n011;
        let k6 = n000 - n100 - n001 + n101;
        let k7 = n100 + n010 + n001 - n000 - n110 - n101 - n011 + n111;

        let axis = |i: usize| trilerp(g.map(|c| c[i]), u, v, w);
        [
            trilerp(n, u, v, w),
            axis(0) + du * (k1 + k4 * v + k6 * w + k7 * v * w),
            axis(1) + dv * (k2 + k4 * u + k5 * w + k7 * u * w),
            axis(2) + dw * (k3 + k5 * v + k6 * u + k7 * u * v),
        ]
    }
}

/// Dot products of the corner gradients with the offsets from each corner.
#[inline]
fn corner_dots([fx, fy, fz]: [f64; 3], g: &[[f64; 3]; 8]) -> [f64; 8] {
    [
        dot_3d(g[0], fx, fy, fz),
        dot_3d(g[1], fx - 1.0, fy, fz),
        dot_3d(g[2], fx, fy - 1.0, fz),
        dot_3d(g[3], fx - 1.0, fy - 1.0, fz),
        dot_3d(g[4], fx, fy, fz - 1.0),
        dot_3d(g[5], fx - 1.0, fy, fz - 1.0),
        dot_3d(g[6], fx, fy - 1.0, fz - 1.0),
        dot_3d(g[7], fx - 1.0, fy - 1.0, fz - 1.0),
    ]
}

#[inline]
fn trilerp(c: [f64; 8], u: f64, v: f64, w: f64) -> f64 {
    noise_lerp(
        noise_lerp(noise_lerp(c[0], c[1], u), noise_lerp(c[2], c[3], u), v),
        noise_lerp(noise_lerp(c[4], c[5], u), noise_lerp(c[6], c[7], u), v),
        w,
    )
}

impl Noise2D for Perlin {
    fn sample_2d(&self, x: f64, z: f64) -> f64 {
        let (x0, fx) = perlin_axis(x, self.origin_x);
        let (z0, fz) = perlin_axis(z, self.origin_z);

        let u = fade(fx);
        let v = fade(fz);

        let a = self.p(x0) + (z0 & 255) as usize;
        let b = self.p(x0.wrapping_add(1)) + (z0 & 255) as usize;

        let n00 = grad_dot_2d(self.perm[a], fx, fz);
        let n10 = grad_dot_2d(self.perm[b], fx - 1.0, fz);
        let n01 = grad_dot_2d(self.perm[a + 1], fx, fz - 1.0);
        let n11 = grad_dot_2d(self.perm[b + 1], fx - 1.0, fz - 1.0);

        // Unit 2D gradients peak at sqrt(0.5); the rescale moves the peak to 1 (within an ulp).
        core::f64::consts::SQRT_2 * noise_lerp(noise_lerp(n00, n10, u), noise_lerp(n01, n11, u), v)
    }
}

impl Noise3D for Perlin {
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64 {
        let (f, g) = self.cell_3d(x, y, z);
        trilerp(corner_dots(f, &g), fade(f[0]), fade(f[1]), fade(f[2]))
    }
}

/// Multi-octave Perlin noise with explicit starting octave and per-octave amplitudes.
#[derive(Debug, Clone)]
pub struct OctavePerlin {
    octaves: Vec<(Perlin, i32, f64)>,
}

impl OctavePerlin {
    /// Builds an octave Perlin stack starting at `first_octave` (e.g. `-7`) with the given
    /// `amplitudes`.
    #[must_use]
    pub fn new(seed: u64, first_octave: i32, amplitudes: &[f64]) -> Self {
        let mut sm = SplitMix64::new(seed);
        let mut octaves = Vec::with_capacity(amplitudes.len());
        // Use a common binary exponent before summing the absolute octave weights.
        let weight_exponent = |i: usize, amplitude: f64| {
            let bits = amplitude.abs().to_bits();
            let raw = (bits >> 52) as i32;
            let exp = if raw == 0 {
                -1011 - bits.leading_zeros().cast_signed()
            } else {
                raw - 1023
            };
            exp.saturating_sub(octave_index(i))
        };
        let largest = amplitudes
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, a)| a.is_finite() && *a != 0.0)
            .map(|(i, a)| weight_exponent(i, a))
            .max()
            .unwrap_or(0);
        let mut amp_sum = 0.0;
        for (i, &amp) in amplitudes.iter().enumerate() {
            let sub_seed = sm.next_u64();
            if !amp.is_finite() {
                continue;
            }
            let index = octave_index(i);
            let weight = float::scale_pow2(amp, (-index).saturating_sub(largest));
            if weight != 0.0 {
                octaves.push((
                    Perlin::new(sub_seed),
                    first_octave.saturating_add(index),
                    weight,
                ));
                amp_sum += weight.abs();
            }
        }
        for (_, _, weight) in &mut octaves {
            *weight /= amp_sum;
        }
        Self { octaves }
    }
}

fn octave_index(i: usize) -> i32 {
    i32::try_from(i).unwrap_or(i32::MAX)
}

// Reduce the scaled coordinate modulo the permutation period before it can overflow.
fn octave_axis(x: f64, exponent: i32) -> f64 {
    if exponent >= 1082 && x.is_finite() {
        // Even the smallest subnormal is then an integer multiple of 256.
        return 0.0;
    }
    let x = if exponent > 0 {
        x % float::pow2i(8 - exponent)
    } else {
        x
    };
    float::scale_pow2(x, exponent)
}

impl OctavePerlin {
    fn sample_2d_with(&self, x: f64, z: f64, axis: impl Fn(f64, i32) -> f64) -> f64 {
        let mut sum = 0.0;
        for (perlin, freq, weight) in &self.octaves {
            sum += perlin.sample_2d(axis(x, *freq), axis(z, *freq)) * *weight;
        }
        sum
    }

    fn sample_3d_with(&self, x: f64, y: f64, z: f64, axis: impl Fn(f64, i32) -> f64) -> f64 {
        let mut sum = 0.0;
        for (perlin, freq, weight) in &self.octaves {
            sum += perlin.sample_3d(axis(x, *freq), axis(y, *freq), axis(z, *freq)) * *weight;
        }
        sum
    }
}

impl Noise2D for OctavePerlin {
    fn sample_2d(&self, x: f64, z: f64) -> f64 {
        self.sample_2d_with(x, z, octave_axis)
    }
}

impl Noise3D for OctavePerlin {
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64 {
        self.sample_3d_with(x, y, z, octave_axis)
    }
}

/// Paired octave Perlin noise sampled at two frequencies (`1.0` and `337 / 331`)
/// to reduce grid alignment artifacts, inspired by Minecraft's double Perlin noise.
#[derive(Debug, Clone)]
pub struct DoublePerlin {
    first: OctavePerlin,
    second: OctavePerlin,
}

const DOUBLE_PERLIN_SECOND_SCALE: f64 = 337.0 / 331.0;

fn second_octave_axis(x: f64, exponent: i32) -> f64 {
    if x.abs() > f64::MAX / DOUBLE_PERLIN_SECOND_SCALE {
        // Move one factor of two into the octave before applying the frequency.
        octave_axis(
            (x * 0.5) * DOUBLE_PERLIN_SECOND_SCALE,
            exponent.saturating_add(1),
        )
    } else {
        octave_axis(x * DOUBLE_PERLIN_SECOND_SCALE, exponent)
    }
}

impl DoublePerlin {
    #[must_use]
    pub fn new(seed: u64, first_octave: i32, amplitudes: &[f64]) -> Self {
        let mut sm = SplitMix64::new(seed);
        let first = OctavePerlin::new(sm.next_u64(), first_octave, amplitudes);
        let second = OctavePerlin::new(sm.next_u64(), first_octave, amplitudes);
        Self { first, second }
    }
}

impl Noise2D for DoublePerlin {
    fn sample_2d(&self, x: f64, z: f64) -> f64 {
        f64::midpoint(
            self.first.sample_2d(x, z),
            self.second.sample_2d_with(x, z, second_octave_axis),
        )
    }
}

impl Noise3D for DoublePerlin {
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64 {
        f64::midpoint(
            self.first.sample_3d(x, y, z),
            self.second.sample_3d_with(x, y, z, second_octave_axis),
        )
    }
}

/// 2D and 3D simplex-lattice gradient noise (Gustavson formulation) returning values in
/// `[-1.0, 1.0]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Simplex {
    seed: u64,
}

impl Simplex {
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self { seed }
    }

    #[inline]
    fn grad_2d(self, gx: i32, gz: i32, dx: f64, dz: f64) -> f64 {
        let h = pos_hash_2d(self.seed, gx, gz);
        grad_dot_2d((h & 7) as u8, dx, dz)
    }

    #[inline]
    fn grad_3d(self, gx: i32, gy: i32, gz: i32, dx: f64, dy: f64, dz: f64) -> f64 {
        let h = pos_hash_3d(self.seed, gx, gy, gz);
        grad_dot_3d((h & 15) as u8, dx, dy, dz)
    }
}

impl Noise2D for Simplex {
    fn sample_2d(&self, x: f64, z: f64) -> f64 {
        // Skew factor F2 = 0.5 * (sqrt(3) - 1), unskew G2 = (3 - sqrt(3)) / 6.
        const F2: f64 = 0.366_025_403_784_438_6;
        const G2: f64 = 0.211_324_865_405_187_13;
        // Conventional amplitude scale adjusted for unit-length 2D gradients.
        const SCALE_2D: f64 = 70.0 * core::f64::consts::SQRT_2;

        let s = (x + z) * F2;
        let (i, u) = lattice_axis(x + s);
        let (j, v) = lattice_axis(z + s);
        let t = (u + v) * G2;
        if !t.is_finite() {
            return f64::NAN;
        }
        let x0 = u - t;
        let z0 = v - t;

        let (i1, j1) = if x0 > z0 { (1, 0) } else { (0, 1) };
        let x1 = x0 - f64::from(i1) + G2;
        let z1 = z0 - f64::from(j1) + G2;
        let x2 = x0 - 1.0 + 2.0 * G2;
        let z2 = z0 - 1.0 + 2.0 * G2;

        let mut total = 0.0;

        let t0 = 0.5 - x0 * x0 - z0 * z0;
        if t0 > 0.0 {
            let t0_2 = t0 * t0;
            total += t0_2 * t0_2 * self.grad_2d(i, j, x0, z0);
        }

        let t1 = 0.5 - x1 * x1 - z1 * z1;
        if t1 > 0.0 {
            let t1_2 = t1 * t1;
            total += t1_2 * t1_2 * self.grad_2d(i.wrapping_add(i1), j.wrapping_add(j1), x1, z1);
        }

        let t2 = 0.5 - x2 * x2 - z2 * z2;
        if t2 > 0.0 {
            let t2_2 = t2 * t2;
            total += t2_2 * t2_2 * self.grad_2d(i.wrapping_add(1), j.wrapping_add(1), x2, z2);
        }

        (total * SCALE_2D).clamp(-1.0, 1.0)
    }
}

impl Noise3D for Simplex {
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64 {
        // Skew factor F3 = 1/3, unskew G3 = 1/6.
        const F3: f64 = 1.0 / 3.0;
        const G3: f64 = 1.0 / 6.0;
        // A skew axis has norm sqrt(2), so a supported vertex differs from
        // the query by at most sqrt(2 * 0.6) along each skew axis.
        const SKEW_RADIUS: f64 = 1.095_445_115_010_332_4;

        let s = (x + y + z) * F3;
        let (i, u) = lattice_axis(x + s);
        let (j, v) = lattice_axis(y + s);
        let (k, w) = lattice_axis(z + s);
        let t = (u + v + w) * G3;
        if !t.is_finite() {
            return f64::NAN;
        }
        let mut total = 0.0;
        // Include vertices across simplex faces while their kernels are positive.
        let offsets = |frac| {
            let first = if frac <= SKEW_RADIUS - 1.0 { -1 } else { 0 };
            let last = if frac >= 2.0 - SKEW_RADIUS { 2 } else { 1 };
            first..=last
        };
        for di in offsets(u) {
            for dj in offsets(v) {
                for dk in offsets(w) {
                    let unskew = f64::from(di + dj + dk) * G3 - t;
                    let dx = u - f64::from(di) + unskew;
                    let dy = v - f64::from(dj) + unskew;
                    let dz = w - f64::from(dk) + unskew;
                    let kernel = 0.6 - dx * dx - dy * dy - dz * dz;
                    if kernel > 0.0 {
                        let square = kernel * kernel;
                        total += square
                            * square
                            * self.grad_3d(
                                i.wrapping_add(di),
                                j.wrapping_add(dj),
                                k.wrapping_add(dk),
                                dx,
                                dy,
                                dz,
                            );
                    }
                }
            }
        }
        (total * 32.0).clamp(-1.0, 1.0)
    }
}

/// Distance metric used for Voronoi / Worley cellular noise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DistanceMetric {
    Euclidean,
    EuclideanSq,
    Manhattan,
    Chebyshev,
}

impl DistanceMetric {
    /// Comparison key that orders like the distance; `Euclidean` is squared until the end.
    #[inline]
    fn key_2d(self, dx: f64, dz: f64) -> f64 {
        match self {
            Self::Euclidean | Self::EuclideanSq => dx * dx + dz * dz,
            Self::Manhattan => dx.abs() + dz.abs(),
            Self::Chebyshev => dx.abs().max(dz.abs()),
        }
    }

    #[inline]
    fn key_3d(self, dx: f64, dy: f64, dz: f64) -> f64 {
        match self {
            Self::Euclidean | Self::EuclideanSq => dx * dx + dy * dy + dz * dz,
            Self::Manhattan => dx.abs() + dy.abs() + dz.abs(),
            Self::Chebyshev => dx.abs().max(dy.abs()).max(dz.abs()),
        }
    }

    #[inline]
    fn key_to_distance(self, key: f64) -> f64 {
        match self {
            Self::Euclidean => float::sqrt(key),
            Self::EuclideanSq | Self::Manhattan | Self::Chebyshev => key,
        }
    }

    /// Neighborhood radius in cells that keeps F1 and F2 exact for any jitter.
    ///
    /// A cell `r + 1` away on one axis must be farther than the own cell and the
    /// adjacent cell on that axis can be. Manhattan in 3D adds up to two more units
    /// on the other axes, so it needs one more ring.
    const fn radius(self, dims: u32) -> i32 {
        match (self, dims) {
            (Self::Chebyshev, _) => 1,
            (Self::Manhattan, 3) => 3,
            _ => 2,
        }
    }
}

/// Hashes for a feature point's x, y and z offsets, derived from its cell hash.
#[inline]
const fn feature_hashes(cell: u64) -> [u64; 3] {
    let second = SplitMix64::mix(cell ^ GOLDEN_RATIO_64);
    [cell, second, SplitMix64::mix(second ^ MIX13_M1)]
}

/// Smallest distance along one axis from local coordinate `frac` to a feature point of the
/// cell at `offset`.
#[inline]
fn axis_gap(offset: i32, frac: f64, jitter: f64) -> f64 {
    let center = f64::from(offset) + 0.5;
    ((center - frac).abs() - 0.5 * jitter).max(0.0)
}

/// Running F1/F2 keys and the winning cell.
struct Nearest<C> {
    f1: f64,
    f2: f64,
    cell_id: u64,
    local: C,
}

impl<C: Copy> Nearest<C> {
    const fn new(local: C) -> Self {
        Self {
            f1: f64::INFINITY,
            f2: f64::INFINITY,
            cell_id: 0,
            local,
        }
    }

    #[inline]
    fn push(&mut self, key: f64, cell_id: u64, local: C) {
        if key < self.f1 {
            self.f2 = self.f1;
            self.f1 = key;
            self.cell_id = cell_id;
            self.local = local;
        } else if key < self.f2 {
            self.f2 = key;
        }
    }
}

/// Detailed result of a 2D Voronoi / Worley cellular query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoronoiSample2D {
    /// Distance to the nearest feature point.
    pub f1: f64,
    /// Distance to the second nearest feature point.
    pub f2: f64,
    /// `f2 - f1`: near `0.0` along cell borders (useful for rivers, biome borders, and cracks).
    pub edge_distance: f64,
    /// Deterministic 64-bit ID of the winning cell.
    pub cell_id: u64,
    /// World-space coordinates `(x, z)` of the winning cell's feature point.
    pub cell_center: (f64, f64),
}

/// Detailed result of a 3D Voronoi / Worley cellular query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoronoiSample3D {
    pub f1: f64,
    pub f2: f64,
    pub edge_distance: f64,
    pub cell_id: u64,
    pub cell_center: (f64, f64, f64),
}

/// Voronoi / Worley cellular noise supporting F1, F2, edge distance, and cell IDs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Voronoi {
    seed: u64,
    jitter: f64,
    metric: DistanceMetric,
}

impl Voronoi {
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self {
            seed,
            jitter: 1.0,
            metric: DistanceMetric::Euclidean,
        }
    }

    /// Sets feature-point jitter in `[0.0, 1.0]` (`0.0` = regular grid, `1.0` = full cell jitter).
    /// NaN keeps the current jitter.
    #[must_use]
    pub const fn with_jitter(mut self, jitter: f64) -> Self {
        if !jitter.is_nan() {
            self.jitter = jitter.clamp(0.0, 1.0);
        }
        self
    }

    #[must_use]
    pub const fn with_metric(mut self, metric: DistanceMetric) -> Self {
        self.metric = metric;
        self
    }

    #[inline]
    fn feature_offset(&self, offset: i32, hash: u64) -> f64 {
        f64::from(offset) + 0.5 + (hash_to_unit_f64(hash) - 0.5) * self.jitter
    }

    /// Full 2D cellular query returning F1, F2, edge distance, cell ID, and cell center.
    #[must_use]
    pub fn query_2d(&self, x: f64, z: f64) -> VoronoiSample2D {
        let (cx, fx) = lattice_axis(x);
        let (cz, fz) = lattice_axis(z);
        if fx.is_nan() || fz.is_nan() {
            return VoronoiSample2D {
                f1: f64::NAN,
                f2: f64::NAN,
                edge_distance: f64::NAN,
                cell_id: 0,
                cell_center: (f64::NAN, f64::NAN),
            };
        }
        let radius = self.metric.radius(2);
        let mut best = Nearest::new((0.0, 0.0));

        // The 3x3 core runs first so outer cells can be skipped by their lower bound.
        for core in [true, false] {
            for oz in -radius..=radius {
                for ox in -radius..=radius {
                    if (ox.abs() <= 1 && oz.abs() <= 1) != core {
                        continue;
                    }
                    let bound = self
                        .metric
                        .key_2d(axis_gap(ox, fx, self.jitter), axis_gap(oz, fz, self.jitter));
                    if bound >= best.f2 {
                        continue;
                    }
                    let h = pos_hash_2d(self.seed, cx.wrapping_add(ox), cz.wrapping_add(oz));
                    let [_, h2, _] = feature_hashes(h);
                    let local_x = self.feature_offset(ox, h);
                    let local_z = self.feature_offset(oz, h2);
                    best.push(
                        self.metric.key_2d(local_x - fx, local_z - fz),
                        h,
                        (local_x, local_z),
                    );
                }
            }
        }

        let f1 = self.metric.key_to_distance(best.f1);
        let f2 = self.metric.key_to_distance(best.f2);
        VoronoiSample2D {
            f1,
            f2,
            edge_distance: (f2 - f1).max(0.0),
            cell_id: best.cell_id,
            cell_center: (
                float::floor(x) + best.local.0,
                float::floor(z) + best.local.1,
            ),
        }
    }

    /// Full 3D cellular query returning F1, F2, edge distance, cell ID, and cell center.
    #[must_use]
    pub fn query_3d(&self, x: f64, y: f64, z: f64) -> VoronoiSample3D {
        let (cx, fx) = lattice_axis(x);
        let (cy, fy) = lattice_axis(y);
        let (cz, fz) = lattice_axis(z);
        if fx.is_nan() || fy.is_nan() || fz.is_nan() {
            return VoronoiSample3D {
                f1: f64::NAN,
                f2: f64::NAN,
                edge_distance: f64::NAN,
                cell_id: 0,
                cell_center: (f64::NAN, f64::NAN, f64::NAN),
            };
        }
        let radius = self.metric.radius(3);
        let mut best = Nearest::new((0.0, 0.0, 0.0));

        for core in [true, false] {
            for oz in -radius..=radius {
                for oy in -radius..=radius {
                    for ox in -radius..=radius {
                        if (ox.abs() <= 1 && oy.abs() <= 1 && oz.abs() <= 1) != core {
                            continue;
                        }
                        let bound = self.metric.key_3d(
                            axis_gap(ox, fx, self.jitter),
                            axis_gap(oy, fy, self.jitter),
                            axis_gap(oz, fz, self.jitter),
                        );
                        if bound >= best.f2 {
                            continue;
                        }
                        let h = pos_hash_3d(
                            self.seed,
                            cx.wrapping_add(ox),
                            cy.wrapping_add(oy),
                            cz.wrapping_add(oz),
                        );
                        let [_, h2, h3] = feature_hashes(h);
                        let local_x = self.feature_offset(ox, h);
                        let local_y = self.feature_offset(oy, h2);
                        let local_z = self.feature_offset(oz, h3);
                        best.push(
                            self.metric.key_3d(local_x - fx, local_y - fy, local_z - fz),
                            h,
                            (local_x, local_y, local_z),
                        );
                    }
                }
            }
        }

        let f1 = self.metric.key_to_distance(best.f1);
        let f2 = self.metric.key_to_distance(best.f2);
        VoronoiSample3D {
            f1,
            f2,
            edge_distance: (f2 - f1).max(0.0),
            cell_id: best.cell_id,
            cell_center: (
                float::floor(x) + best.local.0,
                float::floor(y) + best.local.1,
                float::floor(z) + best.local.2,
            ),
        }
    }
}

impl Noise2D for Voronoi {
    fn sample_2d(&self, x: f64, z: f64) -> f64 {
        self.query_2d(x, z).f1
    }
}

impl Noise3D for Voronoi {
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64 {
        self.query_3d(x, y, z).f1
    }
}

/// Widens `epsilon` to at least 64 ulps of `magnitude` so `coord ± epsilon` stays distinct
/// from `coord`.
#[inline]
fn curl_step(epsilon: f64, magnitude: f64) -> f64 {
    epsilon.max(magnitude * (64.0 * f64::EPSILON))
}

/// Centered-difference curl of a scalar potential.
///
/// For a fixed step its matching discrete divergence vanishes in exact arithmetic. The step
/// grows past `epsilon` to 64 ulps of the largest coordinate so the samples stay distinct.
#[derive(Debug, Clone, Copy)]
pub struct Curl2D<N> {
    source: N,
    epsilon: f64,
}

impl<N> Curl2D<N> {
    #[must_use]
    pub const fn new(source: N) -> Self {
        Self {
            source,
            epsilon: 1e-3,
        }
    }

    #[must_use]
    pub const fn with_epsilon(mut self, epsilon: f64) -> Self {
        self.epsilon = epsilon.abs().max(f64::EPSILON);
        self
    }
}

impl<N: Noise2D> Curl2D<N> {
    /// Approximates the 2D curl vector `(dN/dz, -dN/dx)`.
    #[must_use]
    pub fn sample(&self, x: f64, z: f64) -> (f64, f64) {
        let e = curl_step(self.epsilon, x.abs().max(z.abs()));
        let inv = 0.5 / e;
        let dndz = (self.source.sample_2d(x, z + e) - self.source.sample_2d(x, z - e)) * inv;
        let dndx = (self.source.sample_2d(x + e, z) - self.source.sample_2d(x - e, z)) * inv;
        (dndz, -dndx)
    }
}

/// Centered-difference curl of three offset potentials.
///
/// For a fixed step its matching discrete divergence vanishes in exact arithmetic. The step
/// grows past `epsilon` to 64 ulps of the largest coordinate so the samples stay distinct.
#[derive(Debug, Clone, Copy)]
pub struct Curl3D<N> {
    source: N,
    epsilon: f64,
}

impl<N> Curl3D<N> {
    #[must_use]
    pub const fn new(source: N) -> Self {
        Self {
            source,
            epsilon: 1e-3,
        }
    }

    #[must_use]
    pub const fn with_epsilon(mut self, epsilon: f64) -> Self {
        self.epsilon = epsilon.abs().max(f64::EPSILON);
        self
    }
}

impl<N: Noise3D> Curl3D<N> {
    /// Approximates the 3D curl vector `(dPz/dy - dPy/dz, dPx/dz - dPz/dx, dPy/dx - dPx/dy)`.
    #[must_use]
    pub fn sample(&self, x: f64, y: f64, z: f64) -> (f64, f64, f64) {
        // Large irrational offsets decorrelate the three potential components.
        const OY_X: f64 = 31.415_926_535_897_93;
        const OY_Y: f64 = 17.320_508_075_688_77;
        const OY_Z: f64 = 27.182_818_284_590_45;
        const OZ_X: f64 = -47.123_889_803_846_9;
        const OZ_Y: f64 = 61.803_398_874_989_49;
        const OZ_Z: f64 = -14.142_135_623_730_95;

        // OZ_Y is the largest potential offset.
        let e = curl_step(self.epsilon, x.abs().max(y.abs()).max(z.abs()) + OZ_Y);
        let inv = 0.5 / e;

        let dpz_dy = (self.source.sample_3d(x + OZ_X, y + OZ_Y + e, z + OZ_Z)
            - self.source.sample_3d(x + OZ_X, y + OZ_Y - e, z + OZ_Z))
            * inv;
        let dpy_dz = (self.source.sample_3d(x + OY_X, y + OY_Y, z + OY_Z + e)
            - self.source.sample_3d(x + OY_X, y + OY_Y, z + OY_Z - e))
            * inv;

        let dpx_dz =
            (self.source.sample_3d(x, y, z + e) - self.source.sample_3d(x, y, z - e)) * inv;
        let dpz_dx = (self.source.sample_3d(x + OZ_X + e, y + OZ_Y, z + OZ_Z)
            - self.source.sample_3d(x + OZ_X - e, y + OZ_Y, z + OZ_Z))
            * inv;

        let dpy_dx = (self.source.sample_3d(x + OY_X + e, y + OY_Y, z + OY_Z)
            - self.source.sample_3d(x + OY_X - e, y + OY_Y, z + OY_Z))
            * inv;
        let dpx_dy =
            (self.source.sample_3d(x, y + e, z) - self.source.sample_3d(x, y - e, z)) * inv;

        (dpz_dy - dpy_dz, dpx_dz - dpz_dx, dpy_dx - dpx_dy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perlin_analytical_gradient_matches_finite_difference() {
        let perlin = Perlin::new(98765);
        for (x, y, z) in [
            (12.37, -4.81, 33.19),
            (-100.25, 0.13, -0.87),
            (0.01, 0.99, 0.5),
        ] {
            let [val, dx, dy, dz] = perlin.sample_3d_with_grad(x, y, z);
            assert_eq!(val.to_bits(), perlin.sample_3d(x, y, z).to_bits());

            let eps = 1e-6;
            let fdx =
                (perlin.sample_3d(x + eps, y, z) - perlin.sample_3d(x - eps, y, z)) / (2.0 * eps);
            let fdy =
                (perlin.sample_3d(x, y + eps, z) - perlin.sample_3d(x, y - eps, z)) / (2.0 * eps);
            let fdz =
                (perlin.sample_3d(x, y, z + eps) - perlin.sample_3d(x, y, z - eps)) / (2.0 * eps);
            assert!((dx - fdx).abs() < 1e-5, "dx mismatch: {dx} vs {fdx}");
            assert!((dy - fdy).abs() < 1e-5, "dy mismatch: {dy} vs {fdy}");
            assert!((dz - fdz).abs() < 1e-5, "dz mismatch: {dz} vs {fdz}");
        }

        // Large coordinates stay finite and continuous.
        let big = 1.0e10;
        let v1 = perlin.sample_2d(big, -big);
        let v2 = perlin.sample_2d(big + 1e-4, -big);
        assert!(v1.is_finite() && v2.is_finite());
        assert!((v1 - v2).abs() < 1e-2);
    }

    #[test]
    fn perlin_2d_spans_the_unit_range() {
        let perlin = Perlin::new(5);
        let mut peak = 0.0f64;
        for gx in 0..400 {
            for gz in 0..400 {
                let v = perlin.sample_2d(f64::from(gx) * 0.173, f64::from(gz) * 0.173);
                assert!(v.abs() <= 1.0 + f64::EPSILON);
                peak = peak.max(v.abs());
            }
        }
        assert!(peak > 0.9, "2D Perlin peak too low: {peak}");
    }

    #[test]
    fn double_perlin_preserves_period_at_extreme_coordinates() {
        let noise = DoublePerlin::new(1, -2, &[1.0]);
        assert_eq!(noise.sample_2d(f64::MAX, 0.5), noise.sample_2d(0.0, 0.5));
        assert_eq!(
            noise.sample_3d(0.5, -f64::MAX, 0.0),
            noise.sample_3d(0.5, 0.0, 0.0)
        );
    }

    #[test]
    fn octave_and_double_perlin_handle_empty_and_negative_amplitudes() {
        let empty = OctavePerlin::new(1, -4, &[]);
        assert_eq!(empty.sample_2d(1.2, 3.4), 0.0);
        assert_eq!(empty.sample_3d(1.2, 2.3, 3.4), 0.0);

        let oct = OctavePerlin::new(55, -3, &[1.0, 0.0, -0.5, 0.25]);
        let dbl = DoublePerlin::new(55, -3, &[1.0, 0.5, 0.25]);
        for gx in -8..=8 {
            for gz in -8..=8 {
                let x = f64::from(gx) * 1.7;
                let z = f64::from(gz) * 1.7;
                for v in [
                    oct.sample_2d(x, z),
                    oct.sample_3d(x, 0.5, z),
                    dbl.sample_2d(x, z),
                    dbl.sample_3d(x, 0.5, z),
                ] {
                    assert!(v.abs() < 1.04, "octave stack out of range: {v}");
                }
            }
        }
    }

    #[test]
    fn simplex_3d_is_continuous_across_simplex_face_and_stays_unclamped() {
        // Crossing x == y at (1/3, 1/3, -1/12) jumps when only the enclosing simplex is summed.
        let simplex0 = Simplex::new(0);
        let eps = 1e-7;
        let a = simplex0.sample_3d(1.0 / 3.0 - eps, 1.0 / 3.0 + eps, -1.0 / 12.0);
        let b = simplex0.sample_3d(1.0 / 3.0 + eps, 1.0 / 3.0 - eps, -1.0 / 12.0);
        assert!((a - b).abs() < 1e-5, "3D simplex discontinuity: {a} vs {b}");

        // A clamped sample would read exactly +-1.0.
        let simplex = Simplex::new(202);
        let mut min_2d = f64::INFINITY;
        let mut max_2d = f64::NEG_INFINITY;
        for gx in -40..=40 {
            for gz in -40..=40 {
                let x = f64::from(gx) * 0.23;
                let z = f64::from(gz) * 0.23;
                let v2 = simplex.sample_2d(x, z);
                let v3 = simplex.sample_3d(x, 0.31, z);
                assert!(v2.abs() < 1.0 && v3.abs() < 1.0);
                min_2d = min_2d.min(v2);
                max_2d = max_2d.max(v2);
            }
        }
        assert!(
            min_2d < -0.75 && max_2d > 0.75,
            "2D simplex range too narrow"
        );
    }

    const METRICS: [DistanceMetric; 4] = [
        DistanceMetric::Euclidean,
        DistanceMetric::EuclideanSq,
        DistanceMetric::Manhattan,
        DistanceMetric::Chebyshev,
    ];

    fn brute_force_f1_f2(
        metric: DistanceMetric,
        candidates: impl Iterator<Item = f64>,
    ) -> (f64, f64) {
        let (mut f1, mut f2) = (f64::INFINITY, f64::INFINITY);
        for key in candidates {
            if key < f1 {
                f2 = f1;
                f1 = key;
            } else if key < f2 {
                f2 = key;
            }
        }
        (metric.key_to_distance(f1), metric.key_to_distance(f2))
    }

    #[test]
    fn voronoi_matches_brute_force_over_wide_neighborhood() {
        const WIDE: i32 = 4;
        let mut rng = crate::rng::Xoroshiro128::from_seed(3);
        for metric in METRICS {
            for jitter in [1.0, 0.6] {
                let v = Voronoi::new(10671).with_jitter(jitter).with_metric(metric);
                for _ in 0..300 {
                    let x = rng.next_f64() * 64.0 - 32.0;
                    let y = rng.next_f64() * 64.0 - 32.0;
                    let z = rng.next_f64() * 64.0 - 32.0;

                    let got = v.query_2d(x, z);
                    let ((cx, _), (cz, _)) = (lattice_axis(x), lattice_axis(z));
                    let (want1, want2) = brute_force_f1_f2(
                        metric,
                        (-WIDE..=WIDE)
                            .flat_map(|oz| (-WIDE..=WIDE).map(move |ox| (ox, oz)))
                            .map(|(ox, oz)| {
                                let h = pos_hash_2d(10671, cx + ox, cz + oz);
                                let [_, h2, _] = feature_hashes(h);
                                metric.key_2d(
                                    f64::from(cx) + v.feature_offset(ox, h) - x,
                                    f64::from(cz) + v.feature_offset(oz, h2) - z,
                                )
                            }),
                    );
                    assert!(
                        (got.f1 - want1).abs() < 1e-9,
                        "2D {metric:?} f1 at ({x}, {z})"
                    );
                    assert!(
                        (got.f2 - want2).abs() < 1e-9,
                        "2D {metric:?} f2 at ({x}, {z})"
                    );

                    let got = v.query_3d(x, y, z);
                    let (cy, _) = lattice_axis(y);
                    let (want1, want2) = brute_force_f1_f2(
                        metric,
                        (-WIDE..=WIDE)
                            .flat_map(|oz| (-WIDE..=WIDE).map(move |oy| (oy, oz)))
                            .flat_map(|(oy, oz)| (-WIDE..=WIDE).map(move |ox| (ox, oy, oz)))
                            .map(|(ox, oy, oz)| {
                                let h = pos_hash_3d(10671, cx + ox, cy + oy, cz + oz);
                                let [_, h2, h3] = feature_hashes(h);
                                metric.key_3d(
                                    f64::from(cx) + v.feature_offset(ox, h) - x,
                                    f64::from(cy) + v.feature_offset(oy, h2) - y,
                                    f64::from(cz) + v.feature_offset(oz, h3) - z,
                                )
                            }),
                    );
                    assert!(
                        (got.f1 - want1).abs() < 1e-9,
                        "3D {metric:?} f1 at ({x}, {y}, {z})"
                    );
                    assert!(
                        (got.f2 - want2).abs() < 1e-9,
                        "3D {metric:?} f2 at ({x}, {y}, {z})"
                    );
                }
            }
        }

        let nan = Voronoi::new(1).query_3d(f64::NAN, 0.0, 0.0);
        assert!(nan.f1.is_nan() && nan.f2.is_nan() && nan.edge_distance.is_nan());
        assert!(Voronoi::new(1).sample_2d(0.0, f64::INFINITY).is_nan());

        let reg = Voronoi::new(1).with_jitter(0.0).query_2d(0.5, 0.5);
        assert!(reg.f1.abs() < 1e-12);
        assert!((reg.f2 - 1.0).abs() < 1e-12);
        assert_eq!(reg.cell_center, (0.5, 0.5));
    }

    #[test]
    fn curl_2d_and_3d_are_divergence_free_and_epsilon_safe() {
        let perlin = Perlin::new(101);
        let h = 1e-4;

        let curl2 = Curl2D::new(&perlin).with_epsilon(h);
        let (cx_p, _) = curl2.sample(2.3 + h, -1.7);
        let (cx_m, _) = curl2.sample(2.3 - h, -1.7);
        let (_, cz_p) = curl2.sample(2.3, -1.7 + h);
        let (_, cz_m) = curl2.sample(2.3, -1.7 - h);
        let div2 = (cx_p - cx_m) / (2.0 * h) + (cz_p - cz_m) / (2.0 * h);
        assert!(div2.abs() < 1e-6, "2D curl divergence too large: {div2}");

        let curl3 = Curl3D::new(&perlin).with_epsilon(h);
        let (ux_p, _, _) = curl3.sample(1.1 + h, -2.2, 3.3);
        let (ux_m, _, _) = curl3.sample(1.1 - h, -2.2, 3.3);
        let (_, uy_p, _) = curl3.sample(1.1, -2.2 + h, 3.3);
        let (_, uy_m, _) = curl3.sample(1.1, -2.2 - h, 3.3);
        let (_, _, uz_p) = curl3.sample(1.1, -2.2, 3.3 + h);
        let (_, _, uz_m) = curl3.sample(1.1, -2.2, 3.3 - h);
        let div3 =
            (ux_p - ux_m) / (2.0 * h) + (uy_p - uy_m) / (2.0 * h) + (uz_p - uz_m) / (2.0 * h);
        assert!(div3.abs() < 1e-5, "3D curl divergence too large: {div3}");

        let safe2 = Curl2D::new(&perlin).with_epsilon(0.0).sample(1.0, 2.0);
        assert!(safe2.0.is_finite() && safe2.1.is_finite());
        let safe3 = Curl3D::new(&perlin)
            .with_epsilon(-1.0)
            .sample(1.0, 2.0, 3.0);
        assert!(safe3.0.is_finite() && safe3.1.is_finite() && safe3.2.is_finite());
    }

    #[test]
    fn curl_step_widens_where_the_default_step_rounds_away() {
        // 2^44 is a multiple of the 256-cell Perlin period. One ulp there is 2^-8, so the
        // default 1e-3 step would vanish, and 64 ulps of 2^44 is exactly 0.25.
        const FAR: f64 = 17_592_186_044_416.0;
        assert_eq!(FAR + 1e-3, FAR);

        let perlin = Perlin::new(101);
        for z in [0.75, -3.5, 12.25] {
            let far = Curl2D::new(&perlin).sample(FAR, z);
            let near = Curl2D::new(&perlin).with_epsilon(0.25).sample(0.0, z);
            assert_eq!(
                far, near,
                "far curl differs from its periodic twin at z={z}"
            );
            assert!(far.0 != 0.0 && far.1 != 0.0);
        }
    }
}
