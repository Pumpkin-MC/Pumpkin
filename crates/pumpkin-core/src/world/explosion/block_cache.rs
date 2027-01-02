//! Cached chunk region, ray-march lookup tables, bitboard exposure oracle, and brick DDA.

use std::{
    cell::{Cell, RefCell},
    sync::{Arc, LazyLock},
};

use super::{
    RAY_COUNT, RAY_STEP_DECAY,
    vectorised::{simd_floor_i32, vectorised},
};

use pumpkin_data::{
    Block, BlockState, BlockStateId, block_properties::COLLISION_SHAPES, fluid::Fluid,
};
use pumpkin_util::math::{
    boundingbox::BoundingBox, position::BlockPos, vector2::Vector2, vector3::Vector3,
};
use pumpkin_world::{
    chunk::{
        ChunkData,
        palette::{BlockPalette, PalettedContainer},
    },
    world::BlockAccessor,
};
use rustc_hash::FxHashMap;
use uuid::Uuid;

use crate::{entity::EntityBase, world::World};

/// Cached per-block ray-march info for custom calculators / rail-preserving blasts.
#[derive(Clone, Copy)]
pub(super) struct CachedRayBlock {
    /// `f32::NAN` => empty (air + empty fluid); `f32::NEG_INFINITY` => free (can explode, 0 cost);
    /// otherwise the precomputed `(resistance + 0.3) * 0.3` ray step cost.
    pub(super) cost: f32,
    pub(super) protects_rail: bool,
    pub(super) added: bool,
}

pub(super) const RAY_STAMP_MASK: u32 = 0x3FFF_FFFF;
pub(super) const RAY_FLAG_PROTECTS_RAIL: u32 = 1 << 30;
pub(super) const RAY_FLAG_ADDED: u32 = 1 << 31;

const COLLIDER_EMPTY: u8 = 0;
const COLLIDER_FULL_CUBE: u8 = 1;
const COLLIDER_COMPLEX: u8 = 2;

type SlabParams = (Vector3<f64>, Option<f64>, Option<f64>, Option<f64>);

#[inline]
fn make_slab_params(from: Vector3<f64>, delta: Vector3<f64>) -> SlabParams {
    (
        from + delta * 0.001,
        (delta.x.abs() >= 1e-8).then_some(1.0 / delta.x),
        (delta.y.abs() >= 1e-8).then_some(1.0 / delta.y),
        (delta.z.abs() >= 1e-8).then_some(1.0 / delta.z),
    )
}

#[inline]
pub(super) fn fast_floor_i32(x: f64) -> i32 {
    simd_floor_i32::<false>(x)
}

/// Precomputed `(max(block.blast_resistance, fluid.blast_resistance) + 0.3) * 0.3` for every
/// `BlockStateId`, matching `DefaultExplosionDamageCalculator`.
///
/// Encoding:
/// - `f32::NAN`: air with empty fluid (no attenuation, never added).
/// - `f32::NEG_INFINITY`: zero-cost destructible block (no attenuation, can be added).
/// - finite `>= 0.0`: normal ray step cost.
pub(super) static DEFAULT_RAY_COST: LazyLock<Box<[f32]>> = LazyLock::new(|| {
    let count = usize::from(BlockStateId::COUNT);
    let mut table = Vec::with_capacity(count);
    for raw in 0..BlockStateId::COUNT {
        let state_id = BlockStateId::new_or_air(raw);
        let (block, state) = BlockState::from_id_with_block(state_id);
        let (_fluid, fluid_state) = Fluid::fluid_state_of(state_id);
        let cost = if state.is_air() && fluid_state.is_empty {
            f32::NAN
        } else if block.default_state.is_air() && fluid_state.is_empty {
            f32::NEG_INFINITY
        } else {
            let r = fluid_state.blast_resistance.max(block.blast_resistance);
            (r + 0.3) * 0.3
        };
        table.push(cost);
    }
    table.into_boxed_slice()
});

/// Encodes `Option<f32>` blast resistance into the ray-march cost sentinel format:
/// - `None` (free destructible) => `f32::NEG_INFINITY` (no attenuation, can be added).
/// - `Some(r)` with `NaN` or `+inf` => `f32::INFINITY` (kills ray immediately, never added).
/// - `Some(r)` overflowing to `-inf` => `f32::MIN` (distinct from the `None` sentinel).
/// - otherwise `(r + 0.3) * 0.3`.
#[inline]
pub(super) fn encode_resistance(resistance: Option<f32>) -> f32 {
    resistance.map_or(f32::NEG_INFINITY, |r| {
        let cost = (r + 0.3) * 0.3;
        if cost.is_nan() || cost == f32::INFINITY {
            f32::INFINITY
        } else if cost == f32::NEG_INFINITY {
            f32::MIN
        } else {
            cost
        }
    })
}

/// Per-blast stamp-versioned ray-cost cache when an exploding source entity may override
/// `EntityBase::get_block_explosion_resistance`, avoiding per-step virtual dispatch without
/// requiring any extra trait flags on `EntityBase`.
pub(super) struct SourceCostCache {
    stamp: u32,
    stamps: Box<[u32]>,
    costs: Box<[f32]>,
}

impl SourceCostCache {
    pub(super) fn new() -> Self {
        let count = usize::from(BlockStateId::COUNT);
        Self {
            stamp: 0,
            stamps: vec![0; count].into_boxed_slice(),
            costs: vec![0.0; count].into_boxed_slice(),
        }
    }

    pub(super) fn next_blast(&mut self) {
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.stamps.fill(0);
            self.stamp = 1;
        }
    }

    #[inline]
    pub(super) fn cost(&mut self, source: &dyn EntityBase, state_id: BlockStateId) -> f32 {
        let idx = usize::from(state_id.as_u16());
        if self.stamps[idx] == self.stamp {
            return self.costs[idx];
        }
        self.fill(source, state_id, idx)
    }

    #[cold]
    #[inline(never)]
    fn fill(&mut self, source: &dyn EntityBase, state_id: BlockStateId, idx: usize) -> f32 {
        let default_cost = DEFAULT_RAY_COST[idx];
        let cost = if default_cost > f32::NEG_INFINITY {
            let (block, _) = BlockState::from_id_with_block(state_id);
            let (_fluid, fluid_state) = Fluid::fluid_state_of(state_id);
            let base = fluid_state.blast_resistance.max(block.blast_resistance);
            encode_resistance(Some(source.get_block_explosion_resistance(block, base)))
        } else {
            default_cost
        };
        self.stamps[idx] = self.stamp;
        self.costs[idx] = cost;
        cost
    }
}

pub(super) enum RayCostLookup<'a> {
    Static(&'static [f32]),
    WithSource {
        source: &'a dyn EntityBase,
        cache: &'a mut SourceCostCache,
    },
}

impl RayCostLookup<'_> {
    #[inline]
    pub(super) fn cost(&mut self, state_id: BlockStateId) -> f32 {
        match self {
            Self::Static(table) => table[usize::from(state_id.as_u16())],
            Self::WithSource { source, cache } => cache.cost(*source, state_id),
        }
    }
}

/// Precomputed exposure collider classification for every `BlockStateId`.
static COLLIDER_CLASS_TABLE: LazyLock<Box<[u8]>> = LazyLock::new(|| {
    let count = usize::from(BlockStateId::COUNT);
    let mut table = Vec::with_capacity(count);
    for raw in 0..BlockStateId::COUNT {
        table.push(classify_state(BlockStateId::new_or_air(raw)));
    }
    table.into_boxed_slice()
});

#[inline]
fn section_range(
    min_y: i32,
    max_y: i32,
    section_min_y: i32,
    len: usize,
) -> Option<std::ops::RangeInclusive<usize>> {
    if len == 0 || min_y > max_y || max_y < section_min_y {
        return None;
    }
    let start = ((min_y - section_min_y) >> 4).max(0) as usize;
    let end = (((max_y - section_min_y) >> 4).max(0) as usize).min(len - 1);
    (start <= end).then_some(start..=end)
}

#[inline]
fn is_air_section(section: &BlockPalette) -> bool {
    matches!(
        section,
        PalettedContainer::Homogeneous(id)
            if *id == BlockStateId::AIR || BlockState::from_id(*id).is_air()
    )
}

