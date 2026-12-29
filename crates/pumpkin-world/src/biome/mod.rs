use std::cell::Cell;
use std::cmp::Ordering;
use std::ops::RangeInclusive;

use pumpkin_data::chunk::{
    Biome, ExtraBiomeLeaf, FlatBiomeLeaf, NETHER_BIOME_LEAVES, OVERWORLD_BIOME_GRID,
    OverworldBiomeGrid, QUANTIZATION_FACTOR,
};
use pumpkin_util::math::vector3::Vector3;
use rustc_hash::FxHashSet;
use sha2::{Digest, Sha256};

use crate::generation::noise::router::multi_noise_sampler::{
    ColumnarBiomeVolume, DepthSamples, MultiNoiseSampler,
};
use multi_noise::to_long;

pub mod cached_chunk_resolver;
pub mod custom;
pub mod end;
pub mod multi_noise;
pub mod position_finder;

pub use position_finder::{
    Climate, ClimateSampler, DistanceMetric, FittestPositionFinder, FittestPositionFinderResult,
    ParameterList, RTree, RTreeLeaf, RTreeNode, RTreeSubTree, SpawnFinder, SpawnFinderResult,
};
pub use pumpkin_data::chunk::{
    Parameter, ParameterPoint, ParameterRange, TargetPoint, quantize_coord, unquantize_coord,
};

const COORD_CLAMP: i64 = 1_000_000_000;
const MAX_INLINE_EXTRAS: usize = 8;

thread_local! {
    static LAST_OVERWORLD_DFS: Cell<Option<u16>> = const { Cell::new(None) };
    static LAST_NETHER_LEAF: Cell<Option<usize>> = const { Cell::new(None) };
}

pub fn reset_last_biome_leaf() {
    LAST_OVERWORLD_DFS.set(None);
    LAST_NETHER_LEAF.set(None);
}

#[inline]
fn clamp_coord(value: i64) -> i32 {
    value.clamp(-COORD_CLAMP, COORD_CLAMP) as i32
}

#[inline]
fn axis_distance(min: i16, max: i16, target: i32) -> i64 {
    let above = target - i32::from(max) + 1;
    let below = i32::from(min) - target;
    i64::from(above.max(below).max(0))
}

#[inline]
fn locate_axis(splits: &[i16], target: i32) -> (usize, i64) {
    let cell_count = splits.len() - 1;
    let lo = i32::from(splits[0]);
    if target < lo {
        return (0, i64::from(lo - target));
    }
    let hi = i32::from(splits[cell_count]);
    if target >= hi {
        return (cell_count - 1, i64::from(target - hi + 1));
    }
    let mut idx = 0usize;
    for &split in &splits[1..cell_count] {
        idx += usize::from(target >= i32::from(split));
    }
    (idx, 0)
}

#[inline]
fn locate_surface_cell(
    grid: &OverworldBiomeGrid,
    t: i32,
    h: i32,
    c: i32,
    e: i32,
    w: i32,
) -> (usize, i64, u8) {
    let (i0, d0) = locate_axis(grid.t_splits, t);
    let (i1, d1) = locate_axis(grid.h_splits, h);
    let (i2, d2) = locate_axis(grid.c_splits, c);
    let (i3, d3) = locate_axis(grid.e_splits, e);
    let (i4, d4) = locate_axis(grid.w_splits, w);
    let n1 = grid.h_splits.len() - 1;
    let n2 = grid.c_splits.len() - 1;
    let n3 = grid.e_splits.len() - 1;
    let n4 = grid.w_splits.len() - 1;
    let cell = (((i0 * n1 + i1) * n2 + i2) * n3 + i3) * n4 + i4;
    let dist5 = d0 * d0 + d1 * d1 + d2 * d2 + d3 * d3 + d4 * d4;
    (cell, dist5, grid.surface_grid[cell])
}

#[inline]
fn extra_leaf_dist5(leaf: &ExtraBiomeLeaf, t: i32, h: i32, c: i32, e: i32, w: i32) -> i64 {
    let d0 = axis_distance(leaf.min[0], leaf.max[0], t);
    let d1 = axis_distance(leaf.min[1], leaf.max[1], h);
    let d2 = axis_distance(leaf.min[2], leaf.max[2], c);
    let d3 = axis_distance(leaf.min[3], leaf.max[3], e);
    let d5 = axis_distance(leaf.min[5], leaf.max[5], w);
    d0 * d0 + d1 * d1 + d2 * d2 + d3 * d3 + d5 * d5
}

#[inline]
fn surface_depth_dist(depths: [i16; 2], depth: i32) -> (i64, i64) {
    let d0 = axis_distance(depths[0], depths[0], depth);
    let d1 = axis_distance(depths[1], depths[1], depth);
    (d0 * d0, d1 * d1)
}

#[inline]
fn pick_surface_dfs(
    surf_dfs: [u16; 2],
    d0_sq: i64,
    d1_sq: i64,
    prev_dfs: Option<u16>,
) -> (u16, bool) {
    match d0_sq.cmp(&d1_sq) {
        Ordering::Less => (surf_dfs[0], false),
        Ordering::Greater => (surf_dfs[1], false),
        Ordering::Equal => {
            let a = surf_dfs[0];
            let b = surf_dfs[1];
            let chosen = if prev_dfs == Some(a) {
                a
            } else if prev_dfs == Some(b) {
                b
            } else {
                a.min(b)
            };
            (chosen, a != b)
        }
    }
}

struct EvalBest {
    dist: i64,
    biome_id: u8,
    dfs: u16,
    tied: bool,
}

impl EvalBest {
    #[inline]
    fn consider(&mut self, cand: i64, biome_id: u8, dfs_idx: u16, prev_dfs: Option<u16>) {
        if cand < self.dist {
            self.dist = cand;
            self.biome_id = biome_id;
            self.dfs = dfs_idx;
            self.tied = false;
        } else if cand == self.dist {
            self.tied = true;
            if prev_dfs == Some(dfs_idx) || (prev_dfs != Some(self.dfs) && dfs_idx < self.dfs) {
                self.biome_id = biome_id;
                self.dfs = dfs_idx;
            }
        }
    }
}

