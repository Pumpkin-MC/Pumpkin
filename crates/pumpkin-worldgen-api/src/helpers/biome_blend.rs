//! Separable weighted height/value blending across biome boundaries.

/// Blends terrain heights or noise values across biome boundaries using a smooth
/// distance-weighted triangular (tent) kernel so adjacent chunks match seamlessly.
pub struct BiomeBlender;

impl BiomeBlender {
    /// Blends a 16x16 chunk using a 3x3 weighted neighborhood (`radius = 1`) into `[x * 16 + z]`
    /// layout.
    ///
    /// `sample(world_x, world_z)` is evaluated once per padded column (`18x18 = 324` calls).
    #[must_use]
    pub fn blend_heights_3x3<F>(chunk_x: i32, chunk_z: i32, sample: F) -> [f64; 256]
    where
        F: FnMut(i32, i32) -> f64,
    {
        Self::blend_grid(chunk_x, chunk_z, 1, sample)
    }

    /// Blends a 16x16 chunk using a 5x5 weighted neighborhood (`radius = 2`) into `[x * 16 + z]`
    /// layout.
    ///
    /// `sample(world_x, world_z)` is evaluated once per padded column (`20x20 = 400` calls).
    #[must_use]
    pub fn blend_heights_5x5<F>(chunk_x: i32, chunk_z: i32, sample: F) -> [f64; 256]
    where
        F: FnMut(i32, i32) -> f64,
    {
        Self::blend_grid(chunk_x, chunk_z, 2, sample)
    }

    /// Blends a 16x16 chunk over a `(2 * radius + 1)^2` neighborhood into `[x * 16 + z]` layout.
    ///
    /// Uses a separable triangular (tent) kernel `w(d) = radius + 1 - |d|`, evaluating `sample`
    /// only `(16 + 2 * radius)^2` times per chunk.
    #[must_use]
    pub fn blend_grid<F>(chunk_x: i32, chunk_z: i32, radius: u8, mut sample: F) -> [f64; 256]
    where
        F: FnMut(i32, i32) -> f64,
    {
        let base_x = chunk_x.saturating_mul(16);
        let base_z = chunk_z.saturating_mul(16);

        // A chunk outside the coordinate range collapses to one boundary column on that axis.
        let step_x = usize::from(chunk_x.checked_mul(16).is_some());
        let step_z = usize::from(chunk_z.checked_mul(16).is_some());
        if radius == 0 {
            let mut out = [0.0; 256];
            for x in 0..16 {
                let wx = clamp_coord(base_x, (x * step_x) as i64);
                for z in 0..16 {
                    let wz = clamp_coord(base_z, (z * step_z) as i64);
                    out[x * 16 + z] = sample(wx, wz);
                }
            }
            return out;
        }

        let r = usize::from(radius);
        let r_i64 = i64::from(radius);
        let diameter = 2 * r + 1;
        let span = 16 + 2 * r;
        let weight_sum = kernel_weight_sum(radius);

        let mut padded = vec![0.0; span * span];
        for px in 0..span {
            let wx = clamp_coord(base_x, px as i64 - r_i64);
            for pz in 0..span {
                let wz = clamp_coord(base_z, pz as i64 - r_i64);
                padded[px * span + pz] = sample(wx, wz);
            }
        }

        // Horizontal pass (along X) into 16 x span.
        let mut horiz = vec![0.0; 16 * span];
        for x in 0..16 {
            for pz in 0..span {
                let mut acc = 0.0;
                for k in 0..diameter {
                    acc += padded[(x * step_x + k) * span + pz] * kernel_weight(r, k);
                }
                horiz[x * span + pz] = acc / weight_sum;
            }
        }

        // Vertical pass (along Z) into 16 x 16.
        let mut out = [0.0; 256];
        for x in 0..16 {
            for z in 0..16 {
                let mut acc = 0.0;
                for k in 0..diameter {
                    acc += horiz[x * span + (z * step_z + k)] * kernel_weight(r, k);
                }
                out[x * 16 + z] = acc / weight_sum;
            }
        }
        out
    }

