//! Neighbor-consistent feature scatter helpers (jittered grids and border-safe dart throwing).

use pumpkin_worldgen_math::rng::{SplitMix64, hash_to_unit_f64, pos_hash_2d};

use crate::{HeightmapKind, WorldgenChunkBuffer};

/// Independent hash salts for priority ranking and Z-axis jitter.
const PRIORITY_SALT: u64 = 0x9E37_79B9_7F4A_7C15;
const Z_AXIS_SALT: u64 = 0x517C_C1B7_2722_0A95;

/// Deterministic, chunk-border-consistent feature placement helpers.
pub struct FeatureScatter;

impl FeatureScatter {
    /// Generates one jittered point per `cell_size x cell_size` world cell and returns all
    /// `(world_x, world_z)` points landing inside `(chunk_x, chunk_z)`.
    ///
    /// Adjacent chunks agree on every cell, preventing seams or double-placement on chunk borders.
    #[must_use]
    pub fn jittered_grid_in_chunk(
        world_seed: u64,
        chunk_x: i32,
        chunk_z: i32,
        cell_size: i32,
        salt: u64,
    ) -> Vec<(i32, i32)> {
        Self::jittered_grid_in_radius(world_seed, chunk_x, chunk_z, cell_size, 0, salt)
    }

    /// Generates one jittered point per `cell_size x cell_size` world cell and returns all
    /// `(world_x, world_z)` points inside the chunk's square (Chebyshev) bounding box expanded by
    /// `block_radius` blocks on each side.
    ///
    /// Useful during `noise` or `surface` phases when large features (craters, volcanoes, boulders)
    /// centered in neighboring chunks affect blocks inside the current chunk.
    #[must_use]
    pub fn jittered_grid_in_radius(
        world_seed: u64,
        chunk_x: i32,
        chunk_z: i32,
        cell_size: i32,
        block_radius: i32,
        salt: u64,
    ) -> Vec<(i32, i32)> {
        if cell_size <= 0 || block_radius < 0 {
            return Vec::new();
        }
        let min_x = chunk_x.saturating_mul(16).saturating_sub(block_radius);
        let min_z = chunk_z.saturating_mul(16).saturating_sub(block_radius);
        let max_x = chunk_x
            .saturating_mul(16)
            .saturating_add(15)
            .saturating_add(block_radius);
        let max_z = chunk_z
            .saturating_mul(16)
            .saturating_add(15)
            .saturating_add(block_radius);

        let cell_min_x = min_x.div_euclid(cell_size);
        let cell_max_x = max_x.div_euclid(cell_size);
        let cell_min_z = min_z.div_euclid(cell_size);
        let cell_max_z = max_z.div_euclid(cell_size);

        let seed = mix_salt(world_seed, salt);
        let mut points = Vec::new();
        let (min_x64, max_x64) = (i64::from(min_x), i64::from(max_x));
        let (min_z64, max_z64) = (i64::from(min_z), i64::from(max_z));
        for cx in cell_min_x..=cell_max_x {
            for cz in cell_min_z..=cell_max_z {
                let (wx, wz) = cell_point(seed, cx, cz, cell_size);
                if wx >= min_x64 && wx <= max_x64 && wz >= min_z64 && wz <= max_z64 {
                    #[expect(clippy::cast_possible_truncation, reason = "bounded by i32 min/max")]
                    points.push((wx as i32, wz as i32));
                }
            }
        }
        points
    }

