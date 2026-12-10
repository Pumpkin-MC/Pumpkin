//! Fractal noise combinators, domain warping, and terracing.

use crate::float;
use crate::noise::{Noise2D, Noise3D};

#[inline]
const fn scale_coord(coord: f64, freq: f64) -> f64 {
    if coord == 0.0 && !freq.is_nan() {
        0.0
    } else {
        coord * freq
    }
}

/// Geometrically weighted sum divided by the sum of absolute amplitudes.
fn octave_sum(octaves: u32, lacunarity: f64, gain: f64, mut signal: impl FnMut(f64) -> f64) -> f64 {
    let mut freq = 1.0;
    let mut amp = 1.0;
    let mut sum = 0.0;
    let mut mass = 0.0;
    let growing = gain.abs() > 1.0;
    let multiplier = if growing { gain.signum() } else { gain };

    for _ in 0..octaves {
        if amp == 0.0 {
            break;
        }
        // For growing amplitudes, measure accumulated weights in units of the current octave.
        if growing {
            sum /= gain.abs();
            mass /= gain.abs();
        }
        sum += signal(freq) * amp;
        mass += amp.abs();
        freq *= lacunarity;
        amp *= multiplier;
    }
    if mass == 0.0 { 0.0 } else { sum / mass }
}

/// Standard fractional Brownian motion (fBm) normalized to approximately `[-1.0, 1.0]`.
#[derive(Debug, Clone, Copy)]
pub struct Fbm<N> {
    source: N,
    octaves: u32,
    lacunarity: f64,
    gain: f64,
}

impl<N> Fbm<N> {
    #[must_use]
    pub const fn new(source: N, octaves: u32) -> Self {
        Self {
            source,
            octaves,
            lacunarity: 2.0,
            gain: 0.5,
        }
    }

    #[must_use]
    pub const fn with_lacunarity(mut self, lacunarity: f64) -> Self {
        self.lacunarity = lacunarity;
        self
    }

    #[must_use]
    pub const fn with_gain(mut self, gain: f64) -> Self {
        self.gain = gain;
        self
    }
}

impl<N: Noise2D> Noise2D for Fbm<N> {
    fn sample_2d(&self, x: f64, z: f64) -> f64 {
        octave_sum(self.octaves, self.lacunarity, self.gain, |freq| {
            self.source
                .sample_2d(scale_coord(x, freq), scale_coord(z, freq))
        })
    }
}

impl<N: Noise3D> Noise3D for Fbm<N> {
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64 {
        octave_sum(self.octaves, self.lacunarity, self.gain, |freq| {
            self.source.sample_3d(
                scale_coord(x, freq),
                scale_coord(y, freq),
                scale_coord(z, freq),
            )
        })
    }
}

/// Ridged multifractal noise producing sharp mountain crests in `[0.0, 1.0]`.
#[derive(Debug, Clone, Copy)]
pub struct Ridged<N> {
    source: N,
    octaves: u32,
    lacunarity: f64,
    gain: f64,
    weight_strength: f64,
}

impl<N> Ridged<N> {
    #[must_use]
    pub const fn new(source: N, octaves: u32) -> Self {
        Self {
            source,
            octaves,
            lacunarity: 2.0,
            gain: 0.5,
            weight_strength: 2.0,
        }
    }

    #[must_use]
    pub const fn with_lacunarity(mut self, lacunarity: f64) -> Self {
        self.lacunarity = lacunarity;
        self
    }

    /// Uses the gain magnitude to keep all ridge weights nonnegative.
    #[must_use]
    pub const fn with_gain(mut self, gain: f64) -> Self {
        self.gain = gain.abs();
        self
    }

    #[must_use]
    pub const fn with_weight_strength(mut self, weight_strength: f64) -> Self {
        self.weight_strength = weight_strength;
        self
    }

    fn ridge(&self, sample: f64, weight: &mut f64) -> f64 {
        let ridge = 1.0 - sample.abs().clamp(0.0, 1.0);
        let signal = ridge * ridge * *weight;
        *weight = (signal * self.weight_strength).clamp(0.0, 1.0);
        signal
    }
}