// Keep dynamic-collider blocks (any block with custom shape logic in
// `pumpkin_world::clip::check_block` / `has_collider_hit`, currently `MOVING_PISTON`)
// classified as `COLLIDER_COMPLEX` so exposure rays always delegate to `has_collider_hit`
// (preserving `ExplosionChunks`'s `BlockAccessor` semantics with `master`).
#[inline]
fn classify_state(state_id: BlockStateId) -> u8 {
    if state_id == BlockStateId::AIR {
        return COLLIDER_EMPTY;
    }
    let (block, state) = BlockState::from_id_with_block(state_id);
    if block == &Block::MOVING_PISTON {
        return COLLIDER_COMPLEX;
    }
    if state.collision_shapes.is_empty() {
        return COLLIDER_EMPTY;
    }
    if state.is_full_cube() && state.collision_shapes.len() == 1 && !block.has_shape_offset() {
        let shape = COLLISION_SHAPES[state.collision_shapes[0] as usize];
        if shape.min.x == 0.0
            && shape.min.y == 0.0
            && shape.min.z == 0.0
            && shape.max.x == 1.0
            && shape.max.y == 1.0
            && shape.max.z == 1.0
        {
            return COLLIDER_FULL_CUBE;
        }
    }
    COLLIDER_COMPLEX
}

#[inline]
fn collider_of(table: &[u8], state_id: BlockStateId) -> u8 {
    table[usize::from(state_id.as_u16())]
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct ChunkRegionHeader {
    world_uuid: Uuid,
    world_age: i64,
    bounds: [i32; 4], // [min_x, min_z, width, depth]
}

/// Loaded chunks around an explosion, paired with a reusable flat voxel snapshot,
/// row bitboards for exposure short-circuits, and 4x4x4 brick-skipping DDA.
pub(super) struct ExplosionChunks<'w> {
    world: &'w World,
    header: ChunkRegionHeader,
    air_min_y: i32,
    air_max_y: i32,
    air_checked: bool,
    all_sections_air: bool,
    chunks: Vec<Option<Arc<ChunkData>>>,
    chunk_ids: Vec<u64>,
    chunk_revs: Vec<u64>,
    cache: Option<BlockCache>,
}

pub(super) struct BlockCache {
    world_uuid: Uuid,
    origin: [i32; 3],
    side: i32,
    snap_bounds: [i32; 4],
    snap_ids: Vec<u64>,
    snap_revs: Vec<u64>,
    has_states: bool,
    has_colliders: bool,
    has_air_info: bool,
    air_min_y: i32,
    air_max_y: i32,
    all_sections_air: bool,
    states: Vec<BlockStateId>,
    collider_class: Vec<u8>,
    non_air_y_mask: u64,
    solid_rows: Vec<u64>,
    full_rows: Vec<u64>,
    brick_origin: [i32; 3],
    brick_dims: [usize; 3],
    brick_solid: Vec<u64>,
    bricks_ready: bool,
    ray_meta: Vec<u32>,
    ray_costs: Vec<f32>,
    ray_stamp: u32,
    added_bits: Vec<u64>,
}

thread_local! {
    static REUSABLE_BLOCK_CACHE: Cell<Option<BlockCache>> = const { Cell::new(None) };
    static EXPOSURE_CACHE: RefCell<ExposureCache> = RefCell::new(ExposureCache::default());
}

type ExposureKey = ([u64; 3], [u64; 6]);

#[derive(Default)]
struct ExposureCache {
    header: ChunkRegionHeader,
    chunk_ids: Vec<u64>,
    chunk_revs: Vec<u64>,
    values: FxHashMap<ExposureKey, f32>,
}

impl ExposureCache {
    const MAX_ENTRIES: usize = 8192;

    fn sync(&mut self, header: ChunkRegionHeader, ids: &[u64], revs: &[u64]) {
        if self.header == header && self.chunk_ids == ids && self.chunk_revs == revs {
            return;
        }
        self.header = header;
        self.chunk_ids.clear();
        self.chunk_ids.extend_from_slice(ids);
        self.chunk_revs.clear();
        self.chunk_revs.extend_from_slice(revs);
        self.values.clear();
    }
}

impl BlockCache {
    /// Covers explosions up to power 11; larger blasts use `ExplosionChunks::exploded_positions_direct`.
    const MAX_SIDE: i32 = 48;
    const MAX_RETAINED_LEN: usize = 120_000;

    fn acquire(
        world_uuid: Uuid,
        center: Vector3<f64>,
        radius: f64,
        bounds: [i32; 4],
        chunk_ids: &[u64],
        chunk_revs: &[u64],
    ) -> Option<Self> {
        if !radius.is_finite()
            || radius < 0.0
            || radius > f64::from(Self::MAX_SIDE)
            || !center.x.is_finite()
            || !center.y.is_finite()
            || !center.z.is_finite()
        {
            return None;
        }
        let req_radius = radius.ceil() as i32;
        let req_side = 2 * req_radius + 1;
        if req_side <= 0 || req_side > Self::MAX_SIDE {
            return None;
        }
        let req_origin = [
            fast_floor_i32(center.x).checked_sub(req_radius)?,
            fast_floor_i32(center.y).checked_sub(req_radius)?,
            fast_floor_i32(center.z).checked_sub(req_radius)?,
        ];
        let req_max = [
            req_origin[0].checked_add(req_side - 1)?,
            req_origin[1].checked_add(req_side - 1)?,
            req_origin[2].checked_add(req_side - 1)?,
        ];

        let mut cache = REUSABLE_BLOCK_CACHE.take().unwrap_or_else(|| Self {
            world_uuid: Uuid::nil(),
            origin: req_origin,
            side: req_side,
            snap_bounds: [0; 4],
            snap_ids: Vec::new(),
            snap_revs: Vec::new(),
            has_states: false,
            has_colliders: false,
            has_air_info: false,
            air_min_y: 0,
            air_max_y: -1,
            all_sections_air: false,
            states: Vec::new(),
            collider_class: Vec::new(),
            non_air_y_mask: 0,
            solid_rows: Vec::new(),
            full_rows: Vec::new(),
            brick_origin: [0; 3],
            brick_dims: [0; 3],
            brick_solid: Vec::new(),
            bricks_ready: false,
            ray_meta: Vec::new(),
            ray_costs: Vec::new(),
            ray_stamp: 0,
            added_bits: Vec::new(),
        });

        let [cur_min_x, cur_min_z, cur_w, cur_d] = bounds;
        let cache_in_cur_chunks = (cache.origin[0] >> 4) >= cur_min_x
            && ((cache.origin[0] + cache.side - 1) >> 4) < cur_min_x + cur_w
            && (cache.origin[2] >> 4) >= cur_min_z
            && ((cache.origin[2] + cache.side - 1) >> 4) < cur_min_z + cur_d;

        let reusable = (cache.has_states || cache.has_air_info)
            && cache.world_uuid == world_uuid
            && cache_in_cur_chunks
            && (0..3).all(|a| {
                req_origin[a] >= cache.origin[a] && req_max[a] < cache.origin[a] + cache.side
            })
            && Self::chunks_match(
                cache.snap_bounds,
                &cache.snap_ids,
                &cache.snap_revs,
                bounds,
                chunk_ids,
                chunk_revs,
            );

        if !reusable {
            let side = req_side;
            let needed = (side * side * side) as usize;
            let row_count = (side * side) as usize;
            let bit_words = needed.div_ceil(64);
            cache.world_uuid = world_uuid;
            cache.origin = req_origin;
            cache.side = side;
            cache.has_states = false;
            cache.has_colliders = false;
            cache.has_air_info = false;
            cache.all_sections_air = false;
            cache.bricks_ready = false;
            if cache.states.len() < needed {
                cache.states.resize(needed, BlockStateId::AIR);
                cache.collider_class.resize(needed, COLLIDER_EMPTY);
                cache.ray_meta.resize(needed, 0);
                cache.ray_costs.resize(needed, 0.0);
            }
            if cache.solid_rows.len() < row_count {
                cache.solid_rows.resize(row_count, 0);
                cache.full_rows.resize(row_count, 0);
            }
            if cache.added_bits.len() < bit_words {
                cache.added_bits.resize(bit_words, 0);
            }
        }
        cache.next_ray_pass();
        Some(cache)
    }

    fn chunks_match(
        prev_bounds: [i32; 4],
        prev_ids: &[u64],
        prev_revs: &[u64],
        cur_bounds: [i32; 4],
        cur_ids: &[u64],
        cur_revs: &[u64],
    ) -> bool {
        if prev_bounds == cur_bounds {
            return prev_ids == cur_ids && prev_revs == cur_revs;
        }
        let [p_min_x, p_min_z, p_w, p_d] = prev_bounds;
        let [c_min_x, c_min_z, c_w, c_d] = cur_bounds;
        if c_min_x < p_min_x
            || c_min_z < p_min_z
            || c_min_x + c_w > p_min_x + p_w
            || c_min_z + c_d > p_min_z + p_d
        {
            return false;
        }
        for dz in 0..c_d {
            let pz = (c_min_z + dz - p_min_z) as usize;
            let cz = dz as usize;
            for dx in 0..c_w {
                let px = (c_min_x + dx - p_min_x) as usize;
                let cx = dx as usize;
                let p_idx = pz * p_w as usize + px;
                let c_idx = cz * c_w as usize + cx;
                if prev_ids[p_idx] != cur_ids[c_idx] || prev_revs[p_idx] != cur_revs[c_idx] {
                    return false;
                }
            }
        }
        true
    }