#[inline]
fn overworld_grid_eval(
    grid: &OverworldBiomeGrid,
    p: &[i64; 7],
    prev_dfs: Option<u16>,
) -> (u8, u16, bool) {
    let t = clamp_coord(p[0]);
    let h = clamp_coord(p[1]);
    let c = clamp_coord(p[2]);
    let e = clamp_coord(p[3]);
    let d = clamp_coord(p[4]);
    let w = clamp_coord(p[5]);

    let (cell, dist5, surf_biome) = locate_surface_cell(grid, t, h, c, e, w);
    let (d0_sq, d1_sq) = surface_depth_dist(grid.surface_depths, d);
    let surf_dfs = [grid.surface_dfs_0[cell], grid.surface_dfs_1[cell]];
    let (best_dfs, tied) = pick_surface_dfs(surf_dfs, d0_sq, d1_sq, prev_dfs);
    let mut best = EvalBest {
        dist: dist5 + d0_sq.min(d1_sq),
        biome_id: surf_biome,
        dfs: best_dfs,
        tied,
    };

    for leaf in grid.extra_leaves {
        let dd = axis_distance(leaf.min[4], leaf.max[4], d);
        let dd_sq = dd * dd;
        if dd_sq > best.dist {
            continue;
        }
        let cand = dd_sq + extra_leaf_dist5(leaf, t, h, c, e, w);
        best.consider(cand, leaf.biome_id, leaf.dfs_idx, prev_dfs);
    }

    (best.biome_id, best.dfs, best.tied)
}

#[inline]
const fn columnar_point(vol: &ColumnarBiomeVolume<'_>, x: usize, y: usize, z: usize) -> [i64; 7] {
    let col_index = x + z * 4;
    let d = match vol.depth {
        DepthSamples::Column2D(cols) => cols[col_index],
        DepthSamples::Volume3D(buf) => to_long(buf[col_index * vol.size_y + y]),
    };
    [
        vol.temperature[col_index],
        vol.humidity[col_index],
        vol.continentalness[col_index],
        vol.erosion[col_index],
        d,
        vol.weirdness[col_index],
        0,
    ]
}

struct SeqColumn {
    coords: [i32; 5],
    dist5: i64,
    surf_biome: u8,
    surf_dfs: [u16; 2],
    active: [ActiveExtraLeaf; MAX_INLINE_EXTRAS],
    active_len: usize,
    overflow: bool,
}

#[inline]
fn eval_seq_column(
    grid: &OverworldBiomeGrid,
    col: &SeqColumn,
    d: i32,
    prev_dfs: Option<u16>,
) -> (u8, u16) {
    let (d0_sq, d1_sq) = surface_depth_dist(grid.surface_depths, d);
    let (surf_dfs, tied) = pick_surface_dfs(col.surf_dfs, d0_sq, d1_sq, prev_dfs);
    if col.active_len == 0 && !col.overflow {
        return (col.surf_biome, surf_dfs);
    }
    let mut best = EvalBest {
        dist: col.dist5 + d0_sq.min(d1_sq),
        biome_id: col.surf_biome,
        dfs: surf_dfs,
        tied,
    };
    if col.overflow {
        let [t, h, c, e, w] = col.coords;
        for leaf in grid.extra_leaves {
            let dd = axis_distance(leaf.min[4], leaf.max[4], d);
            let dd_sq = dd * dd;
            if dd_sq > best.dist {
                continue;
            }
            let cand = dd_sq + extra_leaf_dist5(leaf, t, h, c, e, w);
            best.consider(cand, leaf.biome_id, leaf.dfs_idx, prev_dfs);
        }
    } else {
        for leaf in &col.active[..col.active_len] {
            let dd = axis_distance(leaf.min_d, leaf.max_d, d);
            let cand = leaf.l_dist5 + dd * dd;
            best.consider(cand, leaf.biome_id, leaf.dfs_idx, prev_dfs);
        }
    }
    (best.biome_id, best.dfs)
}

// Single linear pass in vanilla's (sec, x, y, z) order when any cell hits an exact tie or
// exceeds inline extra-leaf capacity, reusing per-column surface lookups in O(N) time.
#[cold]
#[inline(never)]
fn fill_overworld_columnar_sequential(
    grid: &OverworldBiomeGrid,
    vol: &ColumnarBiomeVolume<'_>,
    initial_prev: Option<u16>,
    flat_biome_map: &mut [u8],
) -> Option<u16> {
    let size_y = vol.size_y;
    debug_assert_eq!(size_y % 4, 0);
    debug_assert_eq!(flat_biome_map.len(), size_y * 16);

    let cols: [SeqColumn; 16] = std::array::from_fn(|col_index| {
        let t = clamp_coord(vol.temperature[col_index]);
        let h = clamp_coord(vol.humidity[col_index]);
        let c = clamp_coord(vol.continentalness[col_index]);
        let e = clamp_coord(vol.erosion[col_index]);
        let w = clamp_coord(vol.weirdness[col_index]);
        let (cell, dist5, surf_biome) = locate_surface_cell(grid, t, h, c, e, w);
        let (min_d, max_d) = column_depth_bounds(&vol.depth, col_index, size_y);
        let mut active = [ActiveExtraLeaf::EMPTY; MAX_INLINE_EXTRAS];
        let mut active_len = 0usize;
        let mut overflow = false;
        for leaf in grid.extra_leaves {
            let l_dist5 = extra_leaf_dist5(leaf, t, h, c, e, w);
            if extra_leaf_depth_window(grid.surface_depths, leaf, dist5, l_dist5, min_d, max_d)
                .is_some()
            {
                if active_len == MAX_INLINE_EXTRAS {
                    overflow = true;
                    break;
                }
                active[active_len] = ActiveExtraLeaf {
                    l_dist5,
                    min_d: leaf.min[4],
                    max_d: leaf.max[4],
                    dfs_idx: leaf.dfs_idx,
                    biome_id: leaf.biome_id,
                };
                active_len += 1;
            }
        }
        SeqColumn {
            coords: [t, h, c, e, w],
            dist5,
            surf_biome,
            surf_dfs: [grid.surface_dfs_0[cell], grid.surface_dfs_1[cell]],
            active,
            active_len,
            overflow,
        }
    });

    let section_count = size_y / 4;
    let mut prev_dfs = initial_prev;
    for sec in 0..section_count {
        let base_y = sec * 4;
        for x in 0..4 {
            let x_base = x * size_y * 4;
            for dy in 0..4 {
                let y = base_y + dy;
                let row_base = x_base + y * 4;
                for z in 0..4 {
                    let col_index = x + z * 4;
                    let d = match vol.depth {
                        DepthSamples::Column2D(d_cols) => clamp_coord(d_cols[col_index]),
                        DepthSamples::Volume3D(buf) => {
                            clamp_coord(to_long(buf[col_index * size_y + y]))
                        }
                    };
                    let (id, dfs) = eval_seq_column(grid, &cols[col_index], d, prev_dfs);
                    prev_dfs = Some(dfs);
                    flat_biome_map[row_base + z] = id;
                }
            }
        }
    }
    prev_dfs
}