impl<N: Noise2D> Noise2D for Ridged<N> {
    fn sample_2d(&self, x: f64, z: f64) -> f64 {
        let mut weight = 1.0;
        octave_sum(self.octaves, self.lacunarity, self.gain, |freq| {
            self.ridge(
                self.source
                    .sample_2d(scale_coord(x, freq), scale_coord(z, freq)),
                &mut weight,
            )
        })
    }
}

impl<N: Noise3D> Noise3D for Ridged<N> {
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64 {
        let mut weight = 1.0;
        octave_sum(self.octaves, self.lacunarity, self.gain, |freq| {
            self.ridge(
                self.source.sample_3d(
                    scale_coord(x, freq),
                    scale_coord(y, freq),
                    scale_coord(z, freq),
                ),
                &mut weight,
            )
        })
    }
}

/// Billow fractal noise (`2 * |n| - 1`) producing puffy hills and cloud-like mounds.
#[derive(Debug, Clone, Copy)]
pub struct Billow<N> {
    source: N,
    octaves: u32,
    lacunarity: f64,
    gain: f64,
}

impl<N> Billow<N> {
    #[must_use]
    pub const fn new(source: N, octaves: u32) -> Self {
        Self {
            source,
            octaves,
            lacunarity: 2.0,
            gain: 0.5,
        }
    }

    #[must_use]
    pub const fn with_lacunarity(mut self, lacunarity: f64) -> Self {
        self.lacunarity = lacunarity;
        self
    }

    #[must_use]
    pub const fn with_gain(mut self, gain: f64) -> Self {
        self.gain = gain;
        self
    }
}

impl<N: Noise2D> Noise2D for Billow<N> {
    fn sample_2d(&self, x: f64, z: f64) -> f64 {
        octave_sum(self.octaves, self.lacunarity, self.gain, |freq| {
            self.source
                .sample_2d(scale_coord(x, freq), scale_coord(z, freq))
                .abs()
                * 2.0
                - 1.0
        })
    }
}

impl<N: Noise3D> Noise3D for Billow<N> {
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64 {
        octave_sum(self.octaves, self.lacunarity, self.gain, |freq| {
            self.source
                .sample_3d(
                    scale_coord(x, freq),
                    scale_coord(y, freq),
                    scale_coord(z, freq),
                )
                .abs()
                * 2.0
                - 1.0
        })
    }
}

/// Ping-pong fractal noise producing banded strata and terraced contour rings.
#[derive(Debug, Clone, Copy)]
pub struct PingPong<N> {
    source: N,
    octaves: u32,
    lacunarity: f64,
    gain: f64,
    strength: f64,
}

impl<N> PingPong<N> {
    #[must_use]
    pub const fn new(source: N, octaves: u32) -> Self {
        Self {
            source,
            octaves,
            lacunarity: 2.0,
            gain: 0.5,
            strength: 2.0,
        }
    }

    #[must_use]
    pub const fn with_lacunarity(mut self, lacunarity: f64) -> Self {
        self.lacunarity = lacunarity;
        self
    }

    #[must_use]
    pub const fn with_gain(mut self, gain: f64) -> Self {
        self.gain = gain;
        self
    }

    #[must_use]
    pub const fn with_strength(mut self, strength: f64) -> Self {
        self.strength = strength;
        self
    }

    #[inline]
    fn ping_pong(t: f64) -> f64 {
        let r = t - float::floor(t * 0.5) * 2.0;
        if r > 1.0 { 2.0 - r } else { r }
    }
}

impl<N: Noise2D> Noise2D for PingPong<N> {
    fn sample_2d(&self, x: f64, z: f64) -> f64 {
        octave_sum(self.octaves, self.lacunarity, self.gain, |freq| {
            let v = (1.0
                + self
                    .source
                    .sample_2d(scale_coord(x, freq), scale_coord(z, freq)))
                * self.strength;
            Self::ping_pong(v) * 2.0 - 1.0
        })
    }
}