    #[inline]
    fn index(&self, position: &BlockPos) -> Option<usize> {
        let dx = position.0.x - self.origin[0];
        let dy = position.0.y - self.origin[1];
        let dz = position.0.z - self.origin[2];
        ((0..self.side).contains(&dx)
            && (0..self.side).contains(&dy)
            && (0..self.side).contains(&dz))
        .then(|| ((dy * self.side + dz) * self.side + dx) as usize)
    }

    fn next_ray_pass(&mut self) {
        let stamp = self.ray_stamp + 1;
        if stamp > RAY_STAMP_MASK {
            self.ray_meta.fill(0);
            self.ray_stamp = 1;
        } else {
            self.ray_stamp = stamp;
        }
    }
}

impl Drop for ExplosionChunks<'_> {
    fn drop(&mut self) {
        if let Some(cache) = self.cache.take()
            && cache.states.capacity() <= BlockCache::MAX_RETAINED_LEN
        {
            REUSABLE_BLOCK_CACHE.set(Some(cache));
        }
    }
}

/// Borrowed flat snapshot of the cached cube for fast zero-atomic ray marching.
pub(super) struct FlatVoxelGrid<'a> {
    pub(super) origin: [i32; 3],
    pub(super) side: i32,
    pub(super) states: &'a [BlockStateId],
    pub(super) non_air_y_mask: u64,
    pub(super) added_bits: &'a mut [u64],
}

/// Borrowed flat snapshot paired with per-voxel ray-block cache arrays for custom calculators.
pub(super) struct FlatDynamicGrid<'a> {
    pub(super) origin: [i32; 3],
    pub(super) side: i32,
    pub(super) states: &'a [BlockStateId],
    pub(super) non_air_y_mask: u64,
    pub(super) ray_meta: &'a mut [u32],
    pub(super) ray_costs: &'a mut [f32],
    pub(super) ray_stamp: u32,
}

impl<'w> ExplosionChunks<'w> {
    /// Looks up the chunks within `radius` blocks of `center` horizontally.
    pub(super) fn around(world: &'w World, center: Vector3<f64>, radius: f64) -> Self {
        let safe_radius = if radius.is_finite() && radius >= 0.0 {
            radius.ceil()
        } else {
            0.0
        };
        let rad_i = safe_radius as i32;
        let cx0 = fast_floor_i32(center.x);
        let cz0 = fast_floor_i32(center.z);
        // Size the chunk grid from `safe_radius` so `self.chunks` strictly covers `BlockCache`.
        let (min_x, max_x) = (
            cx0.saturating_sub(rad_i) >> 4,
            cx0.saturating_add(rad_i) >> 4,
        );
        let (min_z, max_z) = (
            cz0.saturating_sub(rad_i) >> 4,
            cz0.saturating_add(rad_i) >> 4,
        );
        let (width, depth) = (max_x - min_x + 1, max_z - min_z + 1);
        let len = (width * depth).max(0) as usize;
        let mut chunks = Vec::with_capacity(len);
        let mut chunk_ids = Vec::with_capacity(len);
        let mut chunk_revs = Vec::with_capacity(len);

        let air_min_y = (fast_floor_i32(center.y - safe_radius - 1.0)).max(world.get_bottom_y());
        let air_max_y = (fast_floor_i32(center.y + safe_radius + 1.0)).min(world.get_top_y());

        for z in min_z..=max_z {
            for x in min_x..=max_x {
                let chunk = world
                    .level
                    .read_chunk_sync(&Vector2::new(x, z), std::clone::Clone::clone);
                let (id, rev) = chunk.as_ref().map_or((0, 0), |c| {
                    (c.section.instance_id(), c.section.block_revision())
                });
                chunk_ids.push(id);
                chunk_revs.push(rev);
                chunks.push(chunk);
            }
        }
        let bounds = [min_x, min_z, width, depth];
        let cache =
            BlockCache::acquire(world.uuid, center, radius, bounds, &chunk_ids, &chunk_revs);
        let (air_checked, all_sections_air) = cache.as_ref().map_or((false, false), |c| {
            if c.has_air_info && air_min_y >= c.air_min_y && air_max_y <= c.air_max_y {
                (true, c.all_sections_air)
            } else {
                (false, false)
            }
        });
        Self {
            world,
            header: ChunkRegionHeader {
                world_uuid: world.uuid,
                world_age: world.get_world_age(),
                bounds,
            },
            air_min_y,
            air_max_y,
            air_checked,
            all_sections_air,
            chunks,
            chunk_ids,
            chunk_revs,
            cache,
        }
    }

    #[inline]
    pub(super) const fn cached_all_air(&self) -> bool {
        self.air_checked && self.all_sections_air
    }

    /// Lazily checks whether every chunk section in the explosion's Y span is homogeneous air,
    /// caching the result in `BlockCache` so subsequent blasts skip section locks.
    pub(super) fn check_all_air(&mut self) -> bool {
        if self.air_checked {
            return self.all_sections_air;
        }
        let mut all_air = true;
        if self.air_min_y <= self.air_max_y {
            for (chunk, &expected_rev) in self.chunks.iter().zip(&self.chunk_revs) {
                let Some(c) = chunk else {
                    continue;
                };
                // Read `block_revision` while holding `block_sections.read()` so a concurrent
                // write cannot slip between the revision check and the air scan.
                let sections = c
                    .section
                    .block_sections
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if c.section.block_revision() != expected_rev {
                    all_air = false;
                    break;
                }
                if let Some(range) = section_range(
                    self.air_min_y,
                    self.air_max_y,
                    c.section.min_y,
                    sections.len(),
                ) && !sections[range].iter().all(is_air_section)
                {
                    all_air = false;
                    break;
                }
            }
        }
        self.air_checked = true;
        self.all_sections_air = all_air;
        if let Some(cache) = self.cache.as_mut() {
            if !cache.has_states && !cache.has_air_info {
                cache.snap_bounds = self.header.bounds;
                cache.snap_ids.clear();
                cache.snap_ids.extend_from_slice(&self.chunk_ids);
                cache.snap_revs.clear();
                cache.snap_revs.extend_from_slice(&self.chunk_revs);
            }
            if !cache.has_air_info {
                cache.has_air_info = true;
                cache.air_min_y = self.air_min_y;
                cache.air_max_y = self.air_max_y;
                cache.all_sections_air = all_air;
            }
        }
        all_air
    }

    pub(super) fn ensure_snapshot(&mut self) -> bool {
        let all_air = self.cached_all_air();
        let Some(cache) = self.cache.as_mut() else {
            return false;
        };
        if cache.has_states {
            return true;
        }
        let side = cache.side;
        let total = (side * side * side) as usize;
        cache.states[..total].fill(BlockStateId::AIR);
        cache.non_air_y_mask = 0;

        if !all_air {
            const MIN_HORIZ: i32 = -30_000_000;
            const MAX_HORIZ: i32 = 29_999_999;
            let [ox, oy, oz] = cache.origin;
            let [min_x, min_z, width, depth] = self.header.bounds;
            let clamped_min_y = oy.max(self.world.get_bottom_y());
            let clamped_max_y = (oy + side - 1).min(self.world.get_top_y());

            if clamped_min_y <= clamped_max_y {
                for dz in 0..depth {
                    let z0 = ((min_z + dz) << 4).max(oz).max(MIN_HORIZ);
                    let z1 = (((min_z + dz) << 4) + 15).min(oz + side - 1).min(MAX_HORIZ);
                    if z0 > z1 {
                        continue;
                    }
                    for dx in 0..width {
                        let x0 = ((min_x + dx) << 4).max(ox).max(MIN_HORIZ);
                        let x1 = (((min_x + dx) << 4) + 15).min(ox + side - 1).min(MAX_HORIZ);
                        if x0 > x1 {
                            continue;
                        }
                        if let Some(chunk) = &self.chunks[(dz * width + dx) as usize] {
                            Self::copy_chunk_states_into_cache(
                                chunk,
                                cache,
                                [x0, clamped_min_y, z0],
                                [x1, clamped_max_y, z1],
                            );
                        }
                    }
                }
            }
        }

        cache.snap_bounds = self.header.bounds;
        cache.snap_ids.clear();
        cache.snap_ids.extend_from_slice(&self.chunk_ids);
        cache.snap_revs.clear();
        cache.snap_revs.extend_from_slice(&self.chunk_revs);
        cache.has_states = true;
        cache.has_colliders = false;
        cache.bricks_ready = false;
        true
    }