struct ColumnSurface {
    col_index: usize,
    coords: [i32; 5],
    dist5: i64,
    surf_biome: u8,
}

#[derive(Clone, Copy)]
struct ActiveExtraLeaf {
    l_dist5: i64,
    min_d: i16,
    max_d: i16,
    dfs_idx: u16,
    biome_id: u8,
}

impl ActiveExtraLeaf {
    const EMPTY: Self = Self {
        l_dist5: 0,
        min_d: 0,
        max_d: 0,
        dfs_idx: 0,
        biome_id: 0,
    };
}

#[inline]
fn column_depth_bounds(depth: &DepthSamples<'_>, col_index: usize, size_y: usize) -> (i32, i32) {
    match depth {
        DepthSamples::Column2D(cols) => {
            let d = clamp_coord(cols[col_index]);
            (d, d)
        }
        DepthSamples::Volume3D(buf) => {
            let depth_col = &buf[col_index * size_y..(col_index + 1) * size_y];
            // Starting from 0.0f32 bounds NaN (to_long(NaN) == 0) as well as finite values.
            let mut lo = 0.0f32;
            let mut hi = 0.0f32;
            for &df in depth_col {
                lo = lo.min(df);
                hi = hi.max(df);
            }
            (clamp_coord(to_long(lo)), clamp_coord(to_long(hi)))
        }
    }
}

#[inline]
const fn isqrt_ceil(v: i64) -> i64 {
    let r = (v as u64).isqrt() as i64;
    if r * r < v { r + 1 } else { r }
}

// Conservative integer depth range inside [min_d, max_d] where `leaf` can tie or beat surface.
#[inline]
fn extra_leaf_depth_window(
    depths: [i16; 2],
    leaf: &ExtraBiomeLeaf,
    col_dist5: i64,
    l_dist5: i64,
    min_d: i32,
    max_d: i32,
) -> Option<(i32, i32)> {
    let delta = l_dist5 - col_dist5;
    if delta < 0 {
        return Some((min_d, max_d));
    }

    let s0 = i64::from(depths[0]);
    let s1 = i64::from(depths[1]);
    let l_min = i64::from(leaf.min[4]);
    let l_max = i64::from(leaf.max[4]);
    let r_ceil = isqrt_ceil(delta);
    let min_d64 = i64::from(min_d);
    let max_d64 = i64::from(max_d);

    let (lo, hi) = if l_min >= s0 && l_max <= s1 {
        let lo = if l_min > s0 {
            s0.max(s0 - 1 + r_ceil).max((s0 + l_min - 1).div_euclid(2))
        } else {
            min_d64
        };
        let hi = if l_max < s1 {
            (s1 - 1)
                .min(s1 - r_ceil)
                .min((s1 + l_max - 1).div_euclid(2))
        } else {
            max_d64
        };
        (lo, hi)
    } else if l_min > s1 {
        let ld = axis_distance(leaf.min[4], leaf.max[4], max_d);
        let s1d = axis_distance(depths[1], depths[1], max_d);
        if l_dist5 + ld * ld > col_dist5 + s1d * s1d {
            return None;
        }
        let lo = s1.max(s1 - 1 + r_ceil).max((s1 + l_min - 1).div_euclid(2));
        (lo, max_d64)
    } else if l_max < s0 {
        let ld = axis_distance(leaf.min[4], leaf.max[4], min_d);
        let s0d = axis_distance(depths[0], depths[0], min_d);
        if l_dist5 + ld * ld > col_dist5 + s0d * s0d {
            return None;
        }
        let hi = (s0 - 1)
            .min(s0 - r_ceil)
            .min((s0 + l_max - 1).div_euclid(2));
        (min_d64, hi)
    } else {
        (min_d64, max_d64)
    };

    let lo = lo.max(min_d64);
    let hi = hi.min(max_d64);
    if lo > hi {
        None
    } else {
        Some((lo as i32, hi as i32))
    }
}

#[inline]
fn depth_window_to_f32(lo: i32, hi: i32) -> (f32, f32) {
    let clamp = COORD_CLAMP as i32;
    let factor = f64::from(QUANTIZATION_FACTOR);
    let lo_f = if lo <= -clamp {
        f32::NEG_INFINITY
    } else {
        (((f64::from(lo) - 1.0) / factor) as f32).next_down()
    };
    let hi_f = if hi >= clamp {
        f32::INFINITY
    } else {
        (((f64::from(hi) + 1.0) / factor) as f32).next_up()
    };
    (lo_f, hi_f)
}

#[inline]
fn resolve_column_depth(
    depths: [i16; 2],
    col: &ColumnSurface,
    active: &[ActiveExtraLeaf],
    d: i32,
) -> Option<u8> {
    let (d0_sq, d1_sq) = surface_depth_dist(depths, d);
    let mut best_dist = col.dist5 + d0_sq.min(d1_sq);
    let mut best_biome = col.surf_biome;
    let mut tied = false;
    for leaf in active {
        let dd = axis_distance(leaf.min_d, leaf.max_d, d);
        let cand = leaf.l_dist5 + dd * dd;
        if cand < best_dist {
            best_dist = cand;
            best_biome = leaf.biome_id;
            tied = false;
        } else if cand == best_dist {
            tied = true;
        }
    }
    if tied { None } else { Some(best_biome) }
}