    /// Generates deterministic approximate 2D Poisson-disk points inside `(chunk_x, chunk_z)` with
    /// a guaranteed minimum separation of `min_dist` blocks across chunk boundaries.
    ///
    /// Uses single-candidate priority dart throwing over jittered cells so output is completely
    /// independent of chunk generation order. Density is slightly lower than maximal sequential
    /// Poisson-disk sampling because eliminated candidates still suppress lower-priority neighbors.
    #[must_use]
    pub fn poisson_disk_2d(
        world_seed: u64,
        chunk_x: i32,
        chunk_z: i32,
        min_dist: f64,
        salt: u64,
    ) -> Vec<(i32, i32)> {
        if !min_dist.is_finite() || min_dist <= 0.0 {
            return Vec::new();
        }
        let raw_cell = (min_dist / core::f64::consts::SQRT_2).floor();
        if raw_cell > f64::from(i32::MAX) {
            return Vec::new();
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "bounded to 1..=i32::MAX above"
        )]
        let cell_size = raw_cell.max(1.0) as i32;
        let min_dist_sq = min_dist * min_dist;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "small neighbor cell search radius"
        )]
        let neighbor_radius = (min_dist / f64::from(cell_size)).ceil() as i32;

        let min_x = chunk_x.saturating_mul(16);
        let min_z = chunk_z.saturating_mul(16);
        let max_x = min_x.saturating_add(15);
        let max_z = min_z.saturating_add(15);

        let cell_min_x = min_x.div_euclid(cell_size);
        let cell_max_x = max_x.div_euclid(cell_size);
        let cell_min_z = min_z.div_euclid(cell_size);
        let cell_max_z = max_z.div_euclid(cell_size);

        let seed = mix_salt(world_seed, salt);
        let priority_seed = mix_salt(seed, PRIORITY_SALT);
        let mut points = Vec::new();

        let (min_x64, max_x64) = (i64::from(min_x), i64::from(max_x));
        let (min_z64, max_z64) = (i64::from(min_z), i64::from(max_z));

        for cx in cell_min_x..=cell_max_x {
            for cz in cell_min_z..=cell_max_z {
                let (wx, wz) = cell_point(seed, cx, cz, cell_size);
                if wx < min_x64 || wx > max_x64 || wz < min_z64 || wz > max_z64 {
                    continue;
                }
                let my_priority = pos_hash_2d(priority_seed, cx, cz);
                let mut blocked = false;
                'neighbors: for nx in
                    cx.saturating_sub(neighbor_radius)..=cx.saturating_add(neighbor_radius)
                {
                    for nz in
                        cz.saturating_sub(neighbor_radius)..=cz.saturating_add(neighbor_radius)
                    {
                        if nx == cx && nz == cz {
                            continue;
                        }
                        let other_priority = pos_hash_2d(priority_seed, nx, nz);
                        let other_wins = other_priority > my_priority
                            || (other_priority == my_priority && (nx, nz) > (cx, cz));
                        if !other_wins {
                            continue;
                        }
                        let (ox, oz) = cell_point(seed, nx, nz, cell_size);
                        #[expect(
                            clippy::cast_precision_loss,
                            reason = "distance comparison in f64 across wide cell coordinates"
                        )]
                        let dx = (wx - ox) as f64;
                        #[expect(
                            clippy::cast_precision_loss,
                            reason = "distance comparison in f64 across wide cell coordinates"
                        )]
                        let dz = (wz - oz) as f64;
                        if dx * dx + dz * dz < min_dist_sq {
                            blocked = true;
                            break 'neighbors;
                        }
                    }
                }
                if !blocked {
                    #[expect(clippy::cast_possible_truncation, reason = "bounded by i32 min/max")]
                    points.push((wx as i32, wz as i32));
                }
            }
        }
        points
    }

    /// Resolves each `(world_x, world_z)` inside `chunk` to the Y coordinate of the highest block
    /// matching `kind` (`top_y`) and invokes `f(world_x, top_y, world_z)`.
    ///
    /// Note that `top_y` is the surface block itself; placing a feature *on top* of the surface
    /// should target `top_y + 1`. Positions outside `chunk` or on empty columns (`top_y < min_y`)
    /// are skipped.
    pub fn for_each_surface_candidate<F>(
        chunk: &WorldgenChunkBuffer,
        kind: HeightmapKind,
        positions: &[(i32, i32)],
        mut f: F,
    ) where
        F: FnMut(i32, i32, i32),
    {
        let base_x = chunk.get_x().saturating_mul(16);
        let base_z = chunk.get_z().saturating_mul(16);
        let min_y = chunk.get_min_y();

        for &(wx, wz) in positions {
            let Ok(lx) = u8::try_from(wx.saturating_sub(base_x)) else {
                continue;
            };
            let Ok(lz) = u8::try_from(wz.saturating_sub(base_z)) else {
                continue;
            };
            if lx >= 16 || lz >= 16 {
                continue;
            }
            // One column scan per point; the bulk heightmap read scans all 256 columns.
            let top_y = chunk.get_top_y_by_kind(lx, lz, kind);
            if top_y >= min_y {
                f(wx, top_y, wz);
            }
        }
    }
}

