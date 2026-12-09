//! Pure-Rust deterministic math, noise, spline, SDF, and chunk-grid utilities
//! for Pumpkin worldgen workers.
//!
//! Supports both `std` (default, zero external dependencies) and `no_std` + `alloc`
//! via `--no-default-features --features libm`.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

mod float;
pub mod fractal;
pub mod grid;
pub mod noise;
pub mod rng;
pub mod sdf;
pub mod shaping;

/// Commonly used types and traits for procedural terrain generation.
pub mod prelude {
    pub use crate::fractal::{Billow, DomainWarp2D, DomainWarp3D, Fbm, PingPong, Ridged, Terrace};
    pub use crate::grid::{
        BilinearGrid2D, TrilinearCellGrid3D, heightmap_curvature, heightmap_slope,
    };
    pub use crate::noise::{
        Curl2D, Curl3D, DistanceMetric, DoublePerlin, Noise2D, Noise3D, OctavePerlin, Perlin,
        Simplex, ValueNoise, Voronoi, VoronoiSample2D, VoronoiSample3D,
    };
    pub use crate::rng::{
        ChunkRng, LegacyRand, SplitMix64, WeightedTable, Xoroshiro128, hash_to_unit_f32,
        hash_to_unit_f64, pos_hash_2d, pos_hash_3d,
    };
    pub use crate::sdf::{
        Vec3, op_intersect, op_smooth_intersect, op_smooth_subtract, op_smooth_union, op_subtract,
        op_union, sd_box, sd_capsule, sd_cone, sd_cylinder, sd_ellipsoid, sd_sphere, sd_torus,
    };
    pub use crate::shaping::{
        CatmullRomSpline, CubicHermiteSpline, HermitePoint, MonotoneCubicSpline, PiecewiseLinear,
        bias, gain, lerp, logistic_stretch, remap, remap_clamped, sigmoid, smootherstep,
        smoothstep,
    };
}

#[cfg(test)]
mod tests {
    use crate::prelude::*;

    #[test]
    fn c_header_golden_vectors() {
        // Bit patterns printed by crates/pumpkin-worldgen-api/include/pumpkin_worldgen_math.h.
        // .github/scripts/worldgen_header_parity.sh compares a much larger set in CI.
        let mut xoro = Xoroshiro128::from_seed(0x1234_5678_9ABC_DEF0);
        assert_eq!(xoro.next_u64(), 8_158_243_457_423_347_947);
        assert_eq!(xoro.next_u64(), 5_232_595_719_026_988_595);
        assert_eq!(
            pos_hash_2d(0xCAFE_BABE, -42, 1337),
            12_924_141_817_072_385_573
        );
        assert_eq!(
            pos_hash_3d(0xCAFE_BABE, -42, 64, 1337),
            183_524_645_549_146_255
        );

        let perlin = Perlin::new(42);
        let cases: [([f64; 3], [u64; 6]); 3] = [
            (
                [1.25, 0.75, -3.5],
                [
                    0xbfd3_22d4_8246_3580,
                    0x3fce_4036_8ff8_470d,
                    0xbfbf_fdd4_e518_1d96,
                    0x3fb8_20d2_73f0_74e2,
                    0x3fe5_2a24_efef_8c84,
                    0x3fe5_2a24_efef_8c84,
                ],
            ),
            (
                [1e6 + 0.3, -17.2, 7.7],
                [
                    0x3fb8_b953_7275_f321,
                    0x3fba_2db1_1511_9287,
                    0x3fb2_4ade_581f_f095,
                    0x3fcd_48c1_223d_50a2,
                    0x3fe8_f5d7_a054_fea7,
                    0x3fe8_f5d7_a054_fea7,
                ],
            ),
            (
                [1e10 + 0.5, -3e9, 0.5],
                [
                    0xbfd0_c647_7e79_8417,
                    0xbfa5_fd82_cfae_7dc0,
                    0xbfc6_5cc1_0e44_52e2,
                    0xbfa1_77d2_41ad_4e85,
                    0x3fda_ad3d_8224_be06,
                    0x3fda_ad3d_8224_be06,
                ],
            ),
        ];
        for ([x, y, z], expected) in cases {
            let got = [
                perlin.sample_2d(x, z),
                perlin.sample_3d(x, y, z),
                Fbm::new(&perlin, 4).sample_2d(x, z),
                Fbm::new(&perlin, 5)
                    .with_lacunarity(1.7)
                    .with_gain(-1.5)
                    .sample_2d(x, z),
                Ridged::new(&perlin, 4).sample_2d(x, z),
                Ridged::new(&perlin, 4).with_gain(-0.5).sample_2d(x, z),
            ];
            assert_eq!(got.map(f64::to_bits), expected, "at ({x}, {y}, {z})");
        }

        assert_eq!(
            smootherstep(0.2, 0.9, 0.37).to_bits(),
            0x3fb8_9bb7_e6a9_62ae
        );
        assert_eq!(
            remap(0.3, -1.0, 2.0, 5.0, -7.0).to_bits(),
            0xbfc9_9999_9999_99a0
        );
        assert_eq!(
            op_smooth_union(0.3, 0.5, 0.7).to_bits(),
            0x3fca_f8af_8af8_af8b
        );
    }
}
