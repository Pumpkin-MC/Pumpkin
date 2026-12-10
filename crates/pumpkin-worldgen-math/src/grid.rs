//! Coarse chunk grid interpolation (2D bilinear and 3D trilinear cells) and heightmap derivatives.

use alloc::vec::Vec;

use crate::float;
use crate::shaping::lerp;

#[inline]
const fn clamp_chunk_step(step: usize) -> usize {
    match step {
        0 | 1 => 1,
        2..=3 => 2,
        4..=7 => 4,
        8..=15 => 8,
        _ => 16,
    }
}

/// Coarse 2D grid over a 16x16 chunk, bilinearly interpolated to every `(x, z)` column.
///
/// A grid with step 4 samples 25 corners for 256 columns. Adjacent chunks with the same
/// step and world-space sampler share corner values along their common face.
#[derive(Debug, Clone)]
pub struct BilinearGrid2D {
    step: usize,
    cells_per_axis: usize,
    stride: usize,
    values: Vec<f64>,
}

impl BilinearGrid2D {
    /// Evaluates `sampler(local_x, local_z)` at coarse grid corners spanning `0..=16`.
    ///
    /// `step` is rounded down to a supported divisor of 16 (`1`, `2`, `4`, `8`, or `16`), with a
    /// minimum of 1.
    #[must_use]
    pub fn sample_chunk<F>(step: usize, mut sampler: F) -> Self
    where
        F: FnMut(i32, i32) -> f64,
    {
        let step = clamp_chunk_step(step);
        let cells_per_axis = 16 / step;
        let stride = cells_per_axis + 1;
        let mut values = Vec::with_capacity(stride * stride);

        for cz in 0..stride {
            for cx in 0..stride {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_possible_wrap,
                    reason = "local coords are in 0..=16"
                )]
                let v = sampler((cx * step) as i32, (cz * step) as i32);
                values.push(v);
            }
        }

        Self {
            step,
            cells_per_axis,
            stride,
            values,
        }
    }

    /// Bilinearly interpolates the grid at chunk-local `(x, z)` in `0..=16`.
    #[inline]
    #[must_use]
    pub fn get(&self, x: usize, z: usize) -> f64 {
        let x = x.min(16);
        let z = z.min(16);
        let cx = (x / self.step).min(self.cells_per_axis - 1);
        let cz = (z / self.step).min(self.cells_per_axis - 1);

        #[expect(clippy::cast_precision_loss, reason = "small local coordinate <= 16")]
        let tx = ((x - cx * self.step) as f64) / (self.step as f64);
        #[expect(clippy::cast_precision_loss, reason = "small local coordinate <= 16")]
        let tz = ((z - cz * self.step) as f64) / (self.step as f64);

        let row0 = cz * self.stride + cx;
        let row1 = (cz + 1) * self.stride + cx;

        let a = lerp(self.values[row0], self.values[row0 + 1], tx);
        let b = lerp(self.values[row1], self.values[row1 + 1], tx);
        lerp(a, b, tz)
    }

    /// Evaluates all 256 chunk columns into a flat `[x * 16 + z]` array, matching
    /// `pumpkin-worldgen-api` heightmap layout.
    #[must_use]
    pub fn fill_chunk(&self) -> [f64; 256] {
        let mut out = [0.0; 256];
        for x in 0..16 {
            for z in 0..16 {
                out[x * 16 + z] = self.get(x, z);
            }
        }
        out
    }
}

/// Coarse 3D density cell grid over a chunk, trilinearly interpolated to block coordinates.
///
/// With horizontal step 4 and vertical step 8 the grid samples 25 corners per Y plane,
/// including a final plane at the requested ceiling when the last cell is short.
#[derive(Debug, Clone)]
pub struct TrilinearCellGrid3D {
    min_y: i32,
    height: usize,
    cell_xz: usize,
    cell_y: usize,
    cells_xz: usize,
    cells_y: usize,
    stride_xz: usize,
    stride_y: usize,
    values: Vec<f64>,
}