    fn copy_chunk_states_into_cache(
        chunk: &ChunkData,
        cache: &mut BlockCache,
        min: [i32; 3],
        max: [i32; 3],
    ) {
        let side = cache.side as usize;
        let [ox, oy, oz] = cache.origin;
        let section_min_y = chunk.section.min_y;
        let sections = chunk
            .section
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(range) = section_range(min[1], max[1], section_min_y, sections.len()) else {
            return;
        };
        let start_sec = *range.start();
        let x_len = (max[0] - min[0] + 1) as usize;
        let x_off = (min[0] - ox) as usize;
        let rx_start = (min[0] & 15) as usize;

        for (offset, section) in sections[range].iter().enumerate() {
            if matches!(section, PalettedContainer::Homogeneous(id) if *id == BlockStateId::AIR) {
                continue;
            }
            let is_homogeneous_non_air = matches!(section, PalettedContainer::Homogeneous(_));
            let sec_base_y = section_min_y + ((start_sec + offset) * BlockPalette::SIZE) as i32;
            let y0 = sec_base_y.max(min[1]);
            let y1 = (sec_base_y + BlockPalette::SIZE as i32 - 1).min(max[1]);
            if is_homogeneous_non_air {
                let ly0 = (y0 - oy) as u32;
                let y_span = (y1 - y0 + 1) as u32;
                cache.non_air_y_mask |= if y_span >= 64 {
                    u64::MAX
                } else {
                    ((1u64 << y_span) - 1) << ly0
                };
            }
            for y in y0..=y1 {
                let ry = (y - sec_base_y) as usize;
                let ly = (y - oy) as usize;
                let cy_off = ly * side;
                let mut y_has_non_air =
                    is_homogeneous_non_air || ((cache.non_air_y_mask >> ly) & 1) != 0;
                for z in min[2]..=max[2] {
                    let rz = (z & 15) as usize;
                    let start = (cy_off + (z - oz) as usize) * side + x_off;
                    let slice = &mut cache.states[start..start + x_len];
                    section.copy_x_row(rx_start, ry, rz, slice);
                    if !y_has_non_air && slice.iter().any(|&st| st != BlockStateId::AIR) {
                        y_has_non_air = true;
                    }
                }
                if y_has_non_air {
                    cache.non_air_y_mask |= 1u64 << ly;
                }
            }
        }
    }

    pub(super) fn ensure_exposure_oracle(&mut self) {
        if self.cached_all_air() {
            return;
        }
        if !self.ensure_snapshot() {
            return;
        }
        let Some(cache) = self.cache.as_mut() else {
            return;
        };
        let side = cache.side;
        let side_usize = side as usize;
        if !cache.has_colliders {
            let total = side_usize * side_usize * side_usize;
            let rows = side_usize * side_usize;
            cache.collider_class[..total].fill(COLLIDER_EMPTY);
            cache.solid_rows[..rows].fill(0);
            cache.full_rows[..rows].fill(0);

            let collider_table = &*COLLIDER_CLASS_TABLE;
            for yz in 0..rows {
                let row_start = yz * side_usize;
                let mut s_bits = 0u64;
                let mut f_bits = 0u64;
                let states_row = &cache.states[row_start..row_start + side_usize];
                let class_row = &mut cache.collider_class[row_start..row_start + side_usize];
                for lx in 0..side_usize {
                    let st = states_row[lx];
                    if st == BlockStateId::AIR {
                        continue;
                    }
                    let cls = collider_of(collider_table, st);
                    if cls != COLLIDER_EMPTY {
                        class_row[lx] = cls;
                        let bit = 1u64 << lx;
                        s_bits |= bit;
                        if cls == COLLIDER_FULL_CUBE {
                            f_bits |= bit;
                        }
                    }
                }
                cache.solid_rows[yz] = s_bits;
                cache.full_rows[yz] = f_bits;
            }
            cache.has_colliders = true;
            cache.bricks_ready = false;
        }
        if !cache.bricks_ready {
            let [ox, oy, oz] = cache.origin;
            let brick_origin = [ox & !3, oy & !3, oz & !3];
            let dims = [
                (((ox + side - 1) >> 2) - (brick_origin[0] >> 2) + 1) as usize,
                (((oy + side - 1) >> 2) - (brick_origin[1] >> 2) + 1) as usize,
                (((oz + side - 1) >> 2) - (brick_origin[2] >> 2) + 1) as usize,
            ];
            let total_bricks = dims[0] * dims[1] * dims[2];
            if cache.brick_solid.len() < total_bricks {
                cache.brick_solid.resize(total_bricks, 0);
            }
            cache.brick_solid[..total_bricks].fill(0);
            cache.brick_origin = brick_origin;
            cache.brick_dims = dims;

            let x_shift = (ox - brick_origin[0]) as u32;
            for y in 0..side_usize {
                let wy = oy + y as i32;
                let by = ((wy - brick_origin[1]) >> 2) as usize;
                let ly = (wy & 3) as u32;
                let y_off = y * side_usize;
                for z in 0..side_usize {
                    let row = cache.solid_rows[y_off + z];
                    if row == 0 {
                        continue;
                    }
                    let wz = oz + z as i32;
                    let bz = ((wz - brick_origin[2]) >> 2) as usize;
                    let lz = (wz & 3) as u32;
                    let bit_shift = (ly << 2) | (lz << 4);
                    let b_row = (by * dims[2] + bz) * dims[0];

                    let mut rem = row << x_shift;
                    while rem != 0 {
                        let bx = (rem.trailing_zeros() >> 2) as usize;
                        let shift = bx * 4;
                        let nibble = (rem >> shift) & 0xF;
                        cache.brick_solid[b_row + bx] |= nibble << bit_shift;
                        rem &= !(0xFu64 << shift);
                    }
                }
            }
            cache.bricks_ready = true;
        }
    }