impl<N: Noise3D> Noise3D for PingPong<N> {
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64 {
        octave_sum(self.octaves, self.lacunarity, self.gain, |freq| {
            let v =
                (1.0 + self.source.sample_3d(
                    scale_coord(x, freq),
                    scale_coord(y, freq),
                    scale_coord(z, freq),
                )) * self.strength;
            Self::ping_pong(v) * 2.0 - 1.0
        })
    }
}

/// 2D domain-warped noise: shifts `(x, z)` using a warp field before sampling `source`.
#[derive(Debug, Clone, Copy)]
pub struct DomainWarp2D<S, W> {
    source: S,
    warp: W,
    amplitude: f64,
    frequency: f64,
}

impl<S, W> DomainWarp2D<S, W> {
    #[must_use]
    pub const fn new(source: S, warp: W, amplitude: f64, frequency: f64) -> Self {
        Self {
            source,
            warp,
            amplitude,
            frequency,
        }
    }
}

impl<S: Noise2D, W: Noise2D> Noise2D for DomainWarp2D<S, W> {
    fn sample_2d(&self, x: f64, z: f64) -> f64 {
        if self.amplitude == 0.0 {
            return self.source.sample_2d(x, z);
        }
        let wx = self.warp.sample_2d(x * self.frequency, z * self.frequency) * self.amplitude;
        let wz = self
            .warp
            .sample_2d(x * self.frequency + 5.2, z * self.frequency + 1.3)
            * self.amplitude;
        self.source.sample_2d(x + wx, z + wz)
    }
}

/// 3D domain-warped noise: shifts `(x, y, z)` using a warp field before sampling `source`.
#[derive(Debug, Clone, Copy)]
pub struct DomainWarp3D<S, W> {
    source: S,
    warp: W,
    amplitude: f64,
    frequency: f64,
}

impl<S, W> DomainWarp3D<S, W> {
    #[must_use]
    pub const fn new(source: S, warp: W, amplitude: f64, frequency: f64) -> Self {
        Self {
            source,
            warp,
            amplitude,
            frequency,
        }
    }
}

impl<S: Noise3D, W: Noise3D> Noise3D for DomainWarp3D<S, W> {
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64 {
        if self.amplitude == 0.0 {
            return self.source.sample_3d(x, y, z);
        }
        let f = self.frequency;
        let wx = self.warp.sample_3d(x * f, y * f, z * f) * self.amplitude;
        let wy = self.warp.sample_3d(x * f + 5.2, y * f + 1.3, z * f + 2.8) * self.amplitude;
        let wz = self.warp.sample_3d(x * f - 3.7, y * f + 8.1, z * f - 4.6) * self.amplitude;
        self.source.sample_3d(x + wx, y + wy, z + wz)
    }
}

/// Quantizes a noise source into discrete terraces (mesa/badlands steps) with controllable
/// smoothness.
#[derive(Debug, Clone, Copy)]
pub struct Terrace<N> {
    source: N,
    steps: f64,
    smoothness: f64,
}

impl<N> Terrace<N> {
    /// `steps`: number of terrace levels per unit. Nonintegral counts can extend the source range.
    /// Nonpositive or nonfinite counts pass the source through.
    /// `smoothness`: `0.0` for sharp steps, up to `1.0` for a smoothstep S-curve across each step.
    /// NaN is treated as `0.0`.
    #[must_use]
    pub const fn new(source: N, steps: f64, smoothness: f64) -> Self {
        Self {
            source,
            steps,
            smoothness: if smoothness.is_nan() {
                0.0
            } else {
                smoothness.clamp(0.0, 1.0)
            },
        }
    }