impl TrilinearCellGrid3D {
    /// Samples `sampler(local_x, world_y, local_z)` at coarse 3D cell corners.
    ///
    /// `cell_xz` is clamped to a divisor of 16 (`1`, `2`, `4`, `8`, or `16`).
    /// `cell_y` is clamped to at least `1`.
    ///
    /// Stores `(height.div_ceil(cell_y) + 1) * (16 / cell_xz + 1)^2` values, so a tall world with
    /// `cell_y == 1` allocates accordingly.
    #[must_use]
    pub fn sample_chunk<F>(
        min_y: i32,
        height: u32,
        cell_xz: usize,
        cell_y: usize,
        mut sampler: F,
    ) -> Self
    where
        F: FnMut(i32, i32, i32) -> f64,
    {
        let cell_xz = clamp_chunk_step(cell_xz);
        let cell_y = cell_y.max(1);
        let cells_xz = 16 / cell_xz;
        let height = min_y.saturating_add_unsigned(height).abs_diff(min_y) as usize;
        let cells_y = height.div_ceil(cell_y);
        let stride_xz = cells_xz + 1;
        let stride_y = cells_y.saturating_add(1);

        let mut values = Vec::with_capacity(stride_y.saturating_mul(stride_xz * stride_xz));
        for cz in 0..stride_xz {
            for cx in 0..stride_xz {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_possible_wrap,
                    reason = "local coords are in 0..=16"
                )]
                let lx = (cx * cell_xz) as i32;
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_possible_wrap,
                    reason = "local coords are in 0..=16"
                )]
                let lz = (cz * cell_xz) as i32;
                for cy in 0..stride_y {
                    let offset = cy.saturating_mul(cell_y).min(height);
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "bounded by the u32 height"
                    )]
                    let wy = min_y.saturating_add_unsigned(offset as u32);
                    values.push(sampler(lx, wy, lz));
                }
            }
        }

        Self {
            min_y,
            height,
            cell_xz,
            cell_y,
            cells_xz,
            cells_y,
            stride_xz,
            stride_y,
            values,
        }
    }

    #[inline]
    fn corner(&self, cx: usize, cy: usize, cz: usize) -> f64 {
        self.values[(cz * self.stride_xz + cx) * self.stride_y + cy]
    }

    /// Trilinearly interpolates density at chunk-local `(x, z)` in `0..=16` and `world_y`.
    #[inline]
    #[must_use]
    pub fn get(&self, x: usize, world_y: i32, z: usize) -> f64 {
        let x = x.min(16);
        let z = z.min(16);
        let y = (world_y.max(self.min_y).abs_diff(self.min_y) as usize).min(self.height);

        let cx = (x / self.cell_xz).min(self.cells_xz - 1);
        let cz = (z / self.cell_xz).min(self.cells_xz - 1);
        let cy = (y / self.cell_y).min(self.cells_y.saturating_sub(1));
        let upper_y = (cy + 1).min(self.cells_y);
        let base_y = cy * self.cell_y;
        let cell_height = self.cell_y.min(self.height - base_y);

        #[expect(clippy::cast_precision_loss, reason = "small cell offset")]
        let tx = ((x - cx * self.cell_xz) as f64) / (self.cell_xz as f64);
        #[expect(clippy::cast_precision_loss, reason = "small cell offset")]
        let tz = ((z - cz * self.cell_xz) as f64) / (self.cell_xz as f64);
        #[expect(clippy::cast_precision_loss, reason = "offset and span fit in u32")]
        let ty = (y - base_y) as f64 / cell_height.max(1) as f64;

        let c000 = self.corner(cx, cy, cz);
        let c100 = self.corner(cx + 1, cy, cz);
        let c010 = self.corner(cx, upper_y, cz);
        let c110 = self.corner(cx + 1, upper_y, cz);
        let c001 = self.corner(cx, cy, cz + 1);
        let c101 = self.corner(cx + 1, cy, cz + 1);
        let c011 = self.corner(cx, upper_y, cz + 1);
        let c111 = self.corner(cx + 1, upper_y, cz + 1);

        let x00 = lerp(c000, c100, tx);
        let x10 = lerp(c010, c110, tx);
        let x01 = lerp(c001, c101, tx);
        let x11 = lerp(c011, c111, tx);

        lerp(lerp(x00, x10, ty), lerp(x01, x11, ty), tz)
    }

    #[must_use]
    pub const fn min_y(&self) -> i32 {
        self.min_y
    }
}

/// Estimates terrain slope magnitude `sqrt((dh/dx)^2 + (dh/dz)^2)` at `(x, z)` from a
/// `[x * 16 + z]` heightmap (matching `pumpkin-worldgen-api`'s heightmap layout).
#[must_use]
pub fn heightmap_slope(heights: &[i32; 256], x: usize, z: usize) -> f64 {
    let x = x.min(15);
    let z = z.min(15);
    let dx = first_difference(x, |i| f64::from(heights[i * 16 + z]));
    let dz = first_difference(z, |i| f64::from(heights[x * 16 + i]));
    float::hypot(dx, dz)
}