#[inline]
fn apply_column_extra_leaves(
    grid: &OverworldBiomeGrid,
    vol: &ColumnarBiomeVolume<'_>,
    col: &ColumnSurface,
    x_slice: &mut [u8],
    z: usize,
) -> bool {
    let size_y = vol.size_y;
    let [t, h, c, e, w] = col.coords;
    let (min_d, max_d) = column_depth_bounds(&vol.depth, col.col_index, size_y);

    let mut active = [ActiveExtraLeaf::EMPTY; MAX_INLINE_EXTRAS];
    let mut active_len = 0usize;
    let mut win_lo = i32::MAX;
    let mut win_hi = i32::MIN;

    for leaf in grid.extra_leaves {
        let l_dist5 = extra_leaf_dist5(leaf, t, h, c, e, w);
        if let Some((lo, hi)) =
            extra_leaf_depth_window(grid.surface_depths, leaf, col.dist5, l_dist5, min_d, max_d)
        {
            if active_len == MAX_INLINE_EXTRAS {
                return false;
            }
            win_lo = win_lo.min(lo);
            win_hi = win_hi.max(hi);
            active[active_len] = ActiveExtraLeaf {
                l_dist5,
                min_d: leaf.min[4],
                max_d: leaf.max[4],
                dfs_idx: leaf.dfs_idx,
                biome_id: leaf.biome_id,
            };
            active_len += 1;
        }
    }

    if active_len == 0 {
        return true;
    }

    let active_slice = &active[..active_len];

    match vol.depth {
        DepthSamples::Column2D(cols) => {
            let d = clamp_coord(cols[col.col_index]);
            let Some(biome_id) = resolve_column_depth(grid.surface_depths, col, active_slice, d)
            else {
                return false;
            };
            if biome_id != col.surf_biome {
                for y in 0..size_y {
                    x_slice[y * 4 + z] = biome_id;
                }
            }
        }
        DepthSamples::Volume3D(buf) => {
            let depth_col = &buf[col.col_index * size_y..(col.col_index + 1) * size_y];
            let (lo_f, hi_f) = depth_window_to_f32(win_lo, win_hi);
            let zero_in_window = (win_lo..=win_hi).contains(&0);

            for (y, &df) in depth_col.iter().enumerate() {
                // NaN maps to 0 via to_long; keep it in-window only when 0 is in [win_lo, win_hi].
                let out_of_window = if zero_in_window {
                    df < lo_f || df > hi_f
                } else {
                    !(lo_f..=hi_f).contains(&df)
                };
                if out_of_window {
                    continue;
                }
                let Some(biome_id) = resolve_column_depth(
                    grid.surface_depths,
                    col,
                    active_slice,
                    clamp_coord(to_long(df)),
                ) else {
                    return false;
                };
                if biome_id != col.surf_biome {
                    x_slice[y * 4 + z] = biome_id;
                }
            }
        }
    }
    true
}

fn fill_overworld_columnar(
    grid: &OverworldBiomeGrid,
    vol: &ColumnarBiomeVolume<'_>,
    initial_prev: Option<u16>,
    flat_biome_map: &mut [u8],
) -> Option<u16> {
    let size_y = vol.size_y;

    for x in 0..4 {
        let x_slice = &mut flat_biome_map[x * size_y * 4..(x + 1) * size_y * 4];
        let cols: [ColumnSurface; 4] = std::array::from_fn(|z| {
            let col_index = x + z * 4;
            let t = clamp_coord(vol.temperature[col_index]);
            let h = clamp_coord(vol.humidity[col_index]);
            let c = clamp_coord(vol.continentalness[col_index]);
            let e = clamp_coord(vol.erosion[col_index]);
            let w = clamp_coord(vol.weirdness[col_index]);
            let (_, dist5, surf_biome) = locate_surface_cell(grid, t, h, c, e, w);
            ColumnSurface {
                col_index,
                coords: [t, h, c, e, w],
                dist5,
                surf_biome,
            }
        });
        let surf_row = [
            cols[0].surf_biome,
            cols[1].surf_biome,
            cols[2].surf_biome,
            cols[3].surf_biome,
        ];

        if surf_row[0] == surf_row[1] && surf_row[0] == surf_row[2] && surf_row[0] == surf_row[3] {
            x_slice.fill(surf_row[0]);
        } else {
            x_slice.as_chunks_mut::<4>().0.fill(surf_row);
        }

        for (z, col) in cols.iter().enumerate() {
            if !apply_column_extra_leaves(grid, vol, col, x_slice, z) {
                return fill_overworld_columnar_sequential(grid, vol, initial_prev, flat_biome_map);
            }
        }
    }

    if size_y == 0 {
        return initial_prev;
    }
    let p = columnar_point(vol, 3, size_y - 1, 3);
    let (_, dfs, tied) = overworld_grid_eval(grid, &p, None);
    if tied {
        return fill_overworld_columnar_sequential(grid, vol, initial_prev, flat_biome_map);
    }
    Some(dfs)
}

#[inline]
fn flat_leaf_squared_distance(leaf: &FlatBiomeLeaf, p: &[i32; 7]) -> i64 {
    let d0 = axis_distance(leaf.min[0], leaf.max[0], p[0]);
    let d1 = axis_distance(leaf.min[1], leaf.max[1], p[1]);
    let d2 = axis_distance(leaf.min[2], leaf.max[2], p[2]);
    let d3 = axis_distance(leaf.min[3], leaf.max[3], p[3]);
    let d4 = axis_distance(leaf.min[4], leaf.max[4], p[4]);
    let d5 = axis_distance(leaf.min[5], leaf.max[5], p[5]);
    let d6 = axis_distance(leaf.min[6], leaf.max[6], p[6]);
    d0 * d0 + d1 * d1 + d2 * d2 + d3 * d3 + d4 * d4 + d5 * d5 + d6 * d6
}

#[inline]
fn flat_leaf_squared_distance_below(
    leaf: &FlatBiomeLeaf,
    p: &[i32; 7],
    upper_bound: i64,
) -> Option<i64> {
    let mut dist = 0i64;
    for i in 0..7 {
        let d = axis_distance(leaf.min[i], leaf.max[i], p[i]);
        dist += d * d;
        if dist >= upper_bound {
            return None;
        }
    }
    Some(dist)
}

#[inline]
fn flat_leaves_get_id_with_cache(
    leaves: &[FlatBiomeLeaf],
    p64: &[i64; 7],
    last_leaf: &mut Option<usize>,
) -> u8 {
    let p = [
        clamp_coord(p64[0]),
        clamp_coord(p64[1]),
        clamp_coord(p64[2]),
        clamp_coord(p64[3]),
        clamp_coord(p64[4]),
        clamp_coord(p64[5]),
        clamp_coord(p64[6]),
    ];

    let (mut best_dist, mut best_idx, skip_idx) = last_leaf
        .and_then(|prev_idx| {
            leaves
                .get(prev_idx)
                .map(|leaf| (flat_leaf_squared_distance(leaf, &p), prev_idx, prev_idx))
        })
        .unwrap_or((i64::MAX, 0, usize::MAX));
    for (i, leaf) in leaves.iter().enumerate() {
        if i == skip_idx {
            continue;
        }
        if let Some(dist) = flat_leaf_squared_distance_below(leaf, &p, best_dist) {
            best_dist = dist;
            best_idx = i;
        }
    }
    *last_leaf = Some(best_idx);
    leaves[best_idx].biome_id
}