#[inline]
const fn mix_salt(world_seed: u64, salt: u64) -> u64 {
    world_seed ^ SplitMix64::mix(salt)
}

fn cell_point(seed: u64, cell_x: i32, cell_z: i32, cell_size: i32) -> (i64, i64) {
    let h1 = pos_hash_2d(seed, cell_x, cell_z);
    let h2 = pos_hash_2d(mix_salt(seed, Z_AXIS_SALT), cell_x, cell_z);
    #[expect(clippy::cast_possible_truncation, reason = "offset within cell_size")]
    let ox = (hash_to_unit_f64(h1) * f64::from(cell_size)).floor() as i32;
    #[expect(clippy::cast_possible_truncation, reason = "offset within cell_size")]
    let oz = (hash_to_unit_f64(h2) * f64::from(cell_size)).floor() as i32;
    let ox = ox.clamp(0, cell_size - 1);
    let oz = oz.clamp(0, cell_size - 1);
    (
        i64::from(cell_x) * i64::from(cell_size) + i64::from(ox),
        i64::from(cell_z) * i64::from(cell_size) + i64::from(oz),
    )
}

#[cfg(test)]
mod tests {
    use super::FeatureScatter;

    #[test]
    fn jittered_grid_places_points_within_chunk_bounds() {
        let pts = FeatureScatter::jittered_grid_in_chunk(42, -3, 5, 4, 99);
        assert_eq!(pts.len(), 16);
        for (wx, wz) in pts {
            assert!((-48..-32).contains(&wx));
            assert!((80..96).contains(&wz));
        }

        let wide = FeatureScatter::jittered_grid_in_radius(42, 0, 0, 16, 16, 99);
        assert_eq!(wide.len(), 9);
        for (wx, wz) in wide {
            assert!((-16..32).contains(&wx));
            assert!((-16..32).contains(&wz));
        }
    }

    #[test]
    fn poisson_disk_respects_min_distance_across_chunk_borders() {
        let min_dist = 5.0;
        let mut all = Vec::new();
        for cx in 0..3 {
            for cz in 0..3 {
                all.extend(FeatureScatter::poisson_disk_2d(12345, cx, cz, min_dist, 7));
            }
        }
        assert!(!all.is_empty());
        let min_dist_sq = min_dist * min_dist;
        for (i, &(x1, z1)) in all.iter().enumerate() {
            for &(x2, z2) in &all[i + 1..] {
                let dx = f64::from(x1 - x2);
                let dz = f64::from(z1 - z2);
                assert!(
                    dx * dx + dz * dz >= min_dist_sq - 1e-9,
                    "points ({x1}, {z1}) and ({x2}, {z2}) closer than {min_dist}"
                );
            }
        }

        // Huge finite min_dist must return cleanly instead of hanging.
        assert!(FeatureScatter::poisson_disk_2d(1, 0, 0, 1e15, 0).is_empty());

        // Near i32::MIN, wide cell arithmetic must keep minimum separation intact.
        let edge_pts = FeatureScatter::poisson_disk_2d(3388, i32::MIN / 16, 0, 9.5, 0);
        for (i, &(x1, z1)) in edge_pts.iter().enumerate() {
            for &(x2, z2) in &edge_pts[i + 1..] {
                let dx = f64::from(x1) - f64::from(x2);
                let dz = f64::from(z1) - f64::from(z2);
                assert!(dx * dx + dz * dz >= 9.5 * 9.5 - 1e-9);
            }
        }
    }
}