/// Estimates discrete Laplacian curvature `d^2h/dx^2 + d^2h/dz^2` at `(x, z)` from a
/// `[x * 16 + z]` heightmap (matching `pumpkin-worldgen-api`'s heightmap layout).
///
/// Uses central second differences in the interior and one-sided second differences on chunk
/// edges, so planar slopes stay at zero curvature on the edges too. Edge values only use this
/// chunk's heights and can differ from what the neighbor chunk computes at the shared border.
///
/// Negative values indicate convex ridges/peaks; positive values indicate concave
/// valleys/basins.
#[must_use]
pub fn heightmap_curvature(heights: &[i32; 256], x: usize, z: usize) -> f64 {
    let x = x.min(15);
    let z = z.min(15);

    second_difference(x, |i| f64::from(heights[i * 16 + z]))
        + second_difference(z, |i| f64::from(heights[x * 16 + i]))
}

fn first_difference(i: usize, f: impl Fn(usize) -> f64) -> f64 {
    match i {
        0 => -1.5 * f(0) + 2.0 * f(1) - 0.5 * f(2),
        15 => 1.5 * f(15) - 2.0 * f(14) + 0.5 * f(13),
        _ => (f(i + 1) - f(i - 1)) * 0.5,
    }
}

fn second_difference(i: usize, f: impl Fn(usize) -> f64) -> f64 {
    match i {
        0 => 2.0 * f(0) - 5.0 * f(1) + 4.0 * f(2) - f(3),
        15 => 2.0 * f(15) - 5.0 * f(14) + 4.0 * f(13) - f(12),
        _ => f(i - 1) - 2.0 * f(i) + f(i + 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grids_and_heightmap_derivatives_match_api_layout_and_quadratic_surfaces() {
        let grid2d =
            BilinearGrid2D::sample_chunk(4, |x, z| 2.0 * f64::from(x) - 3.0 * f64::from(z) + 5.0);
        let flat = grid2d.fill_chunk();
        for x in 0..16 {
            for z in 0..16 {
                let expected = 2.0 * (x as f64) - 3.0 * (z as f64) + 5.0;
                assert!((grid2d.get(x, z) - expected).abs() < 1e-12);
                assert!((flat[x * 16 + z] - expected).abs() < 1e-12);
            }
        }

        // Adjacent chunks share identical border values at x == 16 / x == 0.
        let left = BilinearGrid2D::sample_chunk(4, |x, z| f64::from(x * x + z));
        let right = BilinearGrid2D::sample_chunk(4, |x, z| f64::from((x + 16) * (x + 16) + z));
        for z in 0..16 {
            assert!((left.get(16, z) - right.get(0, z)).abs() < 1e-12);
        }

        // Planar h(x, z) = 3x + 4z (indexed x * 16 + z): slope 5 and curvature 0 everywhere.
        let mut heights = [0i32; 256];
        for x in 0..16 {
            for z in 0..16 {
                heights[x * 16 + z] = (3 * x + 4 * z) as i32;
            }
        }
        for x in [0, 7, 15, 20] {
            for z in [0, 8, 15, 20] {
                assert!((heightmap_slope(&heights, x, z) - 5.0).abs() < 1e-12);
                assert!(heightmap_curvature(&heights, x, z).abs() < 1e-12);
            }
        }

        // h(x, z) = x^2 + 2z^2 has Laplacian 6 everywhere, edges included.
        let mut quad = [0i32; 256];
        for x in 0..16 {
            for z in 0..16 {
                quad[x * 16 + z] = (x * x + 2 * z * z) as i32;
            }
        }
        for x in [0, 1, 7, 14, 15] {
            for z in [0, 1, 8, 14, 15] {
                assert!(
                    (heightmap_curvature(&quad, x, z) - 6.0).abs() < 1e-12,
                    "quadratic curvature mismatch at ({x}, {z})"
                );
            }
        }

        let grid3d = TrilinearCellGrid3D::sample_chunk(-64, 128, 4, 8, |x, y, z| {
            0.5 * f64::from(x) - 0.25 * f64::from(y) + 1.5 * f64::from(z)
        });
        for z in 0..16 {
            for x in 0..16 {
                for y in [-64, -37, 0, 19, 63] {
                    let expected = 0.5 * (x as f64) - 0.25 * f64::from(y) + 1.5 * (z as f64);
                    assert!((grid3d.get(x, y, z) - expected).abs() < 1e-12);
                }
            }
        }
        assert!((grid3d.get(0, i32::MIN, 0) - grid3d.get(0, -64, 0)).abs() < 1e-12);
        assert!((grid3d.get(0, i32::MAX, 0) - grid3d.get(0, 64, 0)).abs() < 1e-12);
    }
}