    /// Evaluates the bit-for-bit identical blended value at a single world coordinate
    /// `(world_x, world_z)` without heap allocation.
    ///
    /// Bit-identical parity with [`Self::blend_grid`] requires `sample` to return the same value
    /// for a given coordinate regardless of call order or count.
    #[must_use]
    pub fn blend_value_at<F>(world_x: i32, world_z: i32, radius: u8, mut sample: F) -> f64
    where
        F: FnMut(i32, i32) -> f64,
    {
        if radius == 0 {
            return sample(world_x, world_z);
        }
        let r = usize::from(radius);
        let r_i64 = i64::from(radius);
        let diameter = 2 * r + 1;
        let weight_sum = kernel_weight_sum(radius);

        // Mirror `blend_grid`'s exact reduction order: X pass first, then Z pass.
        let mut total = 0.0;
        for kz in 0..diameter {
            let wz = clamp_coord(world_z, kz as i64 - r_i64);
            let mut row = 0.0;
            for kx in 0..diameter {
                let wx = clamp_coord(world_x, kx as i64 - r_i64);
                row += sample(wx, wz) * kernel_weight(r, kx);
            }
            total += (row / weight_sum) * kernel_weight(r, kz);
        }
        total / weight_sum
    }
}

#[inline]
const fn clamp_coord(origin: i32, offset: i64) -> i32 {
    let c = origin as i64 + offset;
    if c < i32::MIN as i64 {
        i32::MIN
    } else if c > i32::MAX as i64 {
        i32::MAX
    } else {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "clamped to i32::MIN..=i32::MAX"
        )]
        {
            c as i32
        }
    }
}

#[inline]
const fn kernel_weight(radius: usize, index: usize) -> f64 {
    let dist = index.abs_diff(radius);
    #[expect(clippy::cast_precision_loss, reason = "radius is u8 (<= 255)")]
    {
        (radius + 1 - dist) as f64
    }
}

#[inline]
fn kernel_weight_sum(radius: u8) -> f64 {
    let rp1 = f64::from(radius) + 1.0;
    rp1 * rp1
}

#[cfg(test)]
mod tests {
    use super::BiomeBlender;

    #[test]
    fn saturated_columns_share_the_boundary_point_kernel() {
        let sample = |x, z| f64::from(x == i32::MAX - 1 && z == i32::MIN + 1);
        let grid = BiomeBlender::blend_grid(i32::MAX, i32::MIN, 1, sample);
        let point = BiomeBlender::blend_value_at(i32::MAX, i32::MIN, 1, sample);
        assert_eq!(grid, [point; 256]);
    }

    #[test]
    fn blend_grid_matches_point_blend_bit_for_bit_and_preserves_constants() {
        let flat = BiomeBlender::blend_heights_5x5(3, -2, |_, _| 64.0);
        for &h in &flat {
            assert!((h - 64.0).abs() < 1e-12);
        }

        // Asymmetric non-separable function to verify bit-exact X-then-Z reduction order.
        let terrain = |wx: i32, wz: i32| {
            60.0 + f64::from(wx).sin() * 13.7
                + f64::from(wz).cos() * 9.3
                + f64::from(wx * wz) * 0.01
        };
        let left_chunk = BiomeBlender::blend_heights_5x5(0, 0, terrain);
        let right_chunk = BiomeBlender::blend_heights_5x5(1, 0, terrain);

        for x in [0usize, 7, 15] {
            for z in [0usize, 5, 15] {
                let point = BiomeBlender::blend_value_at(x as i32, z as i32, 2, terrain);
                assert_eq!(left_chunk[x * 16 + z].to_bits(), point.to_bits());
            }
        }
        let right_origin = BiomeBlender::blend_value_at(16, 0, 2, terrain);
        assert_eq!(right_chunk[0].to_bits(), right_origin.to_bits());

        // Boundary saturation preserves constants at i32::MAX and aligns grid/point at i32::MIN.
        assert_eq!(
            BiomeBlender::blend_value_at(i32::MAX, 0, 1, |_, _| 64.0),
            64.0
        );
        let max_grid = BiomeBlender::blend_grid(i32::MAX / 16, 0, 1, |_, _| 64.0);
        assert_eq!(max_grid[15 * 16], 64.0);
        let offset_fn = |wx: i32, _| f64::from(wx.saturating_sub(i32::MIN));
        let min_grid = BiomeBlender::blend_grid(i32::MIN / 16, 0, 1, offset_fn);
        let min_point = BiomeBlender::blend_value_at(i32::MIN + 1, 0, 1, offset_fn);
        assert_eq!(min_grid[16].to_bits(), min_point.to_bits());
    }
}