    #[inline]
    fn shape(&self, value: f64) -> f64 {
        if !(self.steps > 0.0 && self.steps.is_finite()) {
            return value;
        }
        let scaled = value * self.steps;
        // Beyond this range a binary64 coordinate has no fractional terrace position.
        if scaled.abs() >= (1u64 << 53) as f64 {
            return value;
        }
        let base = float::floor(scaled);
        let frac = scaled - base;
        let shaped = if self.smoothness == 0.0 {
            0.0
        } else {
            let t = (1.0 - (1.0 - frac) / self.smoothness).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        (base + shaped) / self.steps
    }
}

impl<N: Noise2D> Noise2D for Terrace<N> {
    fn sample_2d(&self, x: f64, z: f64) -> f64 {
        self.shape(self.source.sample_2d(x, z))
    }
}

impl<N: Noise3D> Noise3D for Terrace<N> {
    fn sample_3d(&self, x: f64, y: f64, z: f64) -> f64 {
        self.shape(self.source.sample_3d(x, y, z))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::noise::{Perlin, ValueNoise};

    #[test]
    fn fractals_and_warping_handle_zero_octaves_negative_gain_and_negative_inputs() {
        let perlin = Perlin::new(77);
        let value = ValueNoise::new(88);

        assert_eq!(Fbm::new(&perlin, 0).sample_2d(1.0, 2.0), 0.0);
        assert_eq!(Ridged::new(&perlin, 0).sample_3d(1.0, 2.0, 3.0), 0.0);
        assert_eq!(Billow::new(&perlin, 0).sample_2d(1.0, 2.0), 0.0);
        assert_eq!(PingPong::new(&perlin, 0).sample_3d(1.0, 2.0, 3.0), 0.0);

        let fbm_neg = Fbm::new(&value, 4).with_gain(-0.5);
        // 3^700 would overflow without the rescale in `octave_sum`.
        let fbm_growing = Fbm::new(&value, 700).with_lacunarity(1.0).with_gain(3.0);
        let billow = Billow::new(&value, 4).with_gain(-0.5);
        let ridged = Ridged::new(&perlin, 4);
        let ping_pong = PingPong::new(&perlin, 3);

        for gx in -10..=10 {
            let x = f64::from(gx) * 0.43;
            let z = -x * 0.7;
            assert!((-1.0..=1.0).contains(&fbm_neg.sample_2d(x, z)));
            assert!((-1.0..=1.0).contains(&fbm_growing.sample_2d(x, z)));
            assert!((-1.0..=1.0).contains(&billow.sample_2d(x, z)));
            assert!((0.0..=1.0).contains(&ridged.sample_2d(x, z)));
            assert!((-1.0..=1.0).contains(&ping_pong.sample_2d(x, z)));
        }

        let warp2 = DomainWarp2D::new(&perlin, &value, 0.0, 1.0);
        assert_eq!(warp2.sample_2d(1.5, -2.5), perlin.sample_2d(1.5, -2.5));
        let warp3 = DomainWarp3D::new(&perlin, &value, 0.0, 1.0);
        assert_eq!(
            warp3.sample_3d(1.5, 0.5, -2.5),
            perlin.sample_3d(1.5, 0.5, -2.5)
        );
        let zero_extreme = DomainWarp2D::new(&perlin, &value, 0.0, f64::MAX);
        assert_eq!(zero_extreme.sample_2d(2.0, 0.0), perlin.sample_2d(2.0, 0.0));
        assert!(Fbm::new(&perlin, 1025).sample_2d(0.0, 0.0).is_finite());
    }

    #[test]
    fn terrace_steps_and_degenerate_parameters() {
        let perlin = Perlin::new(77);
        let sharp = Terrace::new(&perlin, 4.0, 0.0);
        let nan_smooth = Terrace::new(&perlin, 4.0, f64::NAN);
        for gx in -10..=10 {
            let x = f64::from(gx) * 0.43;
            let v = sharp.sample_2d(x, 0.3);
            assert_eq!(
                (v * 4.0) - float::floor(v * 4.0),
                0.0,
                "sharp terrace off a step: {v}"
            );
            assert_eq!(nan_smooth.sample_2d(x, 0.3), v);
        }

        for steps in [0.0, -2.0, f64::NAN, f64::INFINITY] {
            let pass = Terrace::new(&perlin, steps, 0.5);
            assert_eq!(pass.sample_2d(0.7, 1.9), perlin.sample_2d(0.7, 1.9));
        }
    }
}