    /// Returns a flat non-atomic voxel grid with a cleared `added_bits` bitset for fast ray marching.
    pub(super) fn flat_voxel_grid(&mut self) -> Option<FlatVoxelGrid<'_>> {
        if !self.ensure_snapshot() {
            return None;
        }
        let cache = self.cache.as_mut()?;
        let side = cache.side;
        let total = (side * side * side) as usize;
        let words = total.div_ceil(64);
        cache.added_bits[..words].fill(0);
        Some(FlatVoxelGrid {
            origin: cache.origin,
            side,
            states: &cache.states[..total],
            non_air_y_mask: cache.non_air_y_mask,
            added_bits: &mut cache.added_bits[..words],
        })
    }

    /// Returns a flat voxel grid with per-voxel ray-block cache arrays for custom calculators.
    pub(super) fn flat_dynamic_grid(&mut self) -> Option<FlatDynamicGrid<'_>> {
        if !self.ensure_snapshot() {
            return None;
        }
        let cache = self.cache.as_mut()?;
        let side = cache.side;
        let total = (side * side * side) as usize;
        Some(FlatDynamicGrid {
            origin: cache.origin,
            side,
            states: &cache.states[..total],
            non_air_y_mask: cache.non_air_y_mask,
            ray_meta: &mut cache.ray_meta[..total],
            ray_costs: &mut cache.ray_costs[..total],
            ray_stamp: cache.ray_stamp,
        })
    }

    /// Returns `Some(1.0)` when the ray bounding box is collider-free, `Some(0.0)` when `center`
    /// is inside a full cube or separated from `bbox` by a full-cube wall, or `None` otherwise.
    #[expect(
        clippy::too_many_lines,
        reason = "three bitboard short-circuits share shifted sample bounds and local row masks"
    )]
    pub(super) fn fast_exposure_oracle(
        &self,
        center: &Vector3<f64>,
        bbox: &BoundingBox,
    ) -> Option<f32> {
        if bbox.min.x > bbox.max.x || bbox.min.y > bbox.max.y || bbox.min.z > bbox.max.z {
            return None;
        }
        let step_x = 1.0 / ((bbox.max.x - bbox.min.x) * 2.0 + 1.0);
        let step_y = 1.0 / ((bbox.max.y - bbox.min.y) * 2.0 + 1.0);
        let step_z = 1.0 / ((bbox.max.z - bbox.min.z) * 2.0 + 1.0);
        if step_x < 0.0 || step_y < 0.0 || step_z < 0.0 {
            return None;
        }
        // Vanilla shifts X/Z sample points by `offset_x`/`offset_z`, which can extend past
        // `bbox.max` on narrow entities (`width < 0.5`, e.g. items, chickens, baby rabbits).
        let offset_x = (1.0 - (1.0 / step_x).floor() * step_x) / 2.0;
        let offset_z = (1.0 - (1.0 / step_z).floor() * step_z) / 2.0;
        let sample_box = BoundingBox::new(
            Vector3::new(bbox.min.x + offset_x, bbox.min.y, bbox.min.z + offset_z),
            Vector3::new(bbox.max.x + offset_x, bbox.max.y, bbox.max.z + offset_z),
        );
        if !self.is_in_chunk_bounds(center, &sample_box) {
            return None;
        }
        let r_min = [
            fast_floor_i32(center.x.min(sample_box.min.x) - 1.0e-5),
            fast_floor_i32(center.y.min(sample_box.min.y) - 1.0e-5),
            fast_floor_i32(center.z.min(sample_box.min.z) - 1.0e-5),
        ];
        let r_max = [
            fast_floor_i32(center.x.max(sample_box.max.x) + 1.0e-5),
            fast_floor_i32(center.y.max(sample_box.max.y) + 1.0e-5),
            fast_floor_i32(center.z.max(sample_box.max.z) + 1.0e-5),
        ];
        if self.cached_all_air() && r_min[1] >= self.air_min_y && r_max[1] <= self.air_max_y {
            return Some(1.0);
        }
        let cache = self.cache.as_ref()?;
        if !cache.has_colliders {
            return None;
        }
        let side = cache.side;
        if (0..3).any(|a| r_min[a] < cache.origin[a] || r_max[a] >= cache.origin[a] + side) {
            return None;
        }

        let side_usize = side as usize;
        let lmin = [
            (r_min[0] - cache.origin[0]) as usize,
            (r_min[1] - cache.origin[1]) as usize,
            (r_min[2] - cache.origin[2]) as usize,
        ];
        let lmax = [
            (r_max[0] - cache.origin[0]) as usize,
            (r_max[1] - cache.origin[1]) as usize,
            (r_max[2] - cache.origin[2]) as usize,
        ];
        let x_span = lmax[0] - lmin[0] + 1;
        let x_mask = if x_span == 64 {
            u64::MAX
        } else {
            ((1u64 << x_span) - 1) << lmin[0]
        };

        // Clear cavity: no collidable blocks anywhere in the ray bounding box.
        let mut clear = true;
        'clear_scan: for y in lmin[1]..=lmax[1] {
            let y_off = y * side_usize;
            for z in lmin[2]..=lmax[2] {
                if (cache.solid_rows[y_off + z] & x_mask) != 0 {
                    clear = false;
                    break 'clear_scan;
                }
            }
        }
        if clear {
            return Some(1.0);
        }

        // Center strictly inside a full cube and separated from sample points blocks every ray.
        let c = [center.x, center.y, center.z];
        let bmin = [sample_box.min.x, sample_box.min.y, sample_box.min.z];
        let bmax = [sample_box.max.x, sample_box.max.y, sample_box.max.z];
        let separated_from_bbox =
            (0..3).any(|a| c[a] < bmin[a] - 1.0e-3 || c[a] > bmax[a] + 1.0e-3);
        if separated_from_bbox {
            let ex = fast_floor_i32(c[0]);
            let ey = fast_floor_i32(c[1]);
            let ez = fast_floor_i32(c[2]);
            let strict_inside = (c[0] - f64::from(ex) > 1.0e-5
                && f64::from(ex + 1) - c[0] > 1.0e-5)
                && (c[1] - f64::from(ey) > 1.0e-5 && f64::from(ey + 1) - c[1] > 1.0e-5)
                && (c[2] - f64::from(ez) > 1.0e-5 && f64::from(ez + 1) - c[2] > 1.0e-5);
            if strict_inside
                && let Some(idx) = cache.index(&BlockPos::new(ex, ey, ez))
                && cache.collider_class[idx] == COLLIDER_FULL_CUBE
            {
                return Some(0.0);
            }
        }

        // A 1-voxel-thick plane of full cubes strictly separating `center` and `sample_box`.
        for axis in 0..3 {
            let (p_first, p_second) = if c[axis] < bmin[axis] {
                let e_hi = fast_floor_i32(c[axis] + 1.0e-5);
                let b_lo = fast_floor_i32(bmin[axis] - 1.0e-5);
                if e_hi + 1 > b_lo - 1 {
                    continue;
                }
                (e_hi + 1, b_lo - 1)
            } else if bmax[axis] < c[axis] {
                let b_hi = fast_floor_i32(bmax[axis] + 1.0e-5);
                let e_lo = fast_floor_i32(c[axis] - 1.0e-5);
                if b_hi + 1 > e_lo - 1 {
                    continue;
                }
                (e_lo - 1, b_hi + 1)
            } else {
                continue;
            };

            for plane in [p_first, p_second] {
                let lp = (plane - cache.origin[axis]) as usize;
                let solid_wall = match axis {
                    0 => {
                        let bit = 1u64 << lp;
                        (lmin[1]..=lmax[1]).all(|y| {
                            let y_off = y * side_usize;
                            (lmin[2]..=lmax[2]).all(|z| (cache.full_rows[y_off + z] & bit) != 0)
                        })
                    }
                    1 => {
                        let y_off = lp * side_usize;
                        (lmin[2]..=lmax[2]).all(|z| (cache.full_rows[y_off + z] & x_mask) == x_mask)
                    }
                    _ => (lmin[1]..=lmax[1])
                        .all(|y| (cache.full_rows[y * side_usize + lp] & x_mask) == x_mask),
                };
                if solid_wall {
                    return Some(0.0);
                }
                if p_first == p_second {
                    break;
                }
            }
        }

        None
    }

    /// Computes vanilla explosion exposure over the entity AABB sample grid using 4x4x4
    /// brick-skipping DDA over the snapshotted voxel grid.
    pub(super) fn calculate_exposure_flat(
        &self,
        explosion_pos: &Vector3<f64>,
        bbox: &BoundingBox,
    ) -> f32 {
        let step_x = 1.0 / ((bbox.max.x - bbox.min.x) * 2.0 + 1.0);
        let step_y = 1.0 / ((bbox.max.y - bbox.min.y) * 2.0 + 1.0);
        let step_z = 1.0 / ((bbox.max.z - bbox.min.z) * 2.0 + 1.0);

        if step_x < 0.0 || step_y < 0.0 || step_z < 0.0 {
            return 0.0;
        }

        let offset_x = (1.0 - (1.0 / step_x).floor() * step_x) / 2.0;
        let offset_z = (1.0 - (1.0 / step_z).floor() * step_z) / 2.0;

        let all_finite = [
            explosion_pos.x,
            explosion_pos.y,
            explosion_pos.z,
            bbox.min.x,
            bbox.min.y,
            bbox.min.z,
            bbox.max.x,
            bbox.max.y,
            bbox.max.z,
        ]
        .iter()
        .all(|v| v.is_finite());

        // Check once whether every possible ray endpoint (including the 1-voxel DDA margin)
        // lies strictly inside the snapshotted flat grid.
        let interior_cache = all_finite
            .then(|| self.cache.as_ref().filter(|c| c.has_colliders))
            .flatten()
            .filter(|cache| {
                let [ox, oy, oz] = cache.origin;
                let side = cache.side;
                let min_x = fast_floor_i32(explosion_pos.x.min(bbox.min.x) - 1.0e-5);
                let max_x = fast_floor_i32(explosion_pos.x.max(bbox.max.x + offset_x) + 1.0e-5);
                let min_y = fast_floor_i32(explosion_pos.y.min(bbox.min.y) - 1.0e-5);
                let max_y = fast_floor_i32(explosion_pos.y.max(bbox.max.y) + 1.0e-5);
                let min_z = fast_floor_i32(explosion_pos.z.min(bbox.min.z) - 1.0e-5);
                let max_z = fast_floor_i32(explosion_pos.z.max(bbox.max.z + offset_z) + 1.0e-5);
                min_x > ox
                    && max_x < ox + side - 1
                    && min_y > oy
                    && max_y < oy + side - 1
                    && min_z > oz
                    && max_z < oz + side - 1
            });

        let mut visible_points = 0u32;
        let mut total_points = 0u32;
        let mut last_hit_cube: Option<[i32; 3]> = None;

        let span_x = bbox.max.x - bbox.min.x;
        let span_y = bbox.max.y - bbox.min.y;
        let span_z = bbox.max.z - bbox.min.z;

        let brick_cache = interior_cache.filter(|c| c.bricks_ready);
        let mut k = 0.0;
        while k <= 1.0 {
            let px = bbox.min.x + span_x * k + offset_x;
            let mut l = 0.0;
            while l <= 1.0 {
                let py = bbox.min.y + span_y * l;
                let mut m = 0.0;
                while m <= 1.0 {
                    let pz = bbox.min.z + span_z * m + offset_z;
                    let from = Vector3::new(px, py, pz);
                    let blocked = brick_cache.map_or_else(
                        || pumpkin_world::clip::has_collider_hit(self, from, *explosion_pos),
                        |cache| {
                            self.ray_blocked_interior_bricks(
                                cache,
                                from,
                                *explosion_pos,
                                &mut last_hit_cube,
                            )
                        },
                    );
                    if !blocked {
                        visible_points += 1;
                    }
                    total_points += 1;
                    m += step_z;
                }
                l += step_y;
            }
            k += step_x;
        }

        if total_points == 0 {
            return 0.0;
        }
        visible_points as f32 / total_points as f32
    }

    #[inline]
    fn ray_blocked_interior_bricks(
        &self,
        cache: &BlockCache,
        from: Vector3<f64>,
        to: Vector3<f64>,
        last_hit_cube: &mut Option<[i32; 3]>,
    ) -> bool {
        let delta = to - from;
        if delta.length_squared() < 1.0e-7 {
            return false;
        }

        let mut slab_params: Option<SlabParams> = None;
        if let Some([hx, hy, hz]) = *last_hit_cube {
            let slab = *slab_params.get_or_insert_with(|| make_slab_params(from, delta));
            if strict_unit_cube_hit(from, slab, hx, hy, hz) {
                return true;
            }
        }

        match dda_bricks_kernel(cache, from, to, delta, &mut slab_params, last_hit_cube) {
            0 => false,
            1 => true,
            _ => pumpkin_world::clip::has_collider_hit(self, from, to),
        }
    }

    /// Invalidates cached block states if any held chunk's `block_revision` changed.
    pub(super) fn sync_with_world(&mut self) -> bool {
        let mut changed = false;
        for (chunk, rev_slot) in self.chunks.iter().zip(self.chunk_revs.iter_mut()) {
            let current = chunk.as_ref().map_or(0, |c| c.section.block_revision());
            if *rev_slot != current {
                *rev_slot = current;
                changed = true;
            }
        }
        if changed {
            self.air_checked = false;
            self.all_sections_air = false;
            if let Some(cache) = self.cache.as_mut() {
                cache.has_states = false;
                cache.has_colliders = false;
                cache.has_air_info = false;
                cache.all_sections_air = false;
                cache.bricks_ready = false;
                cache.next_ray_pass();
            }
        }
        changed
    }

    pub(super) fn next_ray_pass(&mut self) {
        if let Some(cache) = self.cache.as_mut() {
            cache.next_ray_pass();
        }
    }

    #[inline]
    pub(super) fn ray_block(
        &mut self,
        position: &BlockPos,
        compute: impl FnOnce(&Self) -> CachedRayBlock,
    ) -> (CachedRayBlock, Option<usize>) {
        let idx = self.cache.as_ref().and_then(|c| c.index(position));
        let Some(idx) = idx else {
            return (compute(self), None);
        };
        if let Some(cache) = self.cache.as_ref() {
            let stamp = cache.ray_stamp;
            let meta = cache.ray_meta[idx];
            if (meta & RAY_STAMP_MASK) == stamp {
                return (
                    CachedRayBlock {
                        cost: cache.ray_costs[idx],
                        protects_rail: (meta & RAY_FLAG_PROTECTS_RAIL) != 0,
                        added: (meta & RAY_FLAG_ADDED) != 0,
                    },
                    Some(idx),
                );
            }
        }
        let entry = compute(self);
        if let Some(cache) = self.cache.as_mut() {
            let packed = cache.ray_stamp
                | if entry.protects_rail {
                    RAY_FLAG_PROTECTS_RAIL
                } else {
                    0
                }
                | if entry.added { RAY_FLAG_ADDED } else { 0 };
            cache.ray_costs[idx] = entry.cost;
            cache.ray_meta[idx] = packed;
        }
        (entry, Some(idx))
    }

    #[inline]
    pub(super) fn mark_ray_block_added(&mut self, idx: usize) {
        if let Some(cache) = self.cache.as_mut() {
            cache.ray_meta[idx] |= RAY_FLAG_ADDED;
        }
    }

    #[inline]
    pub(super) fn is_in_chunk_bounds(&self, center: &Vector3<f64>, bbox: &BoundingBox) -> bool {
        let [min_x, min_z, width, depth] = self.header.bounds;
        let min_bx = f64::from(min_x * 16 + 1);
        let max_bx = f64::from((min_x + width) * 16 - 1);
        let min_bz = f64::from(min_z * 16 + 1);
        let max_bz = f64::from((min_z + depth) * 16 - 1);
        center.x >= min_bx
            && center.x <= max_bx
            && center.z >= min_bz
            && center.z <= max_bz
            && bbox.min.x >= min_bx
            && bbox.max.x <= max_bx
            && bbox.min.z >= min_bz
            && bbox.max.z <= max_bz
    }

    pub(super) fn prepare_exposure_cache(&self) {
        EXPOSURE_CACHE.with_borrow_mut(|cache| {
            cache.sync(self.header, &self.chunk_ids, &self.chunk_revs);
        });
    }

    /// Returns a cached exposure for `(center, bbox)` when all rays lie inside `self.chunks`.
    pub(super) fn cached_exposure(
        &mut self,
        center: &Vector3<f64>,
        bbox: &BoundingBox,
        bbox_bits: [u64; 6],
        compute: impl FnOnce(&mut Self) -> f32,
    ) -> f32 {
        if !self.is_in_chunk_bounds(center, bbox) {
            return compute(self);
        }
        let key: ExposureKey = (
            [center.x.to_bits(), center.y.to_bits(), center.z.to_bits()],
            bbox_bits,
        );
        let hit = EXPOSURE_CACHE.with_borrow_mut(|cache| {
            if cache.header != self.header
                || cache.chunk_ids != self.chunk_ids
                || cache.chunk_revs != self.chunk_revs
            {
                cache.sync(self.header, &self.chunk_ids, &self.chunk_revs);
                return None;
            }
            cache.values.get(&key).copied()
        });
        if let Some(exposure) = hit {
            return exposure;
        }
        let exposure = compute(self);
        EXPOSURE_CACHE.with_borrow_mut(|cache| {
            if cache.header == self.header
                && cache.chunk_ids == self.chunk_ids
                && cache.chunk_revs == self.chunk_revs
                && cache.values.len() < ExposureCache::MAX_ENTRIES
            {
                cache.values.insert(key, exposure);
            }
        });
        exposure
    }

    /// The block state at `position`, air outside the build limit and in unloaded chunks.
    #[inline]
    pub(super) fn state_id(&self, position: &BlockPos) -> BlockStateId {
        if let Some(cache) = self.cache.as_ref()
            && cache.has_states
            && let Some(idx) = cache.index(position)
        {
            return cache.states[idx];
        }
        self.read_state_id(position)
    }

    fn read_state_id(&self, position: &BlockPos) -> BlockStateId {
        if !self.world.is_in_build_limit(*position) {
            return Block::AIR.default_state.id;
        }
        let [min_x, min_z, width, depth] = self.header.bounds;
        let (chunk, relative) = position.chunk_and_chunk_relative_position();
        let (dx, dz) = (chunk.x - min_x, chunk.y - min_z);
        if !(0..width).contains(&dx) || !(0..depth).contains(&dz) {
            return self.world.get_block_state_id(position);
        }
        self.chunks[(dz * width + dx) as usize]
            .as_ref()
            .and_then(|chunk| {
                chunk.section.get_block_absolute_y(
                    relative.x as usize,
                    position.0.y,
                    relative.z as usize,
                )
            })
            .unwrap_or(Block::AIR.default_state.id)
    }
}