#[inline]
fn fill_chunk_biomes_scalar(
    start_biome: Vector3<i32>,
    sections: RangeInclusive<i32>,
    biome_height: usize,
    biomes_per_section: i32,
    noise: &mut MultiNoiseSampler<'_>,
    flat_biome_map: &mut [u8],
    mut lookup: impl FnMut(&[i64; 7]) -> u8,
) {
    let stride = biomes_per_section as usize;
    for sec in sections {
        let start_biome_y = sec * biomes_per_section;
        for x in 0..biomes_per_section {
            for y in 0..biomes_per_section {
                let local_y = (start_biome_y + y - start_biome.y) as usize;
                let row_base = biome_height * stride * x as usize + stride * local_y;
                for z in 0..biomes_per_section {
                    let point =
                        noise.sample(start_biome.x + x, start_biome_y + y, start_biome.z + z);
                    flat_biome_map[row_base + z as usize] = lookup(&point.convert_to_list());
                }
            }
        }
    }
}

pub trait BiomeSupplier {
    fn biome(&self, x: i32, y: i32, z: i32, noise: &mut MultiNoiseSampler<'_>) -> &'static Biome;
}

#[derive(Clone, Copy)]
enum MultiNoiseSource {
    OverworldGrid(&'static OverworldBiomeGrid),
    FlatLeaves(&'static [FlatBiomeLeaf]),
}

#[derive(Clone, Copy)]
pub struct MultiNoiseBiomeSupplier {
    source: MultiNoiseSource,
}

impl MultiNoiseBiomeSupplier {
    pub const OVERWORLD: Self = Self {
        source: MultiNoiseSource::OverworldGrid(&OVERWORLD_BIOME_GRID),
    };
    pub const NETHER: Self = Self {
        source: MultiNoiseSource::FlatLeaves(NETHER_BIOME_LEAVES),
    };

    #[must_use]
    pub fn from_preset(preset: &str) -> Option<Self> {
        let preset = preset.strip_prefix("minecraft:").unwrap_or(preset);
        match preset {
            "overworld" | "large_biomes" | "amplified" => Some(Self::OVERWORLD),
            "nether" => Some(Self::NETHER),
            _ => None,
        }
    }

    #[inline]
    fn biome_id_from_point(&self, point_list: &[i64; 7]) -> u8 {
        match self.source {
            MultiNoiseSource::OverworldGrid(grid) => {
                let (id, dfs, _) = overworld_grid_eval(grid, point_list, LAST_OVERWORLD_DFS.get());
                LAST_OVERWORLD_DFS.set(Some(dfs));
                id
            }
            MultiNoiseSource::FlatLeaves(leaves) => {
                let mut last_leaf = LAST_NETHER_LEAF.get();
                let id = flat_leaves_get_id_with_cache(leaves, point_list, &mut last_leaf);
                LAST_NETHER_LEAF.set(last_leaf);
                id
            }
        }
    }

    pub(crate) fn fill_chunk_biomes(
        &self,
        start_biome: Vector3<i32>,
        sections: RangeInclusive<i32>,
        biome_height: usize,
        biomes_per_section: i32,
        noise: &mut MultiNoiseSampler<'_>,
        flat_biome_map: &mut [u8],
    ) {
        let bottom_section = *sections.start();
        let top_section = *sections.end();
        if let MultiNoiseSource::OverworldGrid(grid) = self.source
            && biomes_per_section == 4
            && bottom_section <= top_section
            && bottom_section * 4 == start_biome.y
            && (top_section - bottom_section + 1) as usize * 4 == biome_height
            && flat_biome_map.len() == biome_height * 16
            && let Some(vol) =
                noise.columnar_volume(start_biome.x, start_biome.y, start_biome.z, biome_height)
        {
            let last_dfs =
                fill_overworld_columnar(grid, &vol, LAST_OVERWORLD_DFS.get(), flat_biome_map);
            LAST_OVERWORLD_DFS.set(last_dfs);
            return;
        }

        match self.source {
            MultiNoiseSource::OverworldGrid(grid) => {
                let mut prev_ow_dfs = LAST_OVERWORLD_DFS.get();
                fill_chunk_biomes_scalar(
                    start_biome,
                    sections,
                    biome_height,
                    biomes_per_section,
                    noise,
                    flat_biome_map,
                    |point_list| {
                        let (id, dfs, _) = overworld_grid_eval(grid, point_list, prev_ow_dfs);
                        prev_ow_dfs = Some(dfs);
                        id
                    },
                );
                LAST_OVERWORLD_DFS.set(prev_ow_dfs);
            }
            MultiNoiseSource::FlatLeaves(leaves) => {
                let mut prev_flat_leaf = LAST_NETHER_LEAF.get();
                fill_chunk_biomes_scalar(
                    start_biome,
                    sections,
                    biome_height,
                    biomes_per_section,
                    noise,
                    flat_biome_map,
                    |point_list| {
                        flat_leaves_get_id_with_cache(leaves, point_list, &mut prev_flat_leaf)
                    },
                );
                LAST_NETHER_LEAF.set(prev_flat_leaf);
            }
        }
    }
}

impl BiomeSupplier for MultiNoiseBiomeSupplier {
    fn biome(&self, x: i32, y: i32, z: i32, noise: &mut MultiNoiseSampler<'_>) -> &'static Biome {
        let point = noise.sample(x, y, z);
        let biome_id = self.biome_id_from_point(&point.convert_to_list());
        Biome::from_id(biome_id).unwrap_or(&Biome::THE_VOID)
    }
}

#[derive(Clone, Copy)]
pub struct FixedBiomeSupplier {
    pub biome: &'static Biome,
}

impl FixedBiomeSupplier {
    #[must_use]
    pub const fn new(biome: &'static Biome) -> Self {
        Self { biome }
    }
}

impl BiomeSupplier for FixedBiomeSupplier {
    fn biome(
        &self,
        _x: i32,
        _y: i32,
        _z: i32,
        _noise: &mut MultiNoiseSampler<'_>,
    ) -> &'static Biome {
        self.biome
    }
}

#[derive(Clone, Copy)]
pub enum ActiveBiomeSupplier {
    MultiNoise(MultiNoiseBiomeSupplier),
    End(end::TheEndBiomeSupplier),
    Fixed(FixedBiomeSupplier),
}

impl BiomeSupplier for ActiveBiomeSupplier {
    fn biome(&self, x: i32, y: i32, z: i32, noise: &mut MultiNoiseSampler<'_>) -> &'static Biome {
        match self {
            Self::MultiNoise(supplier) => supplier.biome(x, y, z, noise),
            Self::End(supplier) => supplier.biome(x, y, z, noise),
            Self::Fixed(supplier) => supplier.biome(x, y, z, noise),
        }
    }
}

impl ActiveBiomeSupplier {
    #[must_use]
    pub fn possible_biomes(&self) -> FxHashSet<u16> {
        match self {
            Self::MultiNoise(supplier) => match supplier.source {
                MultiNoiseSource::OverworldGrid(grid) => grid
                    .possible_biomes
                    .iter()
                    .map(|&id| u16::from(id))
                    .collect(),
                MultiNoiseSource::FlatLeaves(leaves) => {
                    leaves.iter().map(|leaf| u16::from(leaf.biome_id)).collect()
                }
            },
            Self::End(_) => end::TheEndBiomeSupplier::POSSIBLE_BIOMES
                .iter()
                .map(|biome| u16::from(biome.id))
                .collect(),
            Self::Fixed(supplier) => std::iter::once(u16::from(supplier.biome.id)).collect(),
        }
    }

    #[must_use]
    pub fn from_biome_source(
        source: Option<&crate::world_info::BiomeSource>,
        dimension: &pumpkin_data::dimension::Dimension,
    ) -> Self {
        match source {
            Some(crate::world_info::BiomeSource::Fixed { biome, .. }) => {
                let clean = biome.strip_prefix("minecraft:").unwrap_or(biome);
                let resolved = pumpkin_data::biome::Biome::from_name(clean)
                    .unwrap_or(&pumpkin_data::biome::Biome::PLAINS);
                Self::Fixed(FixedBiomeSupplier::new(resolved))
            }
            Some(crate::world_info::BiomeSource::WithPreset { preset, .. }) => {
                let clean = preset.strip_prefix("minecraft:").unwrap_or(preset);
                if clean == "nether" {
                    Self::MultiNoise(MultiNoiseBiomeSupplier::NETHER)
                } else {
                    Self::MultiNoise(MultiNoiseBiomeSupplier::OVERWORLD)
                }
            }
            Some(crate::world_info::BiomeSource::Simple { biome_type }) => {
                let clean = biome_type.strip_prefix("minecraft:").unwrap_or(biome_type);
                if clean == "the_end" {
                    Self::End(end::TheEndBiomeSupplier)
                } else if clean == "the_nether" {
                    Self::MultiNoise(MultiNoiseBiomeSupplier::NETHER)
                } else {
                    Self::from_dimension(dimension)
                }
            }
            None => Self::from_dimension(dimension),
        }
    }

    #[must_use]
    pub fn from_dimension(dimension: &pumpkin_data::dimension::Dimension) -> Self {
        if dimension == &pumpkin_data::dimension::Dimension::THE_END {
            Self::End(end::TheEndBiomeSupplier)
        } else if dimension == &pumpkin_data::dimension::Dimension::THE_NETHER {
            Self::MultiNoise(MultiNoiseBiomeSupplier::NETHER)
        } else {
            Self::MultiNoise(MultiNoiseBiomeSupplier::OVERWORLD)
        }
    }
}

#[must_use]
pub fn hash_seed(seed: u64) -> i64 {
    let mut hasher = Sha256::new();
    hasher.update(seed.to_le_bytes());
    let result = hasher.finalize();
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&result[..8]);
    i64::from_le_bytes(bytes)
}

#[cfg(test)]
mod test {
    use pumpkin_data::{chunk::Biome, dimension::Dimension};
    use serde::Deserialize;

    use crate::{
        ProtoChunk, chunk::palette::VANILLA_BIOME_BITS,
        generation::noise::router::multi_noise_sampler::MultiNoiseSampler,
    };

    use super::{BiomeSupplier, MultiNoiseBiomeSupplier, hash_seed};

    #[test]
    fn biome_desert() {
        use crate::generation::generator::{GeneratorInit, VanillaGenerator};
        use pumpkin_util::world_seed::Seed;
        let seed = 13579;
        let generator = VanillaGenerator::new(Seed(seed as u64), Dimension::OVERWORLD);
        let mut sampler = MultiNoiseSampler::generate(&generator.base_router.multi_noise);
        let biome = MultiNoiseBiomeSupplier::OVERWORLD.biome(-24, 1, 8, &mut sampler);
        assert_eq!(biome, &Biome::DESERT);
    }

    #[test]
    fn wide_area_surface() {
        use crate::generation::generator::{GeneratorInit, VanillaGenerator, WorldGenerator};
        use crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler;
        use pumpkin_util::world_seed::Seed;
        #[derive(Deserialize)]
        struct BiomeData {
            x: i32,
            z: i32,
            data: Vec<(i32, i32, i32, u8)>,
        }

        let expected_data: Vec<BiomeData> =
            include_json!("../../../../assets/tests/biome_no_blend_no_beard_0.json");

        let seed = 0;
        let world_gen = WorldGenerator::Noise(std::sync::Arc::new(VanillaGenerator::new(
            Seed(seed as u64),
            Dimension::OVERWORLD,
        )));
        let WorldGenerator::Noise(generator) = &world_gen else {
            unreachable!()
        };

        for data in expected_data {
            let chunk_x = data.x;
            let chunk_z = data.z;

            let mut chunk = ProtoChunk::new(chunk_x, chunk_z, &world_gen);

            let mut multi_noise_sampler =
                MultiNoiseSampler::generate(&generator.base_router.multi_noise);

            chunk.populate_biomes(generator, &mut multi_noise_sampler);

            for (biome_x, biome_y, biome_z, biome_id) in data.data {
                let calculated_biome = chunk.get_biome(biome_x, biome_y, biome_z);

                assert_eq!(
                    biome_id,
                    calculated_biome.id,
                    "Expected {:?} was {:?} at {},{},{} ({},{})",
                    Biome::from_id(biome_id),
                    calculated_biome,
                    biome_x,
                    biome_y,
                    biome_z,
                    data.x,
                    data.z
                );
            }
        }
    }

    #[test]
    fn hash_seed_test() {
        let hashed_seed = hash_seed(0);
        assert_eq!(8794265229978523055, hashed_seed);

        let hashed_seed = hash_seed((-777i64) as u64);
        assert_eq!(-1087248400229165450, hashed_seed);
    }

    #[test]
    fn proper_network_bits_per_entry() {
        let id_to_test = 1 << VANILLA_BIOME_BITS;
        assert!(
            Biome::from_id(id_to_test).is_none(),
            "We need to update our constants!"
        );
    }

    /// Generating chunks in one dimension must never leak biome lookup state into another
    /// dimension, or the Nether fills with overworld biomes (and their mobs and features).
    #[test]
    fn nether_chunks_only_contain_nether_biomes() {
        use crate::generation::generator::{GeneratorInit, VanillaGenerator, WorldGenerator};
        use crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler;
        use pumpkin_util::world_seed::Seed;

        let fill = |dimension: Dimension, chunk_x: i32, chunk_z: i32| -> Vec<u8> {
            let world_gen = WorldGenerator::Noise(std::sync::Arc::new(VanillaGenerator::new(
                Seed(0),
                dimension,
            )));
            let WorldGenerator::Noise(generator) = &world_gen else {
                unreachable!()
            };
            let mut chunk = ProtoChunk::new(chunk_x, chunk_z, &world_gen);
            let mut sampler = MultiNoiseSampler::generate(&generator.base_router.multi_noise);
            chunk.populate_biomes(generator, &mut sampler);
            let mut biomes = Vec::new();
            for y in 0..8 {
                for x in 0..4 {
                    for z in 0..4 {
                        biomes.push(chunk.get_biome(x, y, z).id);
                    }
                }
            }
            biomes
        };

        // Generate an Overworld chunk before a Nether chunk on the same thread to catch
        // cross-dimension state leaks.
        let _ = fill(Dimension::OVERWORLD, 0, 0);
        let nether = fill(Dimension::THE_NETHER, 0, 0);

        let nether_ids: Vec<u8> = [
            "nether_wastes",
            "soul_sand_valley",
            "crimson_forest",
            "warped_forest",
            "basalt_deltas",
        ]
        .iter()
        .map(|name| Biome::from_name(name).unwrap().id)
        .collect();

        let leaked: Vec<&str> = nether
            .iter()
            .filter(|id| !nether_ids.contains(id))
            .filter_map(|id| Biome::from_id(*id).map(|biome| biome.registry_id))
            .collect();
        assert!(
            leaked.is_empty(),
            "non-Nether biomes generated in a Nether chunk: {leaked:?}"
        );
    }

    fn load_vanilla_overworld_leaves() -> Vec<([(i64, i64); 7], u8)> {
        #[derive(Deserialize)]
        struct RawRange {
            min: i64,
            max: i64,
        }
        #[derive(Deserialize)]
        #[serde(tag = "_type", rename_all = "lowercase")]
        enum RawTree {
            Leaf {
                parameters: [RawRange; 7],
                biome: String,
            },
            Branch {
                #[serde(rename = "subTree")]
                nodes: Vec<Self>,
            },
        }
        #[derive(Deserialize)]
        struct RawTrees {
            overworld: RawTree,
        }

        fn collect(node: &RawTree, out: &mut Vec<([(i64, i64); 7], u8)>) {
            match node {
                RawTree::Leaf { parameters, biome } => {
                    let stem = biome.strip_prefix("minecraft:").unwrap_or(biome);
                    let id = Biome::from_name(stem).unwrap().id;
                    let params = std::array::from_fn(|i| (parameters[i].min, parameters[i].max));
                    out.push((params, id));
                }
                RawTree::Branch { nodes } => {
                    for child in nodes {
                        collect(child, out);
                    }
                }
            }
        }

        let json_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/multi_noise_biome_tree.json");
        let trees: RawTrees =
            serde_json::from_str(&std::fs::read_to_string(json_path).unwrap()).unwrap();
        let mut leaves = Vec::new();
        collect(&trees.overworld, &mut leaves);
        leaves
    }

    #[test]
    fn overworld_grid_matches_vanilla_tree() {
        let leaves = load_vanilla_overworld_leaves();

        let brute_force = |p: &[i64; 7]| -> u8 {
            let mut best_dist = i64::MAX;
            let mut best_id = 0u8;
            for (params, biome_id) in &leaves {
                let mut dist = 0i64;
                for (&(min, max), &coord) in params.iter().zip(p) {
                    let d = (coord - max + 1).max(min - coord).max(0);
                    dist += d * d;
                }
                if dist < best_dist {
                    best_dist = dist;
                    best_id = *biome_id;
                }
            }
            best_id
        };

        // Boundary splits (+/-1), caves, deep dark, OOB, and exact Pythagorean distance ties.
        let mut probes: Vec<[i64; 7]> = vec![
            [-10000, -10000, -10000, -10000, 0, -10000, 0],
            [10000, 10000, 10000, 10000, 10000, 10000, 0],
            [-15000, 15000, -15000, 15000, 15000, -15000, 0],
            [0, 8000, 0, 0, 5000, 0, 0],
            [0, 0, 9000, 0, 5000, 0, 0],
            [0, 0, 0, -5000, 11000, 0, 0],
            // Exact ties: humidity=2000 at depth=4999/5000 (surface vs lush_caves, 25_000_000 each)
            // and erosion=-1751 at depth=12499 (surface vs deep_dark, 6_250_000 each).
            [-9000, 2000, 0, 0, 4999, 0, 0],
            [9000, 2000, 0, 0, 4999, 0, 0],
            [0, 2000, 0, 0, 5000, 0, 0],
            [-9000, 0, 0, -1751, 12499, 0, 0],
            [9000, 0, 0, -1751, 12499, 0, 0],
            [0, 0, 0, -3750, 10499, 0, 0],
            [0, 0, 0, -3750, 10500, 0, 0],
            [0, 0, 0, -3751, 10500, 0, 0],
        ];
        for (ax, splits) in [
            (0usize, super::OVERWORLD_BIOME_GRID.t_splits),
            (1, super::OVERWORLD_BIOME_GRID.h_splits),
            (2, super::OVERWORLD_BIOME_GRID.c_splits),
            (3, super::OVERWORLD_BIOME_GRID.e_splits),
            (5, super::OVERWORLD_BIOME_GRID.w_splits),
        ] {
            for &s in splits {
                for delta in [-1i64, 0, 1] {
                    let mut p = [0i64; 7];
                    p[ax] = i64::from(s) + delta;
                    probes.push(p);
                }
            }
        }
        let mut state = 0x5EED_CAFE_BABE_1234u64;
        for _ in 0..256 {
            let mut next = || -> i64 {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                ((state >> 32) as i64 % 26_001) - 13_000
            };
            probes.push([next(), next(), next(), next(), next(), next(), 0]);
        }

        for p in probes {
            let (got, _, _) = super::overworld_grid_eval(&super::OVERWORLD_BIOME_GRID, &p, None);
            let want = brute_force(&p);
            assert_eq!(got, want, "grid mismatch at {p:?}");
        }
    }

    #[test]
    fn overworld_columnar_fill_matches_sequential_eval() {
        use crate::generation::biome_coords;
        use crate::generation::generator::{GeneratorInit, VanillaGenerator, WorldGenerator};
        use pumpkin_util::world_seed::Seed;

        let world_gen = WorldGenerator::Noise(std::sync::Arc::new(VanillaGenerator::new(
            Seed(42),
            Dimension::OVERWORLD,
        )));
        let WorldGenerator::Noise(generator) = &world_gen else {
            unreachable!()
        };
        let min_biome_y = biome_coords::from_block(generator.settings.shape.min_y as i32);
        let biome_height = biome_coords::from_block(generator.settings.shape.height as i32);
        let section_count = biome_height / 4;
        for (chunk_x, chunk_z) in [(-2, -1), (0, 0), (5, -3), (12, 9)] {
            let mut chunk = ProtoChunk::new(chunk_x, chunk_z, &world_gen);
            let mut sampler = MultiNoiseSampler::generate(&generator.base_router.multi_noise);
            chunk.populate_biomes(generator, &mut sampler);

            let mut point_sampler = MultiNoiseSampler::generate(&generator.base_router.multi_noise);
            let start_bx = chunk_x * 4;
            let start_bz = chunk_z * 4;
            let mut prev_dfs = None;
            for sec in 0..section_count {
                for x in 0..4 {
                    for dy in 0..4 {
                        let y = sec * 4 + dy;
                        for z in 0..4 {
                            let p = point_sampler
                                .sample(start_bx + x, min_biome_y + y, start_bz + z)
                                .convert_to_list();
                            let (expected_id, dfs, _) = super::overworld_grid_eval(
                                &super::OVERWORLD_BIOME_GRID,
                                &p,
                                prev_dfs,
                            );
                            prev_dfs = Some(dfs);
                            let actual = chunk.get_biome(x, min_biome_y + y, z);
                            assert_eq!(
                                actual.id, expected_id,
                                "columnar fill mismatch at chunk ({chunk_x},{chunk_z}) local ({x},{y},{z})"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn overworld_columnar_tie_replays_last_result() {
        use crate::generation::noise::router::multi_noise_sampler::{
            ColumnarBiomeVolume, DepthSamples,
        };

        let grid = &super::OVERWORLD_BIOME_GRID;
        let size_y = 8usize;
        // At t=-9000, h=2000, c=e=w=0, d=4999: surface (dfs < 3420) and lush_caves (dfs = 3420)
        // tie at dist=25_000_000. Columns (0,1) and (3,3) use h=7500 so they resolve strictly to
        // lush_caves and flip their tied successors via vanilla lastResult replay.
        let t = [-9000i64; 16];
        let mut h = [2000i64; 16];
        h[4] = 7500; // col (x=0, z=1)
        h[15] = 7500; // col (x=3, z=3)
        let zero = [0i64; 16];

        let mut depths = vec![0.0f32; 16 * size_y];
        let idx = |x: usize, y: usize, z: usize| (x + z * 4) * size_y + y;
        depths[idx(0, 0, 0)] = 0.4999; // tie at (0,0,0): no predecessor -> surface
        depths[idx(0, 0, 1)] = 0.5000; // strictly lush_caves
        depths[idx(0, 0, 2)] = 0.4999; // tie preceded by (0,0,1) -> lush_caves
        depths[idx(3, 3, 3)] = 0.5000; // last cell of section 0: strictly lush_caves
        depths[idx(0, 4, 0)] = 0.4999; // first cell of section 1: tie preceded by (3,3,3) -> lush_caves

        let vol_3d = ColumnarBiomeVolume {
            size_y,
            temperature: &t,
            humidity: &h,
            continentalness: &zero,
            erosion: &zero,
            depth: DepthSamples::Volume3D(&depths),
            weirdness: &zero,
        };
        let mut map_3d = vec![0u8; size_y * 16];
        super::fill_overworld_columnar(grid, &vol_3d, None, &mut map_3d);

        let mut prev_dfs = None;
        for sec in 0..2 {
            for x in 0..4 {
                for dy in 0..4 {
                    let y = sec * 4 + dy;
                    for z in 0..4 {
                        let p = super::columnar_point(&vol_3d, x, y, z);
                        let (want, dfs, _) = super::overworld_grid_eval(grid, &p, prev_dfs);
                        prev_dfs = Some(dfs);
                        assert_eq!(
                            map_3d[x * size_y * 4 + y * 4 + z],
                            want,
                            "3D tie mismatch at ({x},{y},{z})"
                        );
                    }
                }
            }
        }
        assert_ne!(map_3d[0], Biome::LUSH_CAVES.id);
        assert_eq!(map_3d[2], Biome::LUSH_CAVES.id);
        assert_eq!(map_3d[4 * 4], Biome::LUSH_CAVES.id);

        // All-tied 96-height 2D volume must resolve in one linear pass without quadratic replay.
        let h_all_tied = [2000i64; 16];
        let d2d = [4999i64; 16];
        let vol_all_tied = ColumnarBiomeVolume {
            size_y: 96,
            temperature: &t,
            humidity: &h_all_tied,
            continentalness: &zero,
            erosion: &zero,
            depth: DepthSamples::Column2D(&d2d),
            weirdness: &zero,
        };
        let mut map_all_tied = vec![0u8; 96 * 16];
        super::fill_overworld_columnar(grid, &vol_all_tied, None, &mut map_all_tied);
        let (want_surface, _, _) =
            super::overworld_grid_eval(grid, &[-9000, 2000, 0, 0, 4999, 0, 0], None);
        assert!(map_all_tied.iter().all(|&id| id == want_surface));
    }

    #[test]
    fn overworld_point_query_preserves_last_result_until_reset() {
        let grid = &super::OVERWORLD_BIOME_GRID;
        let tied_point = [-9000, 2000, 0, 0, 4999, 0, 0];
        let (want_surface, _, _) = super::overworld_grid_eval(grid, &tied_point, None);

        super::reset_last_biome_leaf();
        let ow = MultiNoiseBiomeSupplier::OVERWORLD;
        assert_eq!(
            ow.biome_id_from_point(&[-9000, 7500, 0, 0, 4999, 0, 0]),
            Biome::LUSH_CAVES.id
        );
        assert_eq!(ow.biome_id_from_point(&tied_point), Biome::LUSH_CAVES.id);

        // Querying Nether must not clobber Overworld's cached leaf.
        let _ = MultiNoiseBiomeSupplier::NETHER.biome_id_from_point(&[0; 7]);
        assert_eq!(ow.biome_id_from_point(&tied_point), Biome::LUSH_CAVES.id);

        super::reset_last_biome_leaf();
        assert_eq!(ow.biome_id_from_point(&tied_point), want_surface);
    }
}