#[inline]
fn unit_cube_hit(from: Vector3<f64>, slab: SlabParams, bx: i32, by: i32, bz: i32) -> bool {
    let (probe, inv_x, inv_y, inv_z) = slab;
    let min_x = f64::from(bx);
    let min_y = f64::from(by);
    let min_z = f64::from(bz);
    let max_x = min_x + 1.0;
    let max_y = min_y + 1.0;
    let max_z = min_z + 1.0;
    if min_x <= probe.x
        && probe.x < max_x
        && min_y <= probe.y
        && probe.y < max_y
        && min_z <= probe.z
        && probe.z < max_z
    {
        return true;
    }
    let mut tmin = 0.0f64;
    let mut tmax = 1.0f64;
    macro_rules! check_slab {
        ($inv:expr, $from_a:expr, $min_a:expr, $max_a:expr) => {
            if let Some(inv_d) = $inv {
                let t_near = ($min_a - $from_a) * inv_d;
                let t_far = ($max_a - $from_a) * inv_d;
                let (t_entry, t_exit) = if inv_d >= 0.0 {
                    (t_near, t_far)
                } else {
                    (t_far, t_near)
                };
                if t_entry > tmin {
                    tmin = t_entry;
                }
                tmax = tmax.min(t_exit);
                if tmax < tmin {
                    return false;
                }
            } else if $from_a < $min_a || $from_a > $max_a {
                return false;
            }
        };
    }
    check_slab!(inv_x, from.x, min_x, max_x);
    check_slab!(inv_y, from.y, min_y, max_y);
    check_slab!(inv_z, from.z, min_z, max_z);
    tmin > 0.0 && tmin < 1.0
}

/// Conservative interior intersection test for the last-hit `FullCube` hint: returns `true` only
/// when the ray strictly penetrates the cube's interior with positive chord length.
#[inline]
fn strict_unit_cube_hit(from: Vector3<f64>, slab: SlabParams, bx: i32, by: i32, bz: i32) -> bool {
    const EPS: f64 = 1.0e-5;
    let (probe, inv_x, inv_y, inv_z) = slab;
    let min_x = f64::from(bx);
    let min_y = f64::from(by);
    let min_z = f64::from(bz);
    let max_x = min_x + 1.0;
    let max_y = min_y + 1.0;
    let max_z = min_z + 1.0;
    if probe.x > min_x + EPS
        && probe.x < max_x - EPS
        && probe.y > min_y + EPS
        && probe.y < max_y - EPS
        && probe.z > min_z + EPS
        && probe.z < max_z - EPS
        && from.x > min_x + EPS
        && from.x < max_x - EPS
        && from.y > min_y + EPS
        && from.y < max_y - EPS
        && from.z > min_z + EPS
        && from.z < max_z - EPS
    {
        return true;
    }
    let mut tmin = 0.0f64;
    let mut tmax = 1.0f64;
    macro_rules! check_slab {
        ($inv:expr, $from_a:expr, $min_a:expr, $max_a:expr) => {
            if let Some(inv_d) = $inv {
                let t_near = ($min_a - $from_a) * inv_d;
                let t_far = ($max_a - $from_a) * inv_d;
                let (t_entry, t_exit) = if inv_d >= 0.0 {
                    (t_near, t_far)
                } else {
                    (t_far, t_near)
                };
                if t_entry > tmin {
                    tmin = t_entry;
                }
                tmax = tmax.min(t_exit);
                if tmax < tmin {
                    return false;
                }
            } else if $from_a <= $min_a + EPS || $from_a >= $max_a - EPS {
                return false;
            }
        };
    }
    check_slab!(inv_x, from.x, min_x, max_x);
    check_slab!(inv_y, from.y, min_y, max_y);
    check_slab!(inv_z, from.z, min_z, max_z);
    tmin > EPS && tmin < 1.0 - EPS && (tmax - tmin) > EPS
}

vectorised! {
    /// Hierarchical 4x4x4 brick-skipping interior DDA kernel.
    /// Returns `0` for miss, `1` for `FullCube` hit, or `2` when a complex collider is hit.
    fn dda_bricks_kernel(
        cache: &BlockCache,
        from: Vector3<f64>,
        to: Vector3<f64>,
        delta: Vector3<f64>,
        slab_params: &mut Option<SlabParams>,
        last_hit_cube: &mut Option<[i32; 3]>,
    ) -> u8 {
        let adjust = -1.0e-7f64;
        let d_to = to.lerp(&from, adjust);
        let d_from = from.lerp(&to, adjust);

        let mut bx = simd_floor_i32::<HW_FLOOR>(d_from.x);
        let mut by = simd_floor_i32::<HW_FLOOR>(d_from.y);
        let mut bz = simd_floor_i32::<HW_FLOOR>(d_from.z);

        let [ox, oy, oz] = cache.origin;
        let side_usize = cache.side as usize;
        let [box_x, box_y, box_z] = cache.brick_origin;
        let [bdx, _bdy, bdz] = cache.brick_dims;
        let brick_solid = &cache.brick_solid;
        let collider_class = &cache.collider_class;

        let load_brick = |x: i32, y: i32, z: i32| -> u64 {
            let bix = ((x - box_x) >> 2) as usize;
            let biy = ((y - box_y) >> 2) as usize;
            let biz = ((z - box_z) >> 2) as usize;
            brick_solid[(biy * bdz + biz) * bdx + bix]
        };

        let mut brick_mask = load_brick(bx, by, bz);

        let test_solid_voxel = |x: i32,
                                y: i32,
                                z: i32,
                                slab: &mut Option<SlabParams>,
                                hint: &mut Option<[i32; 3]>|
         -> u8 {
            let idx = (((y - oy) as usize * side_usize + (z - oz) as usize) * side_usize)
                + (x - ox) as usize;
            let cls = collider_class[idx];
            if cls == COLLIDER_FULL_CUBE {
                let slab = *slab.get_or_insert_with(|| make_slab_params(from, delta));
                if unit_cube_hit(from, slab, x, y, z) {
                    *hint = Some([x, y, z]);
                    1
                } else {
                    0
                }
            } else if cls == COLLIDER_COMPLEX {
                2
            } else {
                0
            }
        };

        let bit0 = ((bx & 3) | ((by & 3) << 2) | ((bz & 3) << 4)) as u32;
        if ((brick_mask >> bit0) & 1) != 0 {
            let r = test_solid_voxel(bx, by, bz, slab_params, last_hit_cube);
            if r != 0 {
                return r;
            }
        }

        let difference = d_to.sub(&d_from);
        let step = difference.sign();

        let delta_x = if step.x == 0 {
            f64::MAX
        } else {
            f64::from(step.x) / difference.x
        };
        let delta_y = if step.y == 0 {
            f64::MAX
        } else {
            f64::from(step.y) / difference.y
        };
        let delta_z = if step.z == 0 {
            f64::MAX
        } else {
            f64::from(step.z) / difference.z
        };

        let mut next_x = delta_x
            * if step.x > 0 {
                1.0 - (d_from.x - f64::from(bx))
            } else {
                d_from.x - f64::from(bx)
            };
        let mut next_y = delta_y
            * if step.y > 0 {
                1.0 - (d_from.y - f64::from(by))
            } else {
                d_from.y - f64::from(by)
            };
        let mut next_z = delta_z
            * if step.z > 0 {
                1.0 - (d_from.z - f64::from(bz))
            } else {
                d_from.z - f64::from(bz)
            };

        while next_x <= 1.0 || next_y <= 1.0 || next_z <= 1.0 {
            if brick_mask == 0 {
                let tx = if step.x == 0 {
                    f64::MAX
                } else {
                    let rem = if step.x > 0 { 3 - (bx & 3) } else { bx & 3 };
                    next_x + f64::from(rem) * delta_x
                };
                let ty = if step.y == 0 {
                    f64::MAX
                } else {
                    let rem = if step.y > 0 { 3 - (by & 3) } else { by & 3 };
                    next_y + f64::from(rem) * delta_y
                };
                let tz = if step.z == 0 {
                    f64::MAX
                } else {
                    let rem = if step.z > 0 { 3 - (bz & 3) } else { bz & 3 };
                    next_z + f64::from(rem) * delta_z
                };
                let t_exit = tx.min(ty).min(tz);
                if t_exit > 1.0 + 1.0e-12 {
                    return 0;
                }
                // Advance strictly interior steps with exact `+ delta` sums so tie-breaking stays exact.
                let t_safe = t_exit - 1.0e-12;
                while next_x < t_safe {
                    bx += step.x;
                    next_x += delta_x;
                }
                while next_y < t_safe {
                    by += step.y;
                    next_y += delta_y;
                }
                while next_z < t_safe {
                    bz += step.z;
                    next_z += delta_z;
                }
                if next_x > 1.0 && next_y > 1.0 && next_z > 1.0 {
                    return 0;
                }
            }

            let old_bx = bx;
            let old_by = by;
            let old_bz = bz;
            let x_lt_y = next_x < next_y;
            let x_lt_z = next_x < next_z;
            let y_lt_z = next_y < next_z;
            let do_x = x_lt_y && x_lt_z;
            let do_y = !do_x && y_lt_z;
            let do_z = !do_x && !do_y;
            bx += if do_x { step.x } else { 0 };
            by += if do_y { step.y } else { 0 };
            bz += if do_z { step.z } else { 0 };
            next_x += if do_x { delta_x } else { 0.0 };
            next_y += if do_y { delta_y } else { 0.0 };
            next_z += if do_z { delta_z } else { 0.0 };

            if (((old_bx ^ bx) | (old_by ^ by) | (old_bz ^ bz)) & !3) != 0 {
                brick_mask = load_brick(bx, by, bz);
            }
            if brick_mask != 0 {
                let bit = ((bx & 3) | ((by & 3) << 2) | ((bz & 3) << 4)) as u32;
                if ((brick_mask >> bit) & 1) != 0 {
                    let r = test_solid_voxel(bx, by, bz, slab_params, last_hit_cube);
                    if r != 0 {
                        return r;
                    }
                }
            }
        }

        0
    }
}

enum ChunkSlot<'a> {
    Outside,
    Unloaded,
    Loaded(&'a Arc<ChunkData>),
}

impl ExplosionChunks<'_> {
    #[inline]
    fn chunk_at(&self, cx: i32, cz: i32) -> ChunkSlot<'_> {
        let [min_x, min_z, width, depth] = self.header.bounds;
        let dx = cx - min_x;
        let dz = cz - min_z;
        if !(0..width).contains(&dx) || !(0..depth).contains(&dz) {
            return ChunkSlot::Outside;
        }
        self.chunks[(dz * width + dx) as usize]
            .as_ref()
            .map_or(ChunkSlot::Unloaded, ChunkSlot::Loaded)
    }

    /// Direct single-chunk-guarded ray march for blasts exceeding `BlockCache::MAX_SIDE`.
    /// Holds at most one chunk's `block_sections.read()` guard at a time so lock order
    /// cannot deadlock and skips 16x16x16 homogeneous-air sections directly.
    #[expect(
        clippy::too_many_lines,
        reason = "single-guard chunk ray march keeps per-ray state in locals to avoid heap allocations"
    )]
    pub(super) fn exploded_positions_direct(
        &self,
        pos: Vector3<f64>,
        center_pos: BlockPos,
        center_cost: f32,
        cost_lookup: &mut RayCostLookup<'_>,
        ray_steps: &[Vector3<f64>; RAY_COUNT],
        ray_h: &[f32; RAY_COUNT],
    ) -> Vec<BlockPos> {
        let world = self.world;
        let bottom_y = world.get_bottom_y();
        let top_y = world.get_top_y();
        let mut positions = Vec::with_capacity(256);
        let mut seen_sections: FxHashMap<(i32, i32, i32), Box<[u64; 64]>> = FxHashMap::default();
        let mut center_added = false;

        let mut held_chunk_key = (i32::MIN, i32::MIN);
        let mut held_guard: Option<(i32, std::sync::RwLockReadGuard<'_, Box<[BlockPalette]>>)> =
            None;

        for i in 0..RAY_COUNT {
            let mut h = ray_h[i];
            if h <= 0.0 {
                continue;
            }
            if center_cost > f32::NEG_INFINITY {
                h -= center_cost;
            }
            if !center_cost.is_nan() && h > 0.0 && !center_added {
                center_added = true;
                let sx = center_pos.0.x >> 4;
                let sy = center_pos.0.y >> 4;
                let sz = center_pos.0.z >> 4;
                let bit = (((center_pos.0.y & 15) as usize) << 8)
                    | (((center_pos.0.z & 15) as usize) << 4)
                    | ((center_pos.0.x & 15) as usize);
                let bits = seen_sections
                    .entry((sx, sy, sz))
                    .or_insert_with(|| Box::new([0u64; 64]));
                bits[bit >> 6] |= 1u64 << (bit & 63);
                positions.push(center_pos);
            }
            h -= RAY_STEP_DECAY;
            if h <= 0.0 {
                continue;
            }

            let step = ray_steps[i];
            let mut px = pos.x + step.x;
            let mut py = pos.y + step.y;
            let mut pz = pos.z + step.z;
            let mut last_pos = center_pos;
            let mut last_cost = center_cost;

            while h > 0.0 {
                let bx = fast_floor_i32(px);
                let by = fast_floor_i32(py);
                let bz = fast_floor_i32(pz);
                let bpos = BlockPos::new(bx, by, bz);

                if by < bottom_y || by > top_y || !World::is_valid_horizontally(bpos) {
                    break;
                }

                if bpos != last_pos {
                    last_pos = bpos;
                    let cx = bx >> 4;
                    let sy = by >> 4;
                    let cz = bz >> 4;

                    match self.chunk_at(cx, cz) {
                        ChunkSlot::Loaded(chunk) => {
                            if held_chunk_key != (cx, cz) {
                                // Drop the previous chunk's read guard before acquiring the next.
                                drop(held_guard.take());
                                held_chunk_key = (cx, cz);
                                held_guard = Some((
                                    chunk.section.min_y,
                                    chunk
                                        .section
                                        .block_sections
                                        .read()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                                ));
                            }
                            let sec_opt = held_guard.as_ref().and_then(|(min_y, sections)| {
                                let idx = (by - *min_y) >> 4;
                                (idx >= 0)
                                    .then(|| sections.get(idx as usize))
                                    .flatten()
                                    .map(|sec| (sec, *min_y + (idx << 4)))
                            });
                            let is_air_sec = match sec_opt {
                                None => true,
                                Some((PalettedContainer::Homogeneous(id), _)) => {
                                    *id == BlockStateId::AIR
                                }
                                _ => false,
                            };
                            if is_air_sec {
                                last_cost = f32::NAN;
                                while h > 0.0 {
                                    px += step.x;
                                    py += step.y;
                                    pz += step.z;
                                    h -= RAY_STEP_DECAY;
                                    if (fast_floor_i32(px) >> 4) != cx
                                        || (fast_floor_i32(py) >> 4) != sy
                                        || (fast_floor_i32(pz) >> 4) != cz
                                    {
                                        break;
                                    }
                                }
                                continue;
                            }
                            if let Some((sec, sec_base_y)) = sec_opt {
                                let st = sec.get(
                                    (bx & 15) as usize,
                                    (by - sec_base_y) as usize,
                                    (bz & 15) as usize,
                                );
                                last_cost = if st == BlockStateId::AIR {
                                    f32::NAN
                                } else {
                                    cost_lookup.cost(st)
                                };
                            }
                        }
                        ChunkSlot::Unloaded => {
                            last_cost = f32::NAN;
                            while h > 0.0 {
                                px += step.x;
                                py += step.y;
                                pz += step.z;
                                h -= RAY_STEP_DECAY;
                                if (fast_floor_i32(px) >> 4) != cx
                                    || (fast_floor_i32(py) >> 4) != sy
                                    || (fast_floor_i32(pz) >> 4) != cz
                                {
                                    break;
                                }
                            }
                            continue;
                        }
                        ChunkSlot::Outside => {
                            // Drop any held chunk guard before querying outside `self.chunks`.
                            drop(held_guard.take());
                            held_chunk_key = (i32::MIN, i32::MIN);
                            let st = world.get_block_state_id(&bpos);
                            last_cost = if st == BlockStateId::AIR {
                                f32::NAN
                            } else {
                                cost_lookup.cost(st)
                            };
                        }
                    }

                    if last_cost > f32::NEG_INFINITY {
                        h -= last_cost;
                    }
                    if !last_cost.is_nan() && h > 0.0 {
                        let bit = (((by & 15) as usize) << 8)
                            | (((bz & 15) as usize) << 4)
                            | ((bx & 15) as usize);
                        let bits = seen_sections
                            .entry((cx, sy, cz))
                            .or_insert_with(|| Box::new([0u64; 64]));
                        let word = bit >> 6;
                        let mask = 1u64 << (bit & 63);
                        if (bits[word] & mask) == 0 {
                            bits[word] |= mask;
                            positions.push(bpos);
                        }
                    }
                } else if last_cost > f32::NEG_INFINITY {
                    h -= last_cost;
                }

                px += step.x;
                py += step.y;
                pz += step.z;
                h -= RAY_STEP_DECAY;
            }
        }
        positions
    }
}

impl BlockAccessor for ExplosionChunks<'_> {
    fn get_block(&self, position: &BlockPos) -> &'static Block {
        Block::from_state_id(self.state_id(position))
    }

    fn get_block_state(&self, position: &BlockPos) -> &'static BlockState {
        BlockState::from_id(self.state_id(position))
    }

    fn get_block_state_id(&self, position: &BlockPos) -> BlockStateId {
        self.state_id(position)
    }

    fn get_block_and_state(&self, position: &BlockPos) -> (&'static Block, &'static BlockState) {
        BlockState::from_id_with_block(self.state_id(position))
    }
}
