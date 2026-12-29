use std::io::Cursor;
use std::ops::Range;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crossbeam::queue::SegQueue;
use pumpkin_data::block_properties::BLOCK_ENTITY_TYPES;
use pumpkin_data::chunk::unquantize_coord;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::entity::EntityType;
use pumpkin_data::placed_feature::PlacedFeature as PlacedFeatureKey;
use pumpkin_data::tag::Taggable;
use pumpkin_data::{BlockStateId, Mirror, Rotation};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::HeightMap;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::legacy_rand::LegacyRand;
use pumpkin_util::random::worldgen_random::WorldgenRandom;
use pumpkin_util::random::{RandomGenerator, RandomImpl, hash_block_pos};
use pumpkin_world::ProtoChunk;
use pumpkin_world::chunk_system::generation_cache::Cache;
use pumpkin_world::chunk_system::{Chunk, StagedChunkEnum};
use pumpkin_world::generation::feature::placed_features::PLACED_FEATURES;
use pumpkin_world::generation::generator::{
    CustomChunkGenerator, FeatureSteps, StructureQueryFailed, VanillaFeatures, VanillaGenerator,
};
use pumpkin_world::generation::positions::chunk_pos;
use pumpkin_world::generation::proto_chunk::{
    GenerationCache, VanillaFeatureEdits, WorldgenPhaseSnapshot,
};
use pumpkin_world::generation::structure::template::{BlockStateResolver, StructureTemplate};
use pumpkin_world::world::WorldPortalExt;
use wasmtime::{
    CacheConfig, Caller, Config, Engine, Instance, InstancePre, Linker, Memory, Module,
    ResourceLimiter, Store, TypedFunc,
};

const HOST_MODULE: &str = "pumpkin";

/// Linear memory one worker can hold across all of its memories (64 MiB).
const WORKER_MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;

/// Elements one worker can hold across all of its tables.
const WORKER_TABLE_LIMIT_ELEMENTS: usize = 10_000;

/// Maximum tables a single worker module can declare.
const WORKER_TABLE_LIMIT_COUNT: usize = 16;

/// Uncompressed size cap for a structure `.nbt` passed to `place_structure_nbt` (4 MiB).
const WORKER_STRUCTURE_NBT_LIMIT_BYTES: usize = 4 * 1024 * 1024;

/// Per-invocation Wasm fuel budget to prevent runaway loops from stalling chunk threads.
const WORKER_PHASE_FUEL_BUDGET: u64 = 500_000_000;

/// Structure placement asks `structure_surface` / `structure_biome` for many positions per chunk.
const WORKER_QUERY_FUEL_BUDGET: u64 = WORKER_PHASE_FUEL_BUDGET / 10;
/// Fuel a host import charges per block or byte it touches, since fuel only meters Wasm code.
const HOST_FUEL_PER_UNIT: u64 = 16;
/// Units one vanilla noise sample is charged as, since it evaluates a whole density function.
const VANILLA_SAMPLE_UNITS: usize = 1024;

const SECTION_VOLUME: usize = 16 * 16 * 16;
/// `pumpkin_climate_point`: six little-endian `f32`s.
const CLIMATE_POINT_SIZE: usize = 6 * 4;
/// Units one vanilla feature placement is charged as. Its real cost isn't known up front, so
/// this is a flat estimate on the order of a section write.
const FEATURE_PLACEMENT_UNITS: usize = SECTION_VOLUME;
/// `place_feature` flag: run the placed feature's placement modifiers before placing it.
const PLACE_FEATURE_WITH_MODIFIERS: u32 = 1;
const COLUMN_COUNT: usize = 16 * 16;
/// `{ u8 x, u8 z, u16 state_id, i32 y }`
const BLOCK_ENTRY_SIZE: usize = 8;
/// `{ i8 dx, i8 dz, u16 state_id, i32 y }`
const NEIGHBOR_ENTRY_SIZE: usize = 8;
/// `pumpkin_block_swap`: two little-endian `u16`s.
const BLOCK_SWAP_SIZE: usize = 4;
/// `place_structure_nbt_ex` flags.
const STRUCTURE_IGNORE_AIR: u32 = 1;
const STRUCTURE_IGNORE_ENTITIES: u32 = 1 << 1;

#[derive(Clone, Copy, Debug)]
enum WorldgenPhase {
    Biomes = 0,
    Noise = 1,
    Surface = 2,
    Carvers = 3,
    Features = 4,
}

fn heightmap_from_abi(value: i32) -> wasmtime::Result<HeightMap> {
    match value {
        0 => Ok(HeightMap::WorldSurface),
        1 => Ok(HeightMap::OceanFloor),
        2 => Ok(HeightMap::MotionBlocking),
        3 => Ok(HeightMap::MotionBlockingNoLeaves),
        _ => Err(wasmtime::Error::msg(format!(
            "invalid heightmap kind {value}"
        ))),
    }
}

fn rotation_from_abi(value: i32) -> wasmtime::Result<Rotation> {
    match value {
        0 => Ok(Rotation::None),
        1 => Ok(Rotation::Clockwise90),
        2 => Ok(Rotation::Rotate180),
        3 => Ok(Rotation::CounterClockwise90),
        _ => Err(wasmtime::Error::msg(format!("invalid rotation {value}"))),
    }
}

fn mirror_from_abi(value: i32) -> wasmtime::Result<Mirror> {
    match value {
        0 => Ok(Mirror::None),
        1 => Ok(Mirror::LeftRight),
        2 => Ok(Mirror::FrontBack),
        _ => Err(wasmtime::Error::msg(format!("invalid mirror {value}"))),
    }
}

/// What one synchronous `wg_generate_phase` call works on: the chunk (or the 3x3 region during
/// `features`) and the vanilla step for that phase.
enum Target<'a> {
    Single(&'a mut ProtoChunk, Option<&'a dyn Fn(&mut ProtoChunk)>),
    Region(
        &'a mut Cache,
        &'a dyn WorldPortalExt,
        Option<&'a VanillaFeatures<'a>>,
    ),
}

enum TargetRef<'a> {
    Single(&'a ProtoChunk),
    Region(&'a Cache),
}

/// Runs the vanilla step of the current phase on `T`.
type VanillaStep<T> = dyn Fn(&mut T);

enum ErasedTarget {
    Single(
        NonNull<ProtoChunk>,
        Option<NonNull<VanillaStep<ProtoChunk>>>,
    ),
    Region(
        NonNull<Cache>,
        NonNull<dyn WorldPortalExt>,
        Option<NonNull<VanillaFeatures<'static>>>,
    ),
}

/// The borrows of one `wg_generate_phase` call with their lifetimes erased, so they can sit in
/// the worker's store, which only holds `'static + Send` values.
///
/// They are built in `invoke_phase` / `invoke_features` on the chunk generation thread and only
/// read during that synchronous call. `ScopedChunkGuard` takes them out of the store before the
/// call returns, so no pointer outlives the borrow it came from or leaves that thread.
struct ErasedBorrows {
    target: ErasedTarget,
    vanilla: Option<NonNull<VanillaGenerator>>,
}

#[expect(
    clippy::non_send_fields_in_send_ty,
    reason = "the pointers never leave the thread that created them"
)]
// SAFETY: see `ErasedBorrows`; the pointers are never used outside the thread that created them.
unsafe impl Send for ErasedBorrows {}

impl ErasedBorrows {
    fn new(target: Target<'_>, vanilla: Option<&VanillaGenerator>) -> Self {
        let target = match target {
            Target::Single(chunk, run_vanilla) => ErasedTarget::Single(
                NonNull::from(chunk),
                run_vanilla.map(|f| {
                    // SAFETY: only the trait object lifetime changes, see `ErasedBorrows`.
                    unsafe {
                        std::mem::transmute::<
                            NonNull<dyn Fn(&mut ProtoChunk) + '_>,
                            NonNull<VanillaStep<ProtoChunk>>,
                        >(NonNull::from(f))
                    }
                }),
            ),
            Target::Region(cache, portal, run_vanilla) => ErasedTarget::Region(
                NonNull::from(cache),
                // SAFETY: only the trait object lifetime changes, see `ErasedBorrows`.
                unsafe {
                    std::mem::transmute::<
                        NonNull<dyn WorldPortalExt + '_>,
                        NonNull<dyn WorldPortalExt>,
                    >(NonNull::from(portal))
                },
                run_vanilla.map(|f| {
                    // SAFETY: only the trait object lifetime changes, see `ErasedBorrows`.
                    unsafe {
                        std::mem::transmute::<
                            NonNull<VanillaFeatures<'_>>,
                            NonNull<VanillaFeatures<'static>>,
                        >(NonNull::from(f))
                    }
                }),
            ),
        };
        Self {
            target,
            vanilla: vanilla.map(NonNull::from),
        }
    }

    const fn target(&self) -> TargetRef<'_> {
        // SAFETY: the pointers are live for the current call, see `ErasedBorrows`.
        unsafe {
            match &self.target {
                ErasedTarget::Single(chunk, _) => TargetRef::Single(chunk.as_ref()),
                ErasedTarget::Region(cache, ..) => TargetRef::Region(cache.as_ref()),
            }
        }
    }

    fn target_mut(&mut self) -> Target<'_> {
        // SAFETY: the pointers are live for the current call and `&mut self` makes this the only
        // access to them, see `ErasedBorrows`.
        unsafe {
            match &mut self.target {
                ErasedTarget::Single(chunk, run_vanilla) => {
                    Target::Single(chunk.as_mut(), run_vanilla.map(|f| &*f.as_ptr()))
                }
                ErasedTarget::Region(cache, portal, run_vanilla) => Target::Region(
                    cache.as_mut(),
                    portal.as_ref(),
                    run_vanilla.map(|f| &*f.as_ptr()),
                ),
            }
        }
    }

    fn vanilla(&self) -> Option<&VanillaGenerator> {
        // SAFETY: the generator outlives the current call, see `ErasedBorrows`.
        self.vanilla.map(|vanilla| unsafe { vanilla.as_ref() })
    }
}

struct ChunkRollback {
    snapshot: WorldgenPhaseSnapshot,
    vanilla: Option<VanillaFeatureEdits>,
}

struct HostWorldgenChunkBuffer {
    x: i32,
    z: i32,
    min_y: i32,
    height: u32,
    dimension: &'static str,
    borrows: ErasedBorrows,
    vanilla_ran: bool,
    replay_vanilla_on_failure: bool,
    undo: rustc_hash::FxHashMap<usize, ChunkRollback>,
    /// Vanilla surface estimates sampled during this phase.
    vanilla_heights: rustc_hash::FxHashMap<u64, i32>,
}

/// Offset of block `y` from the bottom of `proto`, or `None` when `y` is outside its height.
fn local_y(proto: &ProtoChunk, y: i32) -> Option<i32> {
    let local = i64::from(y) - i64::from(proto.bottom_y());
    if (0..i64::from(proto.height())).contains(&local) {
        i32::try_from(local).ok()
    } else {
        None
    }
}

/// `min_y..=max_y` clipped to the height of `proto`.
fn clip_y(proto: &ProtoChunk, min_y: i32, max_y: i32) -> std::ops::RangeInclusive<i32> {
    let bottom = i32::from(proto.bottom_y());
    let top = bottom + i32::from(proto.height()) - 1;
    min_y.max(bottom)..=max_y.min(top)
}

fn in_chunk(x: i32) -> bool {
    (0..16).contains(&x)
}

/// Whether `id` belongs to a vanilla biome or one registered at runtime.
fn is_known_biome_id(id: u8) -> bool {
    pumpkin_data::biome::Biome::from_id(id).is_some()
        || pumpkin_world::biome::custom::name(id).is_some()
}

fn known_biome_id(id: u32) -> Option<u8> {
    u8::try_from(id).ok().filter(|&id| is_known_biome_id(id))
}

#[inline]
fn block_state(state_id: u32) -> &'static pumpkin_data::BlockState {
    pumpkin_data::BlockState::from_id(
        u16::try_from(state_id)
            .ok()
            .and_then(pumpkin_data::BlockStateId::new)
            .unwrap_or(pumpkin_data::BlockStateId::AIR),
    )
}

fn block_by_name(name: &str) -> Option<&'static pumpkin_data::Block> {
    pumpkin_data::Block::from_name(name.strip_prefix("minecraft:").unwrap_or(name))
}

/// Resolves `name` with `properties` written as `key=value` pairs separated by `,`.
fn resolve_block_state(name: &str, properties: &str) -> Option<u16> {
    let block = block_by_name(name)?;
    if properties.is_empty() {
        return Some(block.default_state.id.as_u16());
    }
    let mut state = block.default_state.id;
    for pair in properties.split(',') {
        let (key, value) = pair.split_once('=')?;
        let property = block.parse_property(key, value).ok()?;
        state = block.with_property(state, property)?;
    }
    Some(state.as_u16())
}

fn is_block_in_tag(state_id: u32, tag: &str) -> bool {
    let Some(id) = u16::try_from(state_id)
        .ok()
        .and_then(pumpkin_data::BlockStateId::new)
    else {
        return false;
    };
    let clean_tag = tag.strip_prefix('#').unwrap_or(tag);
    pumpkin_data::Block::from_state_id(id)
        .is_tagged_with(clean_tag)
        .unwrap_or(false)
}

/// The highest `y` in a column whose block counts for `kind`, or one below the column if none
/// does. `state_at` reads the block at a `y` relative to `bottom_y`.
fn top_y(
    bottom_y: i32,
    height: u16,
    kind: HeightMap,
    state_at: impl Fn(i32) -> Option<pumpkin_data::BlockStateId>,
) -> i32 {
    (0..i32::from(height))
        .rev()
        .find(|&local_y| {
            state_at(local_y).is_some_and(|state_id| {
                let block = pumpkin_data::BlockId::from_state_id(state_id);
                ProtoChunk::counts_for_heightmap(kind, state_id.to_state(), block)
            })
        })
        .map_or(bottom_y - 1, |local_y| bottom_y + local_y)
}

/// The state of `state_id` after `transform`, or `-1` for an unknown state.
fn transform_state(
    state_id: u32,
    transform: impl FnOnce(pumpkin_data::BlockStateId) -> &'static pumpkin_data::BlockState,
) -> i32 {
    u16::try_from(state_id)
        .ok()
        .and_then(pumpkin_data::BlockStateId::new)
        .map_or(-1, |id| i32::from(transform(id).id.as_u16()))
}

fn read_nbt_compound(bytes: &[u8]) -> Result<NbtCompound, pumpkin_nbt::Error> {
    let mut cursor = Cursor::new(bytes);
    let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
        pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
    );
    pumpkin_nbt::Nbt::read_unnamed(&mut reader).map(|nbt| nbt.root_tag)
}

impl HostWorldgenChunkBuffer {
    fn center_chunk(&self) -> &ProtoChunk {
        match self.borrows.target() {
            TargetRef::Single(chunk) => chunk,
            TargetRef::Region(cache) => {
                let mid = ((cache.size * cache.size) >> 1) as usize;
                cache.chunks[mid].get_proto_chunk()
            }
        }
    }

    fn center_chunk_mut(&mut self) -> (&mut ProtoChunk, &mut WorldgenPhaseSnapshot) {
        let (index, chunk) = match self.borrows.target_mut() {
            Target::Single(chunk, _) => (0, chunk),
            Target::Region(cache, ..) => {
                let mid = ((cache.size * cache.size) >> 1) as usize;
                (mid, cache.chunks[mid].get_proto_chunk_mut())
            }
        };
        let undo = self.undo.entry(index).or_insert_with(|| ChunkRollback {
            snapshot: WorldgenPhaseSnapshot::new(chunk),
            vanilla: None,
        });
        (chunk, &mut undo.snapshot)
    }

    /// Index of the chunk at `(offset_cx, offset_cz)` from the center inside the 3x3 region.
    const fn neighbor_index(cache: &Cache, offset_cx: i32, offset_cz: i32) -> Option<usize> {
        let half = cache.size / 2;
        let tx = half + offset_cx;
        let tz = half + offset_cz;
        if tx < 0 || tx >= cache.size || tz < 0 || tz >= cache.size {
            return None;
        }
        Some((tx * cache.size + tz) as usize)
    }

    /// Block at `(dx, y, dz)` from the center chunk's origin, also reading neighbours that
    /// already finished generating.
    fn neighbor_block_state(&self, dx: i32, y: i32, dz: i32) -> Option<u16> {
        let local_y = local_y(self.center_chunk(), y)?;
        let (offset_cx, offset_cz) = (dx.div_euclid(16), dz.div_euclid(16));
        let (x, z) = (dx.rem_euclid(16), dz.rem_euclid(16));
        match self.borrows.target() {
            TargetRef::Single(chunk) => (offset_cx == 0 && offset_cz == 0)
                .then(|| chunk.get_block_state_raw(x, local_y, z).as_u16()),
            TargetRef::Region(cache) => {
                let idx = Self::neighbor_index(cache, offset_cx, offset_cz)?;
                match cache.chunks.get(idx)? {
                    Chunk::Proto(proto) => Some(proto.get_block_state_raw(x, local_y, z).as_u16()),
                    Chunk::Level(level) => level
                        .section
                        .get_block_absolute_y(x as usize, y, z as usize)
                        .map(pumpkin_data::BlockStateId::as_u16),
                }
            }
        }
    }

    fn neighbor_chunk_mut(
        &mut self,
        offset_cx: i32,
        offset_cz: i32,
    ) -> Option<(&mut ProtoChunk, &mut WorldgenPhaseSnapshot)> {
        let (index, chunk) = match self.borrows.target_mut() {
            Target::Single(chunk, _) if offset_cx == 0 && offset_cz == 0 => (0, chunk),
            Target::Single(..) => return None,
            Target::Region(cache, ..) => {
                let idx = Self::neighbor_index(cache, offset_cx, offset_cz)?;
                let Chunk::Proto(chunk) = cache.chunks.get_mut(idx)? else {
                    return None;
                };
                (idx, chunk.as_mut())
            }
        };
        let undo = self.undo.entry(index).or_insert_with(|| ChunkRollback {
            snapshot: WorldgenPhaseSnapshot::new(chunk),
            vanilla: None,
        });
        Some((chunk, &mut undo.snapshot))
    }

    fn run_vanilla(&mut self) -> bool {
        self.run_vanilla_steps(FeatureSteps::ALL)
    }

    /// Places a single vanilla feature within the writable region of the current phase.
    fn place_feature(
        &mut self,
        key: PlacedFeatureKey,
        (dx, y, dz): (i32, i32, i32),
        seed: u64,
        with_modifiers: bool,
    ) -> bool {
        let Target::Region(cache, portal, _) = self.borrows.target_mut() else {
            return false;
        };
        let Some(index) = Self::neighbor_index(cache, dx.div_euclid(16), dz.div_euclid(16)) else {
            return false;
        };
        let Some(Chunk::Proto(origin)) = cache.chunks.get(index) else {
            return false;
        };
        if local_y(origin, y).is_none() {
            return false;
        }
        let pos = BlockPos::new(
            chunk_pos::start_block_x(self.x) + dx,
            y,
            chunk_pos::start_block_z(self.z) + dz,
        );
        let Some(placed) = PLACED_FEATURES.get(&key) else {
            return false;
        };
        for (index, chunk) in cache.chunks.iter_mut().enumerate() {
            if let Chunk::Proto(chunk) = chunk {
                self.undo
                    .entry(index)
                    .or_insert_with(|| ChunkRollback {
                        snapshot: WorldgenPhaseSnapshot::new(chunk),
                        vanilla: None,
                    })
                    .snapshot
                    .save_all_sections(chunk);
            }
        }
        let (min_y, height) = {
            let center = cache.get_center_chunk();
            (center.generation_bottom_y(), center.generation_height())
        };
        let mut random = RandomGenerator::Worldgen(WorldgenRandom::from_seed(seed));
        cache.track_feature_changes(|cache| {
            if with_modifiers {
                placed.generate(cache, portal, min_y, height, key, &mut random, pos);
            } else if let Some(feature) = placed.configured_feature() {
                feature.generate(cache, portal, min_y, height, key, &mut random, pos);
            }
        })
    }

    /// `steps` only applies during `features`; other phases have a single vanilla step.
    fn run_vanilla_steps(&mut self, steps: FeatureSteps) -> bool {
        if self.vanilla_ran {
            return false;
        }
        match self.borrows.target_mut() {
            Target::Single(chunk, Some(run_vanilla)) => {
                if let Some(undo) = self.undo.get_mut(&0) {
                    undo.snapshot.before_vanilla(chunk);
                    self.replay_vanilla_on_failure = true;
                }
                run_vanilla(chunk);
            }
            Target::Region(cache, _, Some(run_vanilla)) => {
                // Decoration can change shared structure state and already loaded chunks.
                // Keep its writes if the guest traps, so it is never run a second time.
                let checkpoints: Vec<_> = self
                    .undo
                    .iter_mut()
                    .map(|(&index, rollback)| {
                        let chunk = cache.chunks[index].get_proto_chunk_mut();
                        let checkpoint = rollback.snapshot.begin_vanilla_features(chunk);
                        (index, rollback, checkpoint)
                    })
                    .collect();
                run_vanilla(cache, steps);
                for (index, rollback, checkpoint) in checkpoints {
                    let chunk = cache.chunks[index].get_proto_chunk_mut();
                    rollback.vanilla = Some(checkpoint.finish(chunk));
                }
            }
            _ => return false,
        }
        self.vanilla_ran = true;
        true
    }

    /// Discards failed guest edits. Returns whether the caller needs the vanilla fallback.
    fn rollback(&mut self) -> bool {
        match self.borrows.target_mut() {
            Target::Single(chunk, _) => {
                if let Some(rollback) = self.undo.remove(&0) {
                    rollback.snapshot.restore(chunk, None);
                }
            }
            Target::Region(cache, ..) => {
                for (index, rollback) in self.undo.drain() {
                    rollback
                        .snapshot
                        .restore(cache.chunks[index].get_proto_chunk_mut(), rollback.vanilla);
                }
            }
        }
        !self.vanilla_ran || self.replay_vanilla_on_failure
    }

    fn set_block_state_id(&mut self, x: i32, y: i32, z: i32, state_id: u32) {
        if !in_chunk(x) || !in_chunk(z) {
            return;
        }
        let world_x = chunk_pos::start_block_x(self.x) + x;
        let world_z = chunk_pos::start_block_z(self.z) + z;
        let (proto, snapshot) = self.center_chunk_mut();
        if local_y(proto, y).is_some() {
            snapshot.set_block_state(proto, world_x, y, world_z, block_state(state_id));
        }
    }

    fn get_block_state_id(&self, x: i32, y: i32, z: i32) -> u16 {
        if !in_chunk(x) || !in_chunk(z) {
            return 0;
        }
        let proto = self.center_chunk();
        local_y(proto, y).map_or(0, |local_y| {
            proto.get_block_state_raw(x, local_y, z).as_u16()
        })
    }

    fn replace_block(&mut self, x: i32, y: i32, z: i32, expected: u32, new_state: u32) -> bool {
        if !in_chunk(x) || !in_chunk(z) {
            return false;
        }
        let proto = self.center_chunk();
        let Some(local_y) = local_y(proto, y) else {
            return false;
        };
        if u32::from(proto.get_block_state_raw(x, local_y, z).as_u16()) != expected {
            return false;
        }
        self.set_block_state_id(x, y, z, new_state);
        true
    }

    fn get_top_y_by_kind(&self, x: i32, z: i32, kind: HeightMap) -> i32 {
        if !in_chunk(x) || !in_chunk(z) {
            return self.min_y - 1;
        }
        let proto = self.center_chunk();
        top_y(self.min_y, proto.height(), kind, |local_y| {
            Some(proto.get_block_state_raw(x, local_y, z))
        })
    }

    /// [`get_top_y_by_kind`](Self::get_top_y_by_kind) at `(dx, dz)` from the center chunk's
    /// origin, reading the 3x3 region during `features`.
    fn get_neighbor_top_y(&self, dx: i32, dz: i32, kind: HeightMap) -> Option<i32> {
        let (offset_cx, offset_cz) = (dx.div_euclid(16), dz.div_euclid(16));
        let (x, z) = (dx.rem_euclid(16), dz.rem_euclid(16));
        let height = self.center_chunk().height();
        match self.borrows.target() {
            TargetRef::Single(_) => {
                (offset_cx == 0 && offset_cz == 0).then(|| self.get_top_y_by_kind(x, z, kind))
            }
            TargetRef::Region(cache) => {
                let idx = Self::neighbor_index(cache, offset_cx, offset_cz)?;
                Some(match cache.chunks.get(idx)? {
                    Chunk::Proto(proto) => top_y(self.min_y, height, kind, |local_y| {
                        Some(proto.get_block_state_raw(x, local_y, z))
                    }),
                    Chunk::Level(level) => top_y(self.min_y, height, kind, |local_y| {
                        level.section.get_block_absolute_y(
                            x as usize,
                            self.min_y + local_y,
                            z as usize,
                        )
                    }),
                })
            }
        }
    }

    /// Returns the column length for `min_y..=max_y` at `(x, z)`, or 0 if out of bounds or
    /// taller than the chunk.
    fn column_len(&self, x: i32, z: i32, min_y: i32, max_y: i32) -> usize {
        if !in_chunk(x) || !in_chunk(z) || max_y < min_y {
            return 0;
        }
        let count = i64::from(max_y) - i64::from(min_y) + 1;
        if count > i64::from(self.center_chunk().height()) {
            return 0;
        }
        usize::try_from(count).unwrap_or(0)
    }

    /// Writes block states in `min_y..=max_y` directly into `out` (little-endian `u16`s),
    /// padding out-of-height positions with air.
    fn write_column_blocks(&self, x: i32, z: i32, min_y: i32, max_y: i32, out: &mut [u8]) {
        let proto = self.center_chunk();
        for (y, dst) in (min_y..=max_y).zip(out.as_chunks_mut::<2>().0.iter_mut()) {
            let state = local_y(proto, y).map_or(0, |local_y| {
                proto.get_block_state_raw(x, local_y, z).as_u16()
            });
            *dst = state.to_le_bytes();
        }
    }

    fn set_column_blocks(&mut self, x: i32, z: i32, min_y: i32, states: &[u8]) {
        if !in_chunk(x) || !in_chunk(z) {
            return;
        }
        let world_x = chunk_pos::start_block_x(self.x) + x;
        let world_z = chunk_pos::start_block_z(self.z) + z;
        let (proto, snapshot) = self.center_chunk_mut();
        for (y, state_id) in (i64::from(min_y)..).zip(le_u16s(states)) {
            if let Ok(y) = i32::try_from(y)
                && local_y(proto, y).is_some()
            {
                snapshot.set_block_state(
                    proto,
                    world_x,
                    y,
                    world_z,
                    block_state(u32::from(state_id)),
                );
            }
        }
    }

    fn set_blocks_batch(&mut self, entries: &[u8]) {
        let start_x = chunk_pos::start_block_x(self.x);
        let start_z = chunk_pos::start_block_z(self.z);
        let (proto, snapshot) = self.center_chunk_mut();
        for &[x, z, s0, s1, y0, y1, y2, y3] in entries.as_chunks::<BLOCK_ENTRY_SIZE>().0 {
            let (x, z) = (i32::from(x), i32::from(z));
            let state_id = u16::from_le_bytes([s0, s1]);
            let y = i32::from_le_bytes([y0, y1, y2, y3]);
            if in_chunk(x) && in_chunk(z) && local_y(proto, y).is_some() {
                snapshot.set_block_state(
                    proto,
                    start_x + x,
                    y,
                    start_z + z,
                    block_state(u32::from(state_id)),
                );
            }
        }
    }

    fn section_base_y(&self, section_y: i32) -> Option<i32> {
        let proto = self.center_chunk();
        section_y.checked_mul(16).filter(|&base_y| {
            local_y(proto, base_y).is_some() && local_y(proto, base_y + 15).is_some()
        })
    }

    /// Writes 4096 section blocks ordered `local_y * 256 + z * 16 + x` directly into `out`
    /// (little-endian `u16`s); zeroes `out` (air) when the section is outside the chunk.
    fn write_section_blocks(&self, section_y: i32, out: &mut [u8]) {
        let proto = self.center_chunk();
        let Some(base_local_y) = self
            .section_base_y(section_y)
            .and_then(|base_y| local_y(proto, base_y))
        else {
            out.fill(0);
            return;
        };
        for (i, dst) in out.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let (x, z, dy) = ((i % 16) as i32, ((i / 16) % 16) as i32, (i / 256) as i32);
            *dst = proto
                .get_block_state_raw(x, base_local_y + dy, z)
                .as_u16()
                .to_le_bytes();
        }
    }

    fn set_section_blocks(&mut self, section_y: i32, states: &[u8]) {
        let Some(base_y) = self.section_base_y(section_y) else {
            return;
        };
        let start_x = chunk_pos::start_block_x(self.x);
        let start_z = chunk_pos::start_block_z(self.z);
        let (proto, snapshot) = self.center_chunk_mut();
        for (i, state_id) in le_u16s(states).enumerate() {
            let (x, z, dy) = ((i % 16) as i32, ((i / 16) % 16) as i32, (i / 256) as i32);
            snapshot.set_block_state(
                proto,
                start_x + x,
                base_y + dy,
                start_z + z,
                block_state(u32::from(state_id)),
            );
        }
    }

    fn fill_cuboid(&mut self, min: (i32, i32, i32), max: (i32, i32, i32), state_id: u32) {
        let start_x = chunk_pos::start_block_x(self.x);
        let start_z = chunk_pos::start_block_z(self.z);
        let state = block_state(state_id);
        let (proto, snapshot) = self.center_chunk_mut();
        let (xs, ys, zs) = (
            min.0.max(0)..=max.0.min(15),
            clip_y(proto, min.1, max.1),
            min.2.max(0)..=max.2.min(15),
        );
        if xs.is_empty() || ys.is_empty() || zs.is_empty() {
            return;
        }
        for x in xs {
            for y in ys.clone() {
                for z in zs.clone() {
                    snapshot.set_block_state(proto, start_x + x, y, start_z + z, state);
                }
            }
        }
    }

    fn set_block_entity_nbt(&mut self, x: i32, y: i32, z: i32, nbt: &[u8]) -> Result<(), String> {
        if !in_chunk(x) || !in_chunk(z) || local_y(self.center_chunk(), y).is_none() {
            return Err("block coordinates out of chunk bounds".to_string());
        }
        let mut compound = read_nbt_compound(nbt)
            .map_err(|err| format!("failed to decode block entity NBT: {err}"))?;
        compound.put_int("x", chunk_pos::start_block_x(self.x) + x);
        compound.put_int("y", y);
        compound.put_int("z", chunk_pos::start_block_z(self.z) + z);
        self.center_chunk_mut()
            .0
            .pending_block_entities
            .push(compound);
        Ok(())
    }

    /// Sets the loot table of the container at `(x, y, z)`. The edit is pushed as a new entry,
    /// which replaces the old one when the chunk loads and is dropped by a rollback.
    fn set_block_entity_loot_table(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        table: &str,
        seed: i64,
    ) -> Result<(), String> {
        let Some(local_y) = local_y(self.center_chunk(), y).filter(|_| in_chunk(x) && in_chunk(z))
        else {
            return Err("block coordinates out of chunk bounds".to_string());
        };
        let (world_x, world_z) = (
            chunk_pos::start_block_x(self.x) + x,
            chunk_pos::start_block_z(self.z) + z,
        );
        let (proto, _) = self.center_chunk_mut();
        let block = pumpkin_data::Block::from_state_id(proto.get_block_state_raw(x, local_y, z));
        let Some(&block_entity) = BLOCK_ENTITY_TYPES.get(usize::from(block.block_entity_type))
        else {
            return Err("no block entity at these coordinates".to_string());
        };
        let id = format!("minecraft:{block_entity}");
        let mut nbt = proto
            .pending_block_entities
            .iter()
            .rev()
            .find(|nbt| {
                nbt.get_int("x") == Some(world_x)
                    && nbt.get_int("y") == Some(y)
                    && nbt.get_int("z") == Some(world_z)
            })
            .filter(|nbt| nbt.get_string("id") == Some(id.as_str()))
            .cloned()
            .unwrap_or_else(|| {
                let mut nbt = NbtCompound::new();
                nbt.put_string("id", id);
                nbt.put_int("x", world_x);
                nbt.put_int("y", y);
                nbt.put_int("z", world_z);
                nbt
            });
        nbt.put_string("LootTable", table.to_string());
        nbt.put_long("LootTableSeed", seed);
        proto.add_block_entity(nbt);
        Ok(())
    }

    fn spawn_initial_entity(
        &mut self,
        entity_type: &str,
        pos: (f64, f64, f64),
        nbt: Option<&[u8]>,
    ) -> Result<(), String> {
        let mut compound = nbt
            .map(read_nbt_compound)
            .transpose()
            .map_err(|e| format!("failed to parse entity NBT: {e}"))?
            .unwrap_or_default();
        let full_id = if entity_type.contains(':') {
            entity_type.to_string()
        } else {
            format!("minecraft:{entity_type}")
        };
        if EntityType::from_name(full_id.strip_prefix("minecraft:").unwrap_or(&full_id)).is_none() {
            return Err(format!("unknown entity type: {full_id}"));
        }
        compound.put_string("id", full_id);
        compound.put_list(
            "Pos",
            vec![
                NbtTag::Double(f64::from(chunk_pos::start_block_x(self.x)) + pos.0),
                NbtTag::Double(pos.1),
                NbtTag::Double(f64::from(chunk_pos::start_block_z(self.z)) + pos.2),
            ],
        );
        self.center_chunk_mut().0.add_structure_entity(compound);
        Ok(())
    }

    fn biome_index(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        if !in_chunk(x) || !in_chunk(z) {
            return None;
        }
        let proto = self.center_chunk();
        let index = proto.local_biome_pos_to_biome_index(x / 4, local_y(proto, y)? / 4, z / 4);
        (index < proto.flat_biome_map.len()).then_some(index)
    }

    fn get_biome_id(&self, x: i32, y: i32, z: i32) -> u8 {
        self.biome_index(x, y, z)
            .map_or(0, |index| self.center_chunk().flat_biome_map[index])
    }

    fn set_biome_id(&mut self, x: i32, y: i32, z: i32, biome_id: u32) {
        if let Some(biome_id) = known_biome_id(biome_id)
            && let Some(index) = self.biome_index(x, y, z)
        {
            self.center_chunk_mut().0.flat_biome_map[index] = biome_id;
        }
    }

    fn set_neighbor_block(&mut self, dx: i32, y: i32, dz: i32, state_id: u32) {
        let start_x = chunk_pos::start_block_x(self.x);
        let start_z = chunk_pos::start_block_z(self.z);
        // A neighbor only exists for offsets inside the 3x3 region, so the sums below can't overflow.
        if let Some((proto, snapshot)) =
            self.neighbor_chunk_mut(dx.div_euclid(16), dz.div_euclid(16))
            && local_y(proto, y).is_some()
        {
            snapshot.set_block_state(proto, start_x + dx, y, start_z + dz, block_state(state_id));
        }
    }

    fn set_neighbor_blocks_batch(&mut self, entries: &[u8]) {
        for entry in entries.as_chunks::<NEIGHBOR_ENTRY_SIZE>().0 {
            let dx = i32::from(entry[0].cast_signed());
            let dz = i32::from(entry[1].cast_signed());
            let state_id = u16::from_le_bytes([entry[2], entry[3]]);
            let y = i32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]);
            self.set_neighbor_block(dx, y, dz, u32::from(state_id));
        }
    }

    /// Pastes `template` with its origin at `(dx, y, dz)` from the center chunk's origin, into
    /// whichever chunks of the region it reaches. Returns the number of blocks placed.
    fn place_structure_template(
        &mut self,
        (dx, y, dz): (i32, i32, i32),
        template: &StructureTemplate,
        rotation: Rotation,
        mirror: Mirror,
        options: &TemplateOptions,
    ) -> u32 {
        let start_x = chunk_pos::start_block_x(self.x);
        let start_z = chunk_pos::start_block_z(self.z);
        let offset = |pos| template_offset((dx, y, dz), template, pos, rotation, mirror);

        let mut placed = 0u32;
        for block in &template.blocks {
            let Some((rel_x, target_y, rel_z)) = offset(block.pos) else {
                continue;
            };
            let Some(palette) = template.palette.get(block.state as usize) else {
                continue;
            };
            if palette.name == "minecraft:structure_void"
                || (options.ignore_air && palette.name == "minecraft:air")
            {
                continue;
            }
            let Some(block_state) = BlockStateResolver::resolve(palette, rotation, mirror) else {
                continue;
            };
            let swapped = options
                .swaps
                .get(&block_state.id)
                .copied()
                .map(pumpkin_data::BlockState::from_id);
            let keeps_nbt = swapped.is_none_or(|to| {
                pumpkin_data::Block::from_state_id(to.id)
                    == pumpkin_data::Block::from_state_id(block_state.id)
            });
            let block_state = swapped.unwrap_or(block_state);
            if let Some((proto, snapshot)) =
                self.neighbor_chunk_mut(rel_x.div_euclid(16), rel_z.div_euclid(16))
                && local_y(proto, target_y).is_some()
            {
                let world_x = start_x + rel_x;
                let world_z = start_z + rel_z;
                if !options.keeps_block(world_x, target_y, world_z) {
                    continue;
                }
                snapshot.set_block_state(proto, world_x, target_y, world_z, block_state);
                if let Some(be_nbt) = block.nbt.as_ref().filter(|_| keeps_nbt) {
                    let mut nbt = be_nbt.clone();
                    nbt.put_int("x", world_x);
                    nbt.put_int("y", target_y);
                    nbt.put_int("z", world_z);
                    proto.add_block_entity(nbt);
                }
                placed += 1;
            }
        }

        if !options.ignore_entities {
            self.place_template_entities((dx, y, dz), template, rotation, mirror);
        }
        placed
    }

    /// `StructureTemplate.placeEntities`, with the 3x3 region as its bounding box.
    fn place_template_entities(
        &mut self,
        (dx, y, dz): (i32, i32, i32),
        template: &StructureTemplate,
        rotation: Rotation,
        mirror: Mirror,
    ) {
        let start_x = chunk_pos::start_block_x(self.x);
        let start_z = chunk_pos::start_block_z(self.z);
        let offset = |pos| template_offset((dx, y, dz), template, pos, rotation, mirror);
        for entity in &template.entity_info_list {
            let Some((rel_x, block_y, rel_z)) = offset(entity.block_pos) else {
                continue;
            };
            let Some((proto, _)) =
                self.neighbor_chunk_mut(rel_x.div_euclid(16), rel_z.div_euclid(16))
            else {
                continue;
            };
            if local_y(proto, block_y).is_none() {
                continue;
            }
            let pos =
                StructureTemplate::transform_vec3(entity.pos, mirror, rotation, Vector3::default());
            let mut nbt = entity.nbt.clone();
            nbt.put_list(
                "Pos",
                vec![
                    NbtTag::Double(f64::from(start_x) + f64::from(dx) + pos.x),
                    NbtTag::Double(f64::from(y) + pos.y),
                    NbtTag::Double(f64::from(start_z) + f64::from(dz) + pos.z),
                ],
            );
            nbt.child_tags.remove("UUID");
            if let Some([yaw, pitch]) = nbt
                .get_list("Rotation")
                .and_then(|r| Some([r.first()?.extract_float()?, r.get(1)?.extract_float()?]))
            {
                nbt.put_list(
                    "Rotation",
                    vec![
                        NbtTag::Float(transform_yaw(yaw, rotation, mirror)),
                        NbtTag::Float(pitch),
                    ],
                );
            }
            proto.add_structure_entity(nbt);
        }
    }
}

/// Where the template position `pos` lands with the template's origin at `(dx, y, dz)`, or `None`
/// when it lies outside the template or doesn't fit in an `i32`.
fn template_offset(
    (dx, y, dz): (i32, i32, i32),
    template: &StructureTemplate,
    pos: Vector3<i32>,
    rotation: Rotation,
    mirror: Mirror,
) -> Option<(i32, i32, i32)> {
    // Reject positions outside the template before transforming them.
    if !(0..template.size.x).contains(&pos.x)
        || !(0..template.size.y).contains(&pos.y)
        || !(0..template.size.z).contains(&pos.z)
    {
        return None;
    }
    let pos = StructureTemplate::transform_block_pos(pos, mirror, rotation, Vector3::default());
    Some((
        dx.checked_add(pos.x)?,
        y.checked_add(pos.y)?,
        dz.checked_add(pos.z)?,
    ))
}

/// How `place_structure_nbt_ex` changes a template placement.
struct TemplateOptions {
    ignore_air: bool,
    ignore_entities: bool,
    integrity: f32,
    seed: u64,
    swaps: rustc_hash::FxHashMap<BlockStateId, BlockStateId>,
}

impl Default for TemplateOptions {
    fn default() -> Self {
        Self {
            ignore_air: false,
            ignore_entities: false,
            integrity: 1.0,
            seed: 0,
            swaps: rustc_hash::FxHashMap::default(),
        }
    }
}

impl TemplateOptions {
    fn keeps_block(&self, x: i32, y: i32, z: i32) -> bool {
        self.integrity >= 1.0
            || LegacyRand::from_seed(self.seed ^ hash_block_pos(x, y, z) as u64).next_f32()
                <= self.integrity
    }
}

/// `Entity.rotate` then `Entity.mirror` as `StructureTemplate.placeEntities` combines them.
fn transform_yaw(yaw: f32, rotation: Rotation, mirror: Mirror) -> f32 {
    let wrapped = pumpkin_util::math::wrap_degrees(yaw);
    let rotated = wrapped
        + match rotation {
            Rotation::None => 0.0,
            Rotation::Clockwise90 => 90.0,
            Rotation::Rotate180 => 180.0,
            Rotation::CounterClockwise90 => 270.0,
        };
    let mirrored = match mirror {
        Mirror::FrontBack => -wrapped,
        Mirror::LeftRight => 180.0 - wrapped,
        Mirror::None => wrapped,
    };
    rotated + mirrored - yaw
}

fn place_structure_nbt(
    caller: &mut WorkerCaller<'_>,
    origin: (i32, i32, i32),
    (nbt_ptr, nbt_len): (u32, u32),
    rotation: Rotation,
    mirror: Mirror,
    options: &TemplateOptions,
    (err_ptr, err_cap): (u32, u32),
) -> wasmtime::Result<i32> {
    charge(caller, nbt_len as usize)?;
    let (mem, _) = memory_and_chunk(caller)?;
    let (template, decompressed_bytes) =
        parse_structure_template(guest_bytes(mem, nbt_ptr, nbt_len as usize)?);
    // Charge decompressed bytes even if parsing failed so gzip bombs cannot bypass fuel.
    charge(caller, decompressed_bytes)?;
    if let Ok(template) = &template {
        charge(
            caller,
            template.blocks.len() + template.entity_info_list.len(),
        )?;
    }
    let (mem, buf) = memory_and_chunk(caller)?;
    let result = template.and_then(|template| {
        buf.ok_or_else(|| "no chunk is being generated".to_string())
            .map(|buf| buf.place_structure_template(origin, &template, rotation, mirror, options))
    });
    status_or_error(mem, result, err_ptr, err_cap)
}

/// Reads a structure template from `.nbt` bytes (gzipped or uncompressed) under a strict
/// decompression cap, returning both the parse result and any extra decompressed bytes to charge.
fn parse_structure_template(nbt_bytes: &[u8]) -> (Result<StructureTemplate, String>, usize) {
    use std::io::Read as _;

    let (raw, decompressed_bytes): (std::borrow::Cow<'_, [u8]>, usize) =
        if nbt_bytes.starts_with(&[0x1f, 0x8b]) {
            let mut decoder = flate2::read::GzDecoder::new(nbt_bytes)
                .take((WORKER_STRUCTURE_NBT_LIMIT_BYTES + 1) as u64);
            let mut buf = Vec::new();
            if let Err(err) = decoder.read_to_end(&mut buf) {
                let len = buf.len();
                return (
                    Err(format!("failed to decompress structure template: {err}")),
                    len,
                );
            }
            let len = buf.len();
            (std::borrow::Cow::Owned(buf), len)
        } else {
            (std::borrow::Cow::Borrowed(nbt_bytes), 0)
        };

    if raw.len() > WORKER_STRUCTURE_NBT_LIMIT_BYTES {
        return (
            Err(format!(
                "structure template exceeds {WORKER_STRUCTURE_NBT_LIMIT_BYTES}-byte limit"
            )),
            decompressed_bytes,
        );
    }
    let mut cursor = Cursor::new(raw.as_ref());
    let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
        pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
    );
    let parsed = pumpkin_nbt::Nbt::read(&mut reader)
        .map_err(|e| format!("failed to parse structure NBT: {e}"))
        .and_then(|nbt| {
            StructureTemplate::from_nbt_compound(&nbt.root_tag)
                .map_err(|e| format!("invalid structure template: {e}"))
        });
    (parsed, decompressed_bytes)
}

fn le_u16s(bytes: &[u8]) -> impl Iterator<Item = u16> + '_ {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
}

fn guest_range(ptr: u32, len: usize, mem_len: usize) -> wasmtime::Result<Range<usize>> {
    let start = ptr as usize;
    start
        .checked_add(len)
        .filter(|&end| end <= mem_len)
        .map(|end| start..end)
        .ok_or_else(|| wasmtime::Error::msg("guest pointer out of bounds"))
}

/// Byte length of `count` guest elements of `size` bytes.
fn guest_len(count: u32, size: usize) -> wasmtime::Result<usize> {
    (count as usize)
        .checked_mul(size)
        .ok_or_else(|| wasmtime::Error::msg("guest length overflows"))
}

fn guest_bytes(mem: &[u8], ptr: u32, len: usize) -> wasmtime::Result<&[u8]> {
    Ok(&mem[guest_range(ptr, len, mem.len())?])
}

fn guest_bytes_mut(mem: &mut [u8], ptr: u32, len: usize) -> wasmtime::Result<&mut [u8]> {
    let range = guest_range(ptr, len, mem.len())?;
    Ok(&mut mem[range])
}

fn guest_str(mem: &[u8], ptr: u32, len: u32) -> wasmtime::Result<&str> {
    std::str::from_utf8(guest_bytes(mem, ptr, len as usize)?)
        .map_err(|_| wasmtime::Error::msg("guest string is not UTF-8"))
}

fn write_truncated(mem: &mut [u8], ptr: u32, cap: u32, bytes: &[u8]) -> wasmtime::Result<usize> {
    let len = bytes.len().min(cap as usize);
    guest_bytes_mut(mem, ptr, len)?.copy_from_slice(&bytes[..len]);
    Ok(len)
}

/// Errors become `-(written + 1)` after writing the message to `err_ptr`.
fn status_or_error(
    mem: &mut [u8],
    result: Result<u32, String>,
    err_ptr: u32,
    err_cap: u32,
) -> wasmtime::Result<i32> {
    match result {
        Ok(value) => Ok(i32::try_from(value).unwrap_or(i32::MAX)),
        Err(message) => {
            let written = write_truncated(mem, err_ptr, err_cap, message.as_bytes())?;
            Ok(-1 - i32::try_from(written).unwrap_or(i32::MAX - 1))
        }
    }
}

struct WorkerState {
    chunk: Option<HostWorldgenChunkBuffer>,
    memory: Option<Memory>,
    limits: MemoryBudget,
}

type WorkerCaller<'a> = Caller<'a, WorkerState>;

fn chunk<'a>(caller: &'a WorkerCaller<'_>) -> Option<&'a HostWorldgenChunkBuffer> {
    caller.data().chunk.as_ref()
}

/// Whether `err` is a worker running out of fuel. That only fails the current call, since one
/// heavy chunk shouldn't turn the worker off for the whole world. The store is dropped instead of
/// pooled, as the guest may have stopped halfway through changing its own state.
fn is_out_of_fuel(err: &wasmtime::Error) -> bool {
    matches!(
        err.downcast_ref::<wasmtime::Trap>(),
        Some(wasmtime::Trap::OutOfFuel)
    )
}

/// Takes fuel for host work over `units` blocks or bytes, trapping like Wasm would when it runs out.
fn charge(caller: &mut WorkerCaller<'_>, units: usize) -> wasmtime::Result<()> {
    let cost = (units as u64).saturating_mul(HOST_FUEL_PER_UNIT);
    let left = caller
        .get_fuel()?
        .checked_sub(cost)
        .ok_or_else(|| wasmtime::Error::new(wasmtime::Trap::OutOfFuel))?;
    caller.set_fuel(left)
}

/// The height of the chunk being generated, which bounds a column scan.
fn chunk_height(caller: &WorkerCaller<'_>) -> usize {
    chunk(caller).map_or(0, |buf| buf.height as usize)
}

/// How many blocks `fill_cuboid` would write, after clipping to the chunk.
fn cuboid_volume(caller: &WorkerCaller<'_>, min: (i32, i32, i32), max: (i32, i32, i32)) -> usize {
    let span = |lo: i32, hi: i32| usize::try_from(i64::from(hi) - i64::from(lo) + 1).unwrap_or(0);
    chunk(caller).map_or(0, |buf| {
        let ys = clip_y(buf.center_chunk(), min.1, max.1);
        span(min.0.max(0), max.0.min(15))
            .saturating_mul(span(*ys.start(), *ys.end()))
            .saturating_mul(span(min.2.max(0), max.2.min(15)))
    })
}

fn chunk_mut<'a>(caller: &'a mut WorkerCaller<'_>) -> Option<&'a mut HostWorldgenChunkBuffer> {
    caller.data_mut().chunk.as_mut()
}

fn memory_and_chunk<'a>(
    caller: &'a mut WorkerCaller<'_>,
) -> wasmtime::Result<(&'a mut [u8], Option<&'a mut HostWorldgenChunkBuffer>)> {
    // Not cached yet while the module's start function runs.
    let memory = caller
        .data()
        .memory
        .or_else(|| caller.get_export("memory")?.into_memory())
        .ok_or_else(|| wasmtime::Error::msg("worker exports no memory"))?;
    let (mem, state) = memory.data_and_store_mut(caller);
    Ok((mem, state.chunk.as_mut()))
}

fn bool_abi(value: bool) -> i32 {
    i32::from(value)
}

#[expect(
    clippy::too_many_lines,
    reason = "one registration per host function of the ABI"
)]
fn add_host_functions(linker: &mut Linker<WorkerState>) -> wasmtime::Result<()> {
    linker.func_wrap(
        HOST_MODULE,
        "log",
        |mut caller: WorkerCaller<'_>, level: i32, ptr: u32, len: u32| -> wasmtime::Result<()> {
            charge(&mut caller, len as usize)?;
            let (mem, _) = memory_and_chunk(&mut caller)?;
            let message = String::from_utf8_lossy(guest_bytes(mem, ptr, len as usize)?);
            match level {
                0 => tracing::trace!("[worldgen-worker] {message}"),
                1 => tracing::debug!("[worldgen-worker] {message}"),
                2 => tracing::info!("[worldgen-worker] {message}"),
                3 => tracing::warn!("[worldgen-worker] {message}"),
                _ => tracing::error!("[worldgen-worker] {message}"),
            }
            Ok(())
        },
    )?;

    linker.func_wrap(
        HOST_MODULE,
        "get_default_block_state",
        |mut caller: WorkerCaller<'_>, ptr: u32, len: u32| -> wasmtime::Result<i32> {
            charge(&mut caller, len as usize)?;
            let (mem, _) = memory_and_chunk(&mut caller)?;
            Ok(block_by_name(guest_str(mem, ptr, len)?)
                .map_or(-1, |block| i32::from(block.default_state.id.as_u16())))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "resolve_block_state",
        |mut caller: WorkerCaller<'_>,
         name_ptr: u32,
         name_len: u32,
         props_ptr: u32,
         props_len: u32|
         -> wasmtime::Result<i32> {
            charge(
                &mut caller,
                (name_len as usize).saturating_add(props_len as usize),
            )?;
            let (mem, _) = memory_and_chunk(&mut caller)?;
            let name = guest_str(mem, name_ptr, name_len)?;
            let props = guest_str(mem, props_ptr, props_len)?;
            Ok(resolve_block_state(name, props).map_or(-1, i32::from))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "is_block_in_tag",
        |mut caller: WorkerCaller<'_>,
         state_id: u32,
         ptr: u32,
         len: u32|
         -> wasmtime::Result<i32> {
            charge(&mut caller, len as usize)?;
            let (mem, _) = memory_and_chunk(&mut caller)?;
            Ok(bool_abi(is_block_in_tag(
                state_id,
                guest_str(mem, ptr, len)?,
            )))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "get_tag_block_states",
        |mut caller: WorkerCaller<'_>,
         tag_ptr: u32,
         tag_len: u32,
         out_ptr: u32,
         out_cap: u32|
         -> wasmtime::Result<i32> {
            charge(&mut caller, tag_len as usize)?;
            let (mem, _) = memory_and_chunk(&mut caller)?;
            let tag = guest_str(mem, tag_ptr, tag_len)?;
            let Some(ids) =
                pumpkin_data::tag::get_tag_ids(pumpkin_data::tag::RegistryKey::Block, tag)
            else {
                return Ok(-1);
            };
            let write_len = ids.len().min(out_cap as usize);
            charge(&mut caller, write_len)?;
            let (mem, _) = memory_and_chunk(&mut caller)?;
            let out = guest_bytes_mut(mem, out_ptr, write_len * 2)?;
            for (dst, &id) in out.as_chunks_mut::<2>().0.iter_mut().zip(ids.iter()) {
                let block = pumpkin_data::BlockId::new(id)
                    .ok_or_else(|| wasmtime::Error::msg("invalid block ID in tag"))?;
                *dst = pumpkin_data::Block::from_id(block)
                    .default_state
                    .id
                    .as_u16()
                    .to_le_bytes();
            }
            Ok(i32::try_from(ids.len()).unwrap_or(i32::MAX))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "get_biome_id_by_name",
        |mut caller: WorkerCaller<'_>, ptr: u32, len: u32| -> wasmtime::Result<i32> {
            charge(&mut caller, len as usize)?;
            let (mem, _) = memory_and_chunk(&mut caller)?;
            Ok(pumpkin_world::biome::id_by_name(guest_str(mem, ptr, len)?).map_or(-1, i32::from))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "rotate_block_state",
        |state_id: u32, rotation: i32| -> wasmtime::Result<i32> {
            let rotation = rotation_from_abi(rotation)?;
            Ok(transform_state(state_id, |id| id.rotate(rotation)))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "mirror_block_state",
        |state_id: u32, mirror: i32| -> wasmtime::Result<i32> {
            let mirror = mirror_from_abi(mirror)?;
            Ok(transform_state(state_id, |id| id.mirror(mirror)))
        },
    )?;

    linker.func_wrap(HOST_MODULE, "get_x", |caller: WorkerCaller<'_>| {
        chunk(&caller).map_or(0, |buf| buf.x)
    })?;
    linker.func_wrap(HOST_MODULE, "get_z", |caller: WorkerCaller<'_>| {
        chunk(&caller).map_or(0, |buf| buf.z)
    })?;
    linker.func_wrap(HOST_MODULE, "get_min_y", |caller: WorkerCaller<'_>| {
        chunk(&caller).map_or(0, |buf| buf.min_y)
    })?;
    linker.func_wrap(HOST_MODULE, "get_height", |caller: WorkerCaller<'_>| {
        chunk(&caller).map_or(0, |buf| buf.height)
    })?;
    linker.func_wrap(HOST_MODULE, "get_sea_level", |caller: WorkerCaller<'_>| {
        chunk(&caller).map_or(63, |buf| buf.center_chunk().get_sea_level())
    })?;
    linker.func_wrap(
        HOST_MODULE,
        "get_dimension",
        |mut caller: WorkerCaller<'_>, out_ptr: u32, out_cap: u32| -> wasmtime::Result<u32> {
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let dimension = buf.map_or("", |buf| buf.dimension);
            write_truncated(mem, out_ptr, out_cap, dimension.as_bytes())?;
            Ok(u32::try_from(dimension.len()).unwrap_or(u32::MAX))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "run_vanilla",
        |mut caller: WorkerCaller<'_>| {
            bool_abi(chunk_mut(&mut caller).is_some_and(HostWorldgenChunkBuffer::run_vanilla))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "run_vanilla_feature_steps",
        |mut caller: WorkerCaller<'_>, step_mask: u32| -> wasmtime::Result<i32> {
            let steps = FeatureSteps::from_bits(step_mask).ok_or_else(|| {
                wasmtime::Error::msg(format!("invalid feature step mask {step_mask:#x}"))
            })?;
            Ok(bool_abi(chunk_mut(&mut caller).is_some_and(|buf| {
                matches!(buf.borrows.target(), TargetRef::Region(_)) && buf.run_vanilla_steps(steps)
            })))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "place_feature",
        |mut caller: WorkerCaller<'_>,
         name_ptr: u32,
         name_len: u32,
         dx: i32,
         y: i32,
         dz: i32,
         seed: i64,
         flags: u32|
         -> wasmtime::Result<i32> {
            if flags & !PLACE_FEATURE_WITH_MODIFIERS != 0 {
                return Err(wasmtime::Error::msg(format!(
                    "invalid place_feature flags {flags:#x}"
                )));
            }
            charge(&mut caller, FEATURE_PLACEMENT_UNITS + name_len as usize)?;
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let Some(key) = PlacedFeatureKey::from_name(guest_str(mem, name_ptr, name_len)?) else {
                return Ok(-1);
            };
            Ok(bool_abi(buf.is_some_and(|buf| {
                buf.place_feature(
                    key,
                    (dx, y, dz),
                    seed as u64,
                    flags & PLACE_FEATURE_WITH_MODIFIERS != 0,
                )
            })))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "sample_vanilla_biome_id",
        |mut caller: WorkerCaller<'_>, x: i32, y: i32, z: i32| -> wasmtime::Result<i32> {
            charge(&mut caller, VANILLA_SAMPLE_UNITS)?;
            Ok(chunk(&caller)
                .and_then(|buf| buf.borrows.vanilla())
                .map_or(-1, |vanilla| i32::from(vanilla.sample_biome_id(x, y, z))))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "sample_vanilla_height",
        |mut caller: WorkerCaller<'_>, x: i32, z: i32| -> wasmtime::Result<i64> {
            charge(&mut caller, VANILLA_SAMPLE_UNITS)?;
            Ok(chunk_mut(&mut caller).map_or(i64::MIN, |buf| {
                let Some(vanilla) = buf.borrows.vanilla() else {
                    return i64::MIN;
                };
                i64::from(vanilla.sample_surface_height(x, z, &mut buf.vanilla_heights))
            }))
        },
    )?;

    linker.func_wrap(
        HOST_MODULE,
        "sample_vanilla_heightmap",
        |mut caller: WorkerCaller<'_>, out_ptr: u32| -> wasmtime::Result<u32> {
            charge(&mut caller, COLUMN_COUNT * VANILLA_SAMPLE_UNITS)?;
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let out = guest_bytes_mut(mem, out_ptr, COLUMN_COUNT * 4)?;
            let Some(buf) = buf else {
                return Ok(0);
            };
            let Some(vanilla) = buf.borrows.vanilla() else {
                return Ok(0);
            };
            let (start_x, start_z) = (
                chunk_pos::start_block_x(buf.x),
                chunk_pos::start_block_z(buf.z),
            );
            for (i, dst) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                // Indexed `x * 16 + z`.
                let (x, z) = ((i / 16) as i32, (i % 16) as i32);
                let height = vanilla.sample_surface_height(
                    start_x + x,
                    start_z + z,
                    &mut buf.vanilla_heights,
                );
                *dst = height.to_le_bytes();
            }
            Ok(COLUMN_COUNT as u32)
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "sample_vanilla_climate_grid",
        |mut caller: WorkerCaller<'_>, out_ptr: u32, out_cap: u32| -> wasmtime::Result<u32> {
            let cells = chunk(&caller).map_or(0, |buf| buf.center_chunk().flat_biome_map.len());
            charge(&mut caller, cells * VANILLA_SAMPLE_UNITS)?;
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let Some(buf) = buf else {
                return Ok(0);
            };
            let Some(vanilla) = buf.borrows.vanilla() else {
                return Ok(0);
            };
            let points =
                vanilla.sample_climate_cells(buf.x, buf.z, buf.min_y, buf.center_chunk().height());
            let write_len = points.len().min(out_cap as usize);
            let out = guest_bytes_mut(mem, out_ptr, write_len * CLIMATE_POINT_SIZE)?;
            for (dst, point) in out
                .as_chunks_mut::<CLIMATE_POINT_SIZE>()
                .0
                .iter_mut()
                .zip(&points)
            {
                let values = [
                    point.temperature,
                    point.humidity,
                    point.continentalness,
                    point.erosion,
                    point.depth,
                    point.weirdness,
                ];
                for (field, value) in dst.as_chunks_mut::<4>().0.iter_mut().zip(values) {
                    *field = unquantize_coord(value).to_le_bytes();
                }
            }
            Ok(u32::try_from(points.len()).unwrap_or(u32::MAX))
        },
    )?;

    linker.func_wrap(
        HOST_MODULE,
        "get_block_state_id",
        |caller: WorkerCaller<'_>, x: i32, y: i32, z: i32| {
            chunk(&caller).map_or(0, |buf| u32::from(buf.get_block_state_id(x, y, z)))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "set_block_state_id",
        |mut caller: WorkerCaller<'_>, x: i32, y: i32, z: i32, state_id: u32| {
            if let Some(buf) = chunk_mut(&mut caller) {
                buf.set_block_state_id(x, y, z, state_id);
            }
        },
    )?;
    for (name, test) in [
        (
            "is_air",
            pumpkin_data::BlockState::is_air as fn(&pumpkin_data::BlockState) -> bool,
        ),
        ("is_solid", pumpkin_data::BlockState::is_solid),
        ("is_liquid", pumpkin_data::BlockState::is_liquid),
    ] {
        linker.func_wrap(
            HOST_MODULE,
            name,
            move |caller: WorkerCaller<'_>, x: i32, y: i32, z: i32| {
                let state_id = chunk(&caller).map_or(0, |buf| buf.get_block_state_id(x, y, z));
                bool_abi(test(block_state(u32::from(state_id))))
            },
        )?;
    }
    linker.func_wrap(
        HOST_MODULE,
        "replace_block",
        |mut caller: WorkerCaller<'_>, x: i32, y: i32, z: i32, expected: u32, new_state: u32| {
            bool_abi(
                chunk_mut(&mut caller)
                    .is_some_and(|buf| buf.replace_block(x, y, z, expected, new_state)),
            )
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "get_top_y",
        |mut caller: WorkerCaller<'_>, x: i32, z: i32| -> wasmtime::Result<i32> {
            let units = chunk_height(&caller);
            charge(&mut caller, units)?;
            Ok(chunk(&caller).map_or(0, |buf| {
                buf.get_top_y_by_kind(x, z, HeightMap::WorldSurface)
            }))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "get_top_y_by_kind",
        |mut caller: WorkerCaller<'_>, x: i32, z: i32, kind: i32| -> wasmtime::Result<i32> {
            let kind = heightmap_from_abi(kind)?;
            let units = chunk_height(&caller);
            charge(&mut caller, units)?;
            Ok(chunk(&caller).map_or(0, |buf| buf.get_top_y_by_kind(x, z, kind)))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "fill_layer",
        |mut caller: WorkerCaller<'_>, y: i32, state_id: u32| -> wasmtime::Result<()> {
            let units = cuboid_volume(&caller, (0, y, 0), (15, y, 15));
            charge(&mut caller, units)?;
            if let Some(buf) = chunk_mut(&mut caller) {
                buf.fill_cuboid((0, y, 0), (15, y, 15), state_id);
            }
            Ok(())
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "fill_cuboid",
        |mut caller: WorkerCaller<'_>,
         min_x: i32,
         min_y: i32,
         min_z: i32,
         max_x: i32,
         max_y: i32,
         max_z: i32,
         state_id: u32|
         -> wasmtime::Result<()> {
            let (min, max) = ((min_x, min_y, min_z), (max_x, max_y, max_z));
            let units = cuboid_volume(&caller, min, max);
            charge(&mut caller, units)?;
            if let Some(buf) = chunk_mut(&mut caller) {
                buf.fill_cuboid(min, max, state_id);
            }
            Ok(())
        },
    )?;

    linker.func_wrap(
        HOST_MODULE,
        "get_neighbor_top_y",
        |mut caller: WorkerCaller<'_>, dx: i32, dz: i32, kind: i32| -> wasmtime::Result<i32> {
            let kind = heightmap_from_abi(kind)?;
            let units = chunk_height(&caller);
            charge(&mut caller, units)?;
            Ok(chunk(&caller)
                .and_then(|buf| buf.get_neighbor_top_y(dx, dz, kind))
                .unwrap_or(i32::MIN))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "get_heightmap_by_kind",
        |mut caller: WorkerCaller<'_>, kind: i32, out_ptr: u32| -> wasmtime::Result<u32> {
            let kind = heightmap_from_abi(kind)?;
            let units = COLUMN_COUNT * chunk_height(&caller);
            charge(&mut caller, units)?;
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let out = guest_bytes_mut(mem, out_ptr, COLUMN_COUNT * 4)?;
            let Some(buf) = buf else {
                return Ok(0);
            };
            for (i, dst) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                // Indexed `x * 16 + z`.
                let (x, z) = ((i / 16) as i32, (i % 16) as i32);
                *dst = buf.get_top_y_by_kind(x, z, kind).to_le_bytes();
            }
            Ok(COLUMN_COUNT as u32)
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "get_column_blocks",
        |mut caller: WorkerCaller<'_>,
         x: i32,
         z: i32,
         min_y: i32,
         max_y: i32,
         out_ptr: u32,
         out_cap: u32|
         -> wasmtime::Result<u32> {
            let units = chunk_height(&caller);
            charge(&mut caller, units)?;
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let total = buf
                .as_deref()
                .map_or(0, |buf| buf.column_len(x, z, min_y, max_y));
            let write_len = total.min(out_cap as usize);
            let out = guest_bytes_mut(mem, out_ptr, write_len * 2)?;
            if let Some(buf) = buf
                && write_len > 0
            {
                buf.write_column_blocks(x, z, min_y, max_y, out);
            }
            Ok(u32::try_from(total).unwrap_or(u32::MAX))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "set_column_blocks",
        |mut caller: WorkerCaller<'_>,
         x: i32,
         z: i32,
         min_y: i32,
         ptr: u32,
         count: u32|
         -> wasmtime::Result<()> {
            charge(&mut caller, count as usize)?;
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let states = guest_bytes(mem, ptr, guest_len(count, 2)?)?;
            if let Some(buf) = buf {
                buf.set_column_blocks(x, z, min_y, states);
            }
            Ok(())
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "set_blocks_batch",
        |mut caller: WorkerCaller<'_>, ptr: u32, count: u32| -> wasmtime::Result<()> {
            charge(&mut caller, count as usize)?;
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let entries = guest_bytes(mem, ptr, guest_len(count, BLOCK_ENTRY_SIZE)?)?;
            if let Some(buf) = buf {
                buf.set_blocks_batch(entries);
            }
            Ok(())
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "get_section_blocks",
        |mut caller: WorkerCaller<'_>, section_y: i32, out_ptr: u32| -> wasmtime::Result<u32> {
            charge(&mut caller, SECTION_VOLUME)?;
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let out = guest_bytes_mut(mem, out_ptr, SECTION_VOLUME * 2)?;
            let Some(buf) = buf else {
                return Ok(0);
            };
            buf.write_section_blocks(section_y, out);
            Ok(SECTION_VOLUME as u32)
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "set_section_blocks",
        |mut caller: WorkerCaller<'_>,
         section_y: i32,
         ptr: u32,
         count: u32|
         -> wasmtime::Result<()> {
            charge(&mut caller, count as usize)?;
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let states = guest_bytes(mem, ptr, guest_len(count, 2)?)?;
            if let Some(buf) = buf
                && count as usize == SECTION_VOLUME
            {
                buf.set_section_blocks(section_y, states);
            }
            Ok(())
        },
    )?;

    linker.func_wrap(
        HOST_MODULE,
        "get_biome_id",
        |caller: WorkerCaller<'_>, x: i32, y: i32, z: i32| {
            chunk(&caller).map_or(0, |buf| u32::from(buf.get_biome_id(x, y, z)))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "set_biome_id",
        |mut caller: WorkerCaller<'_>, x: i32, y: i32, z: i32, biome_id: u32| {
            if let Some(buf) = chunk_mut(&mut caller) {
                buf.set_biome_id(x, y, z, biome_id);
            }
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "fill_biome_id",
        |mut caller: WorkerCaller<'_>, biome_id: u32| {
            if let Some(biome_id) = known_biome_id(biome_id)
                && let Some(buf) = chunk_mut(&mut caller)
            {
                buf.center_chunk_mut().0.flat_biome_map.fill(biome_id);
            }
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "get_biomes_grid",
        |mut caller: WorkerCaller<'_>, out_ptr: u32, out_cap: u32| -> wasmtime::Result<u32> {
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let biomes = buf.map_or(&[][..], |buf| &buf.center_chunk().flat_biome_map);
            write_truncated(mem, out_ptr, out_cap, biomes)?;
            Ok(u32::try_from(biomes.len()).unwrap_or(u32::MAX))
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "set_biomes_grid",
        |mut caller: WorkerCaller<'_>, ptr: u32, len: u32| -> wasmtime::Result<()> {
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let biomes = guest_bytes(mem, ptr, len as usize)?;
            if let Some(buf) = buf {
                let map = &mut buf.center_chunk_mut().0.flat_biome_map;
                if biomes.len() == map.len() && biomes.iter().all(|&id| is_known_biome_id(id)) {
                    map.copy_from_slice(biomes);
                }
            }
            Ok(())
        },
    )?;

    linker.func_wrap(
        HOST_MODULE,
        "set_block_entity_nbt",
        |mut caller: WorkerCaller<'_>,
         x: i32,
         y: i32,
         z: i32,
         nbt_ptr: u32,
         nbt_len: u32,
         err_ptr: u32,
         err_cap: u32|
         -> wasmtime::Result<i32> {
            charge(&mut caller, nbt_len as usize)?;
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let nbt = guest_bytes(mem, nbt_ptr, nbt_len as usize)?;
            let result = buf
                .ok_or_else(|| "no chunk is being generated".to_string())
                .and_then(|buf| buf.set_block_entity_nbt(x, y, z, nbt))
                .map(|()| 0);
            status_or_error(mem, result, err_ptr, err_cap)
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "spawn_initial_entity",
        |mut caller: WorkerCaller<'_>,
         type_ptr: u32,
         type_len: u32,
         x: f64,
         y: f64,
         z: f64,
         nbt_ptr: u32,
         nbt_len: u32,
         err_ptr: u32,
         err_cap: u32|
         -> wasmtime::Result<i32> {
            charge(
                &mut caller,
                (type_len as usize).saturating_add(nbt_len as usize),
            )?;
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let entity_type = guest_str(mem, type_ptr, type_len)?;
            let nbt = if nbt_len == 0 {
                None
            } else {
                Some(guest_bytes(mem, nbt_ptr, nbt_len as usize)?)
            };
            let result = buf
                .ok_or_else(|| "no chunk is being generated".to_string())
                .and_then(|buf| buf.spawn_initial_entity(entity_type, (x, y, z), nbt))
                .map(|()| 0);
            status_or_error(mem, result, err_ptr, err_cap)
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "place_structure_nbt",
        |mut caller: WorkerCaller<'_>,
         dx: i32,
         y: i32,
         dz: i32,
         nbt_ptr: u32,
         nbt_len: u32,
         rotation: i32,
         mirror: i32,
         err_ptr: u32,
         err_cap: u32|
         -> wasmtime::Result<i32> {
            let rotation = rotation_from_abi(rotation)?;
            let mirror = mirror_from_abi(mirror)?;
            place_structure_nbt(
                &mut caller,
                (dx, y, dz),
                (nbt_ptr, nbt_len),
                rotation,
                mirror,
                &TemplateOptions::default(),
                (err_ptr, err_cap),
            )
        },
    )?;

    linker.func_wrap(
        HOST_MODULE,
        "place_structure_nbt_ex",
        |mut caller: WorkerCaller<'_>,
         dx: i32,
         y: i32,
         dz: i32,
         nbt_ptr: u32,
         nbt_len: u32,
         rotation: i32,
         mirror: i32,
         flags: u32,
         integrity: f32,
         seed: i64,
         swaps_ptr: u32,
         swap_count: u32,
         err_ptr: u32,
         err_cap: u32|
         -> wasmtime::Result<i32> {
            let rotation = rotation_from_abi(rotation)?;
            let mirror = mirror_from_abi(mirror)?;
            if flags & !(STRUCTURE_IGNORE_AIR | STRUCTURE_IGNORE_ENTITIES) != 0 {
                return Err(wasmtime::Error::msg(format!(
                    "invalid place_structure_nbt_ex flags {flags:#x}"
                )));
            }
            charge(&mut caller, swap_count as usize)?;
            let (mem, _) = memory_and_chunk(&mut caller)?;
            let bytes = guest_bytes(mem, swaps_ptr, guest_len(swap_count, BLOCK_SWAP_SIZE)?)?;
            let mut swaps = rustc_hash::FxHashMap::default();
            for &[from_lo, from_hi, to_lo, to_hi] in bytes.as_chunks::<BLOCK_SWAP_SIZE>().0 {
                let (Some(from), Some(to)) = (
                    BlockStateId::new(u16::from_le_bytes([from_lo, from_hi])),
                    BlockStateId::new(u16::from_le_bytes([to_lo, to_hi])),
                ) else {
                    return Err(wasmtime::Error::msg(
                        "invalid block state in structure swaps",
                    ));
                };
                swaps.entry(from).or_insert(to);
            }
            let options = TemplateOptions {
                ignore_air: flags & STRUCTURE_IGNORE_AIR != 0,
                ignore_entities: flags & STRUCTURE_IGNORE_ENTITIES != 0,
                integrity: if integrity.is_nan() {
                    1.0
                } else {
                    integrity.clamp(0.0, 1.0)
                },
                seed: seed as u64,
                swaps,
            };
            place_structure_nbt(
                &mut caller,
                (dx, y, dz),
                (nbt_ptr, nbt_len),
                rotation,
                mirror,
                &options,
                (err_ptr, err_cap),
            )
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "set_block_entity_loot_table",
        |mut caller: WorkerCaller<'_>,
         x: i32,
         y: i32,
         z: i32,
         table_ptr: u32,
         table_len: u32,
         seed: i64,
         err_ptr: u32,
         err_cap: u32|
         -> wasmtime::Result<i32> {
            charge(&mut caller, table_len as usize)?;
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let table = guest_str(mem, table_ptr, table_len)?.to_string();
            let result = buf
                .ok_or_else(|| "no chunk is being generated".to_string())
                .and_then(|buf| buf.set_block_entity_loot_table(x, y, z, &table, seed))
                .map(|()| 0);
            status_or_error(mem, result, err_ptr, err_cap)
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "has_neighbor_access",
        |caller: WorkerCaller<'_>| {
            bool_abi(
                chunk(&caller)
                    .is_some_and(|buf| matches!(buf.borrows.target, ErasedTarget::Region(..))),
            )
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "get_neighbor_block",
        |caller: WorkerCaller<'_>, dx: i32, y: i32, dz: i32| {
            chunk(&caller)
                .and_then(|buf| buf.neighbor_block_state(dx, y, dz))
                .map_or(0, u32::from)
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "set_neighbor_block",
        |mut caller: WorkerCaller<'_>, dx: i32, y: i32, dz: i32, state_id: u32| {
            if let Some(buf) = chunk_mut(&mut caller) {
                buf.set_neighbor_block(dx, y, dz, state_id);
            }
        },
    )?;
    linker.func_wrap(
        HOST_MODULE,
        "set_neighbor_blocks_batch",
        |mut caller: WorkerCaller<'_>, ptr: u32, count: u32| -> wasmtime::Result<()> {
            charge(&mut caller, count as usize)?;
            let (mem, buf) = memory_and_chunk(&mut caller)?;
            let entries = guest_bytes(mem, ptr, guest_len(count, NEIGHBOR_ENTRY_SIZE)?)?;
            if let Some(buf) = buf {
                buf.set_neighbor_blocks_batch(entries);
            }
            Ok(())
        },
    )?;
    Ok(())
}

struct GuestExports {
    memory: Memory,
    alloc: Option<TypedFunc<(u32, u32), u32>>,
    generate_phase: TypedFunc<i32, ()>,
    find_spawn_position: Option<TypedFunc<(), u32>>,
    structure_surface: Option<TypedFunc<(i32, i32), i64>>,
    structure_biome: Option<TypedFunc<(i32, i32, i32), i32>>,
}

impl GuestExports {
    fn new(instance: &Instance, store: &mut Store<WorkerState>) -> wasmtime::Result<Self> {
        fn optional<P: wasmtime::WasmParams, R: wasmtime::WasmResults>(
            instance: &Instance,
            store: &mut Store<WorkerState>,
            name: &str,
        ) -> wasmtime::Result<Option<TypedFunc<P, R>>> {
            instance
                .get_func(&mut *store, name)
                .map(|func| func.typed(&*store))
                .transpose()
        }
        let alloc = optional(instance, store, "wg_alloc")?;
        let find_spawn_position = optional(instance, store, "wg_find_spawn_position")?;

        Ok(Self {
            memory: instance
                .get_memory(&mut *store, "memory")
                .ok_or_else(|| wasmtime::Error::msg("worldgen worker exports no memory"))?,
            alloc,
            generate_phase: instance.get_typed_func(&mut *store, "wg_generate_phase")?,
            find_spawn_position,
            structure_surface: optional(instance, store, "wg_structure_surface")?,
            structure_biome: optional(instance, store, "wg_structure_biome")?,
        })
    }

    fn alloc(
        &self,
        store: &mut Store<WorkerState>,
        size: u32,
        align: u32,
    ) -> wasmtime::Result<u32> {
        let alloc = self
            .alloc
            .as_ref()
            .ok_or_else(|| wasmtime::Error::msg("worldgen worker exports no wg_alloc"))?;
        match alloc.call(&mut *store, (size, align))? {
            0 => Err(wasmtime::Error::msg("wg_alloc returned null")),
            ptr => Ok(ptr),
        }
    }
}

struct PooledWorker {
    store: Store<WorkerState>,
    exports: GuestExports,
}

/// Takes the chunk out of the store when the phase ends, even on a trap.
struct ScopedChunkGuard<'a> {
    worker: &'a mut PooledWorker,
}

impl Drop for ScopedChunkGuard<'_> {
    fn drop(&mut self) {
        self.worker.store.data_mut().chunk = None;
    }
}

/// Caps the total linear memory and table elements a worker can hold across all memories/tables.
#[derive(Default)]
struct MemoryBudget {
    used: usize,
    table_elements: usize,
}

impl ResourceLimiter for MemoryBudget {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if maximum.is_some_and(|maximum| desired > maximum) {
            return Ok(false);
        }
        // Wasmtime can report failures without a matching request. Keep approved bytes charged
        // until the store is dropped so failure notifications never refund live memory.
        match desired
            .checked_sub(current)
            .and_then(|growth| self.used.checked_add(growth))
        {
            Some(used) if used <= WORKER_MEMORY_LIMIT_BYTES => {
                self.used = used;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if maximum.is_some_and(|maximum| desired > maximum) {
            return Ok(false);
        }
        match desired
            .checked_sub(current)
            .and_then(|growth| self.table_elements.checked_add(growth))
        {
            Some(total) if total <= WORKER_TABLE_LIMIT_ELEMENTS => {
                self.table_elements = total;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn tables(&self) -> usize {
        WORKER_TABLE_LIMIT_COUNT
    }
}

/// Pool of Wasm worldgen workers shared by the chunk generation threads.
pub struct SyncWasmWorldgen {
    engine: Engine,
    instance_pre: InstancePre<WorkerState>,
    dimension: Dimension,
    seed: u64,
    config: Arc<[u8]>,
    pool: SegQueue<PooledWorker>,
    workers_created: AtomicUsize,
    /// Set after the first trap so a broken worker isn't re-instantiated and logged for every chunk.
    disabled: AtomicBool,
}

impl SyncWasmWorldgen {
    pub fn new(
        wasm_bytes: &[u8],
        dimension: Dimension,
        seed: u64,
        config: Vec<u8>,
        cache_dir: Option<&std::path::Path>,
    ) -> wasmtime::Result<Self> {
        let mut cfg = Self::engine_config();
        // The plugin runtime's cache, so a worker is only compiled once across restarts.
        if let Some(cache_dir) = cache_dir {
            let mut cache_config = CacheConfig::new();
            cache_config.with_directory(cache_dir);
            cfg.cache(Some(wasmtime::Cache::new(cache_config)?));
        }
        Self::with_engine(Engine::new(&cfg)?, wasm_bytes, dimension, seed, config)
    }

    fn engine_config() -> Config {
        let mut cfg = Config::new();
        // Wasmtime's resource limiter does not see growth of shared memories.
        cfg.consume_fuel(true).wasm_threads(false);
        cfg
    }

    fn with_engine(
        engine: Engine,
        wasm_bytes: &[u8],
        dimension: Dimension,
        seed: u64,
        config: Vec<u8>,
    ) -> wasmtime::Result<Self> {
        let mut linker = Linker::<WorkerState>::new(&engine);
        add_host_functions(&mut linker)?;
        let module = Module::new(&engine, wasm_bytes)?;
        let instance_pre = linker.instantiate_pre(&module)?;
        let worldgen = Self {
            engine,
            instance_pre,
            dimension,
            seed,
            config: config.into(),
            pool: SegQueue::new(),
            workers_created: AtomicUsize::new(0),
            disabled: AtomicBool::new(false),
        };
        // Missing exports or a failing `wg_init` should fail here, before the world uses it.
        let worker = worldgen.checkout()?;
        worldgen.release(worker);
        Ok(worldgen)
    }

    #[must_use]
    pub fn workers_created(&self) -> usize {
        self.workers_created.load(Ordering::Relaxed)
    }

    fn checkout(&self) -> wasmtime::Result<PooledWorker> {
        if let Some(worker) = self.pool.pop() {
            return Ok(worker);
        }
        self.workers_created.fetch_add(1, Ordering::Relaxed);
        let mut store = Store::new(
            &self.engine,
            WorkerState {
                chunk: None,
                memory: None,
                limits: MemoryBudget::default(),
            },
        );
        store.limiter(|state| &mut state.limits);
        store.set_fuel(WORKER_PHASE_FUEL_BUDGET)?;
        let instance = self.instance_pre.instantiate(&mut store)?;
        let exports = GuestExports::new(&instance, &mut store)?;
        store.data_mut().memory = Some(exports.memory);
        if let Some(init) = instance.get_func(&mut store, "wg_init") {
            let init = init.typed::<(i64, u32, u32), ()>(&store)?;
            let len = u32::try_from(self.config.len())?;
            // The guest owns the config buffer after `wg_init` and frees it itself.
            let ptr = if len == 0 {
                0
            } else {
                let ptr = exports.alloc(&mut store, len, 1)?;
                exports
                    .memory
                    .write(&mut store, ptr as usize, &self.config)?;
                ptr
            };
            init.call(&mut store, (self.seed.cast_signed(), ptr, len))?;
        } else if !self.config.is_empty() {
            return Err(wasmtime::Error::msg(
                "worldgen worker was given config but exports no wg_init",
            ));
        }
        Ok(PooledWorker { store, exports })
    }

    fn disable(&self, context: &str, err: &wasmtime::Error) {
        if !self.disabled.swap(true, Ordering::SeqCst) {
            tracing::error!("Worldgen worker failed in {context}, disabling it: {err}");
        }
        while self.pool.pop().is_some() {}
    }

    /// Returns a store to the pool. Once the worker is disabled, idle stores are dropped instead.
    fn release(&self, worker: PooledWorker) {
        self.pool.push(worker);
        // `disable` may have drained the pool between the call finishing and this push.
        if self.disabled.load(Ordering::SeqCst) {
            while self.pool.pop().is_some() {}
        }
    }

    /// Runs `phase` on a pooled worker. Returns whether the worker failed or is disabled without
    /// having run the vanilla step, so the caller should run that step in its place.
    fn run_with_target(&self, phase: WorldgenPhase, buffer: HostWorldgenChunkBuffer) -> bool {
        if self.disabled.load(Ordering::Relaxed) {
            return true;
        }
        let mut worker = match self.checkout() {
            Ok(worker) => worker,
            Err(err) => {
                self.disable("init", &err);
                return true;
            }
        };

        if let Err(err) = worker.store.set_fuel(WORKER_PHASE_FUEL_BUDGET) {
            tracing::error!("Failed to reset worldgen worker fuel: {err}");
            return true;
        }

        let (x, z) = (buffer.x, buffer.z);
        worker.store.data_mut().chunk = Some(buffer);
        let (call_result, needs_fallback) = {
            let guard = ScopedChunkGuard {
                worker: &mut worker,
            };
            let result = guard
                .worker
                .exports
                .generate_phase
                .call(&mut guard.worker.store, phase as i32);
            let needs_fallback = result.is_err()
                && guard
                    .worker
                    .store
                    .data_mut()
                    .chunk
                    .as_mut()
                    .is_some_and(HostWorldgenChunkBuffer::rollback);
            (result, needs_fallback)
        };

        match call_result {
            Ok(()) => {
                self.release(worker);
                false
            }
            Err(err) if is_out_of_fuel(&err) => {
                tracing::warn!(
                    "Worldgen worker ran out of fuel in phase {phase:?} of chunk {x}, {z}"
                );
                needs_fallback
            }
            Err(err) => {
                self.disable(&format!("phase {phase:?}"), &err);
                needs_fallback
            }
        }
    }

    /// Runs a query export on a pooled worker. An error disables the worker, as a failed phase
    /// does, except running out of fuel, which only fails this query.
    fn query<T>(
        &self,
        name: &str,
        fuel: u64,
        call: impl FnOnce(&mut PooledWorker) -> wasmtime::Result<T>,
    ) -> Option<T> {
        if self.disabled.load(Ordering::Relaxed) {
            return None;
        }
        let mut worker = self
            .checkout()
            .inspect_err(|err| self.disable("init", err))
            .ok()?;
        worker.store.set_fuel(fuel).ok()?;
        match call(&mut worker) {
            Ok(value) => {
                self.release(worker);
                Some(value)
            }
            Err(err) => {
                if !is_out_of_fuel(&err) {
                    self.disable(name, &err);
                }
                None
            }
        }
    }

    fn invoke_phase(
        &self,
        phase: WorldgenPhase,
        proto_chunk: &mut ProtoChunk,
        vanilla: Option<&VanillaGenerator>,
        run_vanilla: Option<&dyn Fn(&mut ProtoChunk)>,
    ) -> bool {
        let buffer = HostWorldgenChunkBuffer {
            x: proto_chunk.x,
            z: proto_chunk.z,
            min_y: i32::from(proto_chunk.bottom_y()),
            height: u32::from(proto_chunk.height()),
            dimension: self.dimension.minecraft_name,
            borrows: ErasedBorrows::new(Target::Single(&mut *proto_chunk, run_vanilla), vanilla),
            vanilla_ran: false,
            replay_vanilla_on_failure: false,
            undo: rustc_hash::FxHashMap::default(),
            vanilla_heights: rustc_hash::FxHashMap::default(),
        };
        // A broken worker shouldn't leave the chunk without this phase when vanilla can do it.
        if self.run_with_target(phase, buffer) {
            let Some(run_vanilla) = run_vanilla else {
                return false;
            };
            run_vanilla(proto_chunk);
        }
        true
    }

    fn invoke_features(
        &self,
        cache: &mut Cache,
        block_registry: &dyn WorldPortalExt,
        vanilla: Option<&VanillaGenerator>,
        run_vanilla: Option<&VanillaFeatures<'_>>,
    ) {
        let mid = ((cache.size * cache.size) >> 1) as usize;
        let (x, z, min_y, height) = {
            let chunk = cache.chunks[mid].get_proto_chunk_mut();
            (
                chunk.x,
                chunk.z,
                i32::from(chunk.bottom_y()),
                u32::from(chunk.height()),
            )
        };
        let buffer = HostWorldgenChunkBuffer {
            x,
            z,
            min_y,
            height,
            dimension: self.dimension.minecraft_name,
            borrows: ErasedBorrows::new(
                Target::Region(&mut *cache, block_registry, run_vanilla),
                vanilla,
            ),
            vanilla_ran: false,
            replay_vanilla_on_failure: false,
            undo: rustc_hash::FxHashMap::default(),
            vanilla_heights: rustc_hash::FxHashMap::default(),
        };
        if self.run_with_target(WorldgenPhase::Features, buffer)
            && let Some(run_vanilla) = run_vanilla
        {
            run_vanilla(cache, FeatureSteps::ALL);
        }
    }
}

impl CustomChunkGenerator for SyncWasmWorldgen {
    fn trim_idle_workers(&self) {
        // Keep one initialized store for the next request.
        while self.pool.len() > 1 {
            self.pool.pop();
        }
    }

    fn dimension(&self) -> &Dimension {
        &self.dimension
    }

    fn seed(&self) -> u64 {
        self.seed
    }

    fn find_spawn_position(&self) -> Option<BlockPos> {
        self.query("find_spawn_position", WORKER_PHASE_FUEL_BUDGET, |worker| {
            let Some(find) = worker.exports.find_spawn_position.clone() else {
                return Ok(None);
            };
            let ptr = find.call(&mut worker.store, ())?;
            if ptr == 0 {
                return Ok(None);
            }
            let mut xyz = [0u8; 12];
            worker
                .exports
                .memory
                .read(&worker.store, ptr as usize, &mut xyz)?;
            let coord = |i: usize| i32::from_le_bytes([xyz[i], xyz[i + 1], xyz[i + 2], xyz[i + 3]]);
            Ok(Some(BlockPos::new(coord(0), coord(4), coord(8))))
        })
        .flatten()
    }

    fn structure_surface(&self, x: i32, z: i32) -> Result<Option<i32>, StructureQueryFailed> {
        Ok(self
            .query("structure_surface", WORKER_QUERY_FUEL_BUDGET, |worker| {
                worker
                    .exports
                    .structure_surface
                    .as_ref()
                    .map(|surface| surface.call(&mut worker.store, (x, z)))
                    .transpose()
            })
            .ok_or(StructureQueryFailed)?
            .and_then(|y| i32::try_from(y).ok()))
    }

    fn supports_biome_query(&self) -> bool {
        matches!(
            self.instance_pre.module().get_export("wg_structure_biome"),
            Some(wasmtime::ExternType::Func(_))
        )
    }

    fn biome_id_at(&self, x: i32, y: i32, z: i32) -> Result<Option<u8>, StructureQueryFailed> {
        Ok(self
            .query("structure_biome", WORKER_QUERY_FUEL_BUDGET, |worker| {
                worker
                    .exports
                    .structure_biome
                    .as_ref()
                    .map(|biome| biome.call(&mut worker.store, (x, y, z)))
                    .transpose()
            })
            .ok_or(StructureQueryFailed)?
            .and_then(|id| u8::try_from(id).ok())
            .filter(|&id| is_known_biome_id(id)))
    }

    fn structure_biome(
        &self,
        x: i32,
        y: i32,
        z: i32,
    ) -> Result<Option<&'static pumpkin_data::chunk::Biome>, StructureQueryFailed> {
        // No vanilla structure lists the void, which keeps them out of unbound plugin biomes.
        Ok(self.biome_id_at(x, y, z)?.map(|id| {
            pumpkin_world::biome::worldgen_biome(id)
                .unwrap_or(&pumpkin_data::biome::Biome::THE_VOID)
        }))
    }

    fn step_to_biomes(&self, chunk: &mut ProtoChunk) {
        self.step_to_biomes_with_vanilla(chunk, None, None);
    }

    fn step_to_noise(&self, chunk: &mut ProtoChunk) {
        self.step_to_noise_with_vanilla(chunk, None, None);
    }

    fn step_to_surface(&self, chunk: &mut ProtoChunk) {
        self.step_to_surface_with_vanilla(chunk, None, None);
    }

    fn step_to_carvers(&self, chunk: &mut ProtoChunk) {
        self.step_to_carvers_with_vanilla(chunk, None, None);
    }

    fn step_to_features(&self, cache: &mut Cache, block_registry: &dyn WorldPortalExt) {
        self.step_to_features_with_vanilla(cache, block_registry, None, None);
    }

    fn step_to_biomes_with_vanilla(
        &self,
        chunk: &mut ProtoChunk,
        vanilla: Option<&VanillaGenerator>,
        run_vanilla: Option<&dyn Fn(&mut ProtoChunk)>,
    ) {
        self.invoke_phase(WorldgenPhase::Biomes, chunk, vanilla, run_vanilla);
        chunk.stage = StagedChunkEnum::Biomes;
    }

    fn step_to_noise_with_vanilla(
        &self,
        chunk: &mut ProtoChunk,
        vanilla: Option<&VanillaGenerator>,
        run_vanilla: Option<&dyn Fn(&mut ProtoChunk)>,
    ) -> bool {
        if !self.invoke_phase(WorldgenPhase::Noise, chunk, vanilla, run_vanilla) {
            return false;
        }
        chunk.stage = StagedChunkEnum::Noise;
        true
    }

    fn step_to_surface_with_vanilla(
        &self,
        chunk: &mut ProtoChunk,
        vanilla: Option<&VanillaGenerator>,
        run_vanilla: Option<&dyn Fn(&mut ProtoChunk)>,
    ) {
        self.invoke_phase(WorldgenPhase::Surface, chunk, vanilla, run_vanilla);
        chunk.stage = StagedChunkEnum::Surface;
    }

    fn step_to_carvers_with_vanilla(
        &self,
        chunk: &mut ProtoChunk,
        vanilla: Option<&VanillaGenerator>,
        run_vanilla: Option<&dyn Fn(&mut ProtoChunk)>,
    ) {
        self.invoke_phase(WorldgenPhase::Carvers, chunk, vanilla, run_vanilla);
        chunk.prime_heightmaps();
        chunk.snapshot_wg_heightmaps();
        chunk.stage = StagedChunkEnum::Carvers;
    }

    fn step_to_features_with_vanilla(
        &self,
        cache: &mut Cache,
        block_registry: &dyn WorldPortalExt,
        vanilla: Option<&VanillaGenerator>,
        run_vanilla: Option<&VanillaFeatures<'_>>,
    ) {
        self.invoke_features(cache, block_registry, vanilla, run_vanilla);
        let mid = ((cache.size * cache.size) >> 1) as usize;
        cache.chunks[mid].get_proto_chunk_mut().stage = StagedChunkEnum::Features;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::BlockStateId;
    use pumpkin_data::structures::GenerationStep;
    use pumpkin_world::generation::generator::WorldGenerator;

    /// Noise places the state from the config at (0, 64, 0), surface writes a heightmap past
    /// the end of memory and carvers spins until it runs out of fuel.
    const GUEST: &str = r#"
        (module
          (import "pumpkin" "set_block_state_id" (func $set (param i32 i32 i32 i32)))
          (import "pumpkin" "get_heightmap_by_kind" (func $heightmap (param i32 i32) (result i32)))
          (memory (export "memory") 1)
          (global $heap (mut i32) (i32.const 1024))
          (global $state (mut i32) (i32.const 0))
          (func (export "wg_alloc") (param $size i32) (param $align i32) (result i32)
            (local $ptr i32)
            (local.set $ptr (global.get $heap))
            (global.set $heap (i32.add (global.get $heap) (local.get $size)))
            (local.get $ptr))
          (func (export "wg_init") (param $seed i64) (param $ptr i32) (param $len i32)
            (global.set $state (i32.load16_u (local.get $ptr))))
          (func (export "wg_generate_phase") (param $phase i32)
            (if (i32.eq (local.get $phase) (i32.const 1))
              (then (call $set (i32.const 0) (i32.const 64) (i32.const 0) (global.get $state))))
            (if (i32.eq (local.get $phase) (i32.const 2))
              (then (drop (call $heightmap (i32.const 0) (i32.const 65000)))))
            (if (i32.eq (local.get $phase) (i32.const 3))
              (then (loop $spin (br $spin)))))
          (func (export "wg_find_spawn_position") (result i32)
            (i32.store (i32.const 64) (i32.const 1))
            (i32.store (i32.const 68) (i32.const 2))
            (i32.store (i32.const 72) (i32.const 3))
            (i32.const 64))
          (func (export "wg_structure_surface") (param $x i32) (param $z i32) (result i64)
            (i64.extend_i32_s (i32.add (local.get $x) (local.get $z))))
          (func (export "wg_structure_biome") (param $x i32) (param $y i32) (param $z i32) (result i32)
            (select (i32.const -1) (i32.const 3) (i32.lt_s (local.get $y) (i32.const 0)))))
    "#;

    const TRAPPING_GUEST: &str = r#"
        (module
          (import "pumpkin" "set_block_state_id" (func $set (param i32 i32 i32 i32)))
          (import "pumpkin" "set_neighbor_block" (func $neighbor (param i32 i32 i32 i32)))
          (import "pumpkin" "run_vanilla" (func $vanilla (result i32)))
          (import "pumpkin" "set_block_entity_nbt"
            (func $nbt (param i32 i32 i32 i32 i32 i32 i32) (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 0) "\0a\01\00\05guest\01\00")
          (func (export "wg_generate_phase") (param $phase i32)
            (call $set (i32.const 0) (i32.const 64) (i32.const 0) (i32.const 0))
            (if (i32.eq (local.get $phase) (i32.const 3))
              (then (loop $spin (br $spin))))
            (if (i32.eq (local.get $phase) (i32.const 4))
              (then
                (call $neighbor (i32.const 16) (i32.const 64) (i32.const 0) (i32.const 0))
                (call $neighbor (i32.const 16) (i32.const 63) (i32.const 0) (i32.const 0))
                (drop (call $nbt (i32.const 1) (i32.const 64) (i32.const 0)
                  (i32.const 0) (i32.const 11) (i32.const 64) (i32.const 64)))))
            (drop (call $vanilla))
            (call $set (i32.const 1) (i32.const 64) (i32.const 0) (i32.const 0))
            unreachable))
    "#;

    /// Features runs vanilla with the step mask from the config.
    const FEATURE_STEPS_GUEST: &str = r#"
        (module
          (import "pumpkin" "run_vanilla_feature_steps" (func $steps (param i32) (result i32)))
          (memory (export "memory") 1)
          (global $mask (mut i32) (i32.const 0))
          (func (export "wg_alloc") (param $size i32) (param $align i32) (result i32)
            (i32.const 1024))
          (func (export "wg_init") (param $seed i64) (param $ptr i32) (param $len i32)
            (global.set $mask (i32.load (local.get $ptr))))
          (func (export "wg_generate_phase") (param $phase i32)
            (if (i32.eq (local.get $phase) (i32.const 4))
              (then (drop (call $steps (global.get $mask)))))))
    "#;

    /// Places `minecraft:ore_iron_middle` at (8, 64, 8) without its placement modifiers, then traps if
    /// the config says so.
    const PLACE_FEATURE_GUEST: &str = r#"
        (module
          (import "pumpkin" "place_feature"
            (func $place (param i32 i32 i32 i32 i32 i64 i32) (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 0) "minecraft:ore_iron_middle")
          (data (i32.const 32) "minecraft:void_start_platform")
          (global $trap (mut i32) (i32.const 0))
          (func (export "wg_alloc") (param $size i32) (param $align i32) (result i32)
            (i32.const 1024))
          (func (export "wg_init") (param $seed i64) (param $ptr i32) (param $len i32)
            (global.set $trap (i32.load8_u (local.get $ptr))))
          (func (export "wg_generate_phase") (param $phase i32)
            (if (i32.eq (local.get $phase) (i32.const 4))
              (then
                (if (i32.ne
                      (call $place (i32.const 0) (i32.const 25) (i32.const 8) (i32.const 64)
                        (i32.const 8) (i64.const 7) (i32.const 0))
                      (i32.const 1))
                  (then unreachable))
                ;; The void platform generator returns true even if all writes are above build height.
                (if (call $place (i32.const 32) (i32.const 29) (i32.const 8) (i32.const 319)
                      (i32.const 8) (i64.const 7) (i32.const 0))
                  (then unreachable))
                (if (global.get $trap) (then unreachable))))))
    "#;

    struct TestPortal;

    impl WorldPortalExt for TestPortal {
        fn can_place_at(
            &self,
            _block: &pumpkin_data::Block,
            _state: &pumpkin_data::BlockState,
            _block_accessor: &dyn pumpkin_world::world::BlockAccessor,
            _block_pos: &BlockPos,
        ) -> bool {
            true
        }

        fn mirror(
            &self,
            block: &pumpkin_data::Block,
            state_id: BlockStateId,
            mirror: Mirror,
        ) -> &'static pumpkin_data::BlockState {
            block.mirror(state_id, mirror)
        }

        fn rotate(
            &self,
            block: &pumpkin_data::Block,
            state_id: BlockStateId,
            rotation: Rotation,
        ) -> &'static pumpkin_data::BlockState {
            block.rotate(state_id, rotation)
        }

        fn spawn_mobs_for_chunk_generation(
            &self,
            _cache: &mut dyn GenerationCache,
            _biome: &'static pumpkin_data::chunk::Biome,
            _chunk_x: i32,
            _chunk_z: i32,
        ) {
        }
    }

    fn stone() -> u16 {
        pumpkin_data::Block::STONE.default_state.id.as_u16()
    }

    /// A 3x3 region of stone-filled chunks generated by `worker`.
    fn stone_region(worker: &Arc<SyncWasmWorldgen>) -> Cache {
        let mut cache = Cache::new(-1, -1, 3);
        let generator = WorldGenerator::Custom(worker.clone());
        for x in -1..=1 {
            for z in -1..=1 {
                let mut chunk = ProtoChunk::new(x, z, &generator);
                for bx in 0..16 {
                    for bz in 0..16 {
                        for y in 48..80 {
                            chunk.set_block_state(
                                x * 16 + bx,
                                y,
                                z * 16 + bz,
                                pumpkin_data::Block::STONE.default_state,
                            );
                        }
                    }
                }
                chunk.prime_heightmaps();
                chunk.snapshot_wg_heightmaps();
                cache.chunks.push(Chunk::Proto(Box::new(chunk)));
            }
        }
        cache
    }

    fn iron_ore_count(cache: &Cache) -> usize {
        let iron = pumpkin_data::Block::IRON_ORE.default_state.id;
        cache
            .chunks
            .iter()
            .map(|chunk| {
                let chunk = chunk.get_proto_chunk();
                let mut count = 0;
                for x in 0..16 {
                    for z in 0..16 {
                        for y in 48..80 {
                            let Some(local_y) = local_y(chunk, y) else {
                                continue;
                            };
                            count += usize::from(chunk.get_block_state_raw(x, local_y, z) == iron);
                        }
                    }
                }
                count
            })
            .sum()
    }

    fn worker() -> wasmtime::Result<Arc<SyncWasmWorldgen>> {
        let engine = Engine::new(&SyncWasmWorldgen::engine_config())?;
        Ok(Arc::new(SyncWasmWorldgen::with_engine(
            engine,
            GUEST.as_bytes(),
            Dimension::OVERWORLD,
            0,
            stone().to_le_bytes().to_vec(),
        )?))
    }

    fn chunk(worker: &Arc<SyncWasmWorldgen>) -> ProtoChunk {
        ProtoChunk::new(0, 0, &WorldGenerator::Custom(worker.clone()))
    }

    #[test]
    fn loot_updates_only_reuse_the_latest_matching_block_entity() -> wasmtime::Result<()> {
        let guest = r#"
            (module
              (import "pumpkin" "set_block_entity_loot_table"
                (func $loot (param i32 i32 i32 i32 i32 i64 i32 i32) (result i32)))
              (memory (export "memory") 1)
              (data (i32.const 0) "minecraft:empty")
              (func (export "wg_generate_phase") (param i32)
                (drop (call $loot (i32.const 0) (i32.const 64) (i32.const 0)
                  (i32.const 0) (i32.const 15) (i64.const 42) (i32.const 0) (i32.const 0)))))
        "#;
        let worker = Arc::new(SyncWasmWorldgen::with_engine(
            Engine::new(&SyncWasmWorldgen::engine_config())?,
            guest.as_bytes(),
            Dimension::OVERWORLD,
            0,
            Vec::new(),
        )?);
        let mut chunk = chunk(&worker);
        chunk.set_structure_chest_loot(
            Vector3::new(0, 64, 0),
            "minecraft:chests/shipwreck_supply",
            1,
        );
        chunk.pending_block_entities[0].put_string("CustomName", "Old".to_string());
        let chest = pumpkin_data::Block::CHEST.default_state;
        chunk.set_block_state(0, 64, 0, chest);
        let mut snapshot = WorldgenPhaseSnapshot::new(&chunk);
        snapshot.set_block_state(&mut chunk, 0, 64, 0, pumpkin_data::Block::AIR.default_state);
        snapshot.set_block_state(&mut chunk, 0, 64, 0, chest);
        assert!(worker.invoke_phase(WorldgenPhase::Noise, &mut chunk, None, None));
        assert_eq!(
            chunk
                .pending_block_entities
                .last()
                .and_then(|nbt| nbt.get_string("CustomName")),
            None
        );
        snapshot.restore(&mut chunk, None);

        for (block, id, name) in [
            (pumpkin_data::Block::CHEST, "minecraft:chest", Some("Old")),
            (pumpkin_data::Block::BARREL, "minecraft:barrel", None),
            (pumpkin_data::Block::CHEST, "minecraft:chest", None),
        ] {
            chunk.set_block_state(0, 64, 0, block.default_state);
            assert!(worker.invoke_phase(WorldgenPhase::Noise, &mut chunk, None, None));
            let latest = chunk
                .pending_block_entities
                .last()
                .ok_or_else(|| wasmtime::Error::msg("missing loot NBT"))?;
            assert_eq!(latest.get_string("id"), Some(id));
            assert_eq!(latest.get_string("CustomName"), name);
            assert_eq!(latest.get_string("LootTable"), Some("minecraft:empty"));
        }
        Ok(())
    }

    #[test]
    fn resolve_properties_against_the_requested_block() {
        assert_eq!(resolve_block_state("oak_log", "axis=typo"), None);
        assert_eq!(resolve_block_state("stone", "axis=x"), None);
        assert_eq!(resolve_block_state("oak_log", "axis=x,bad"), None);
        assert_ne!(
            resolve_block_state("oak_log", "axis=x"),
            resolve_block_state("oak_log", "")
        );
        assert!(resolve_block_state("oak_log", "axis=x").is_some());
    }

    #[test]
    fn idle_pool_reuses_one_instance() -> wasmtime::Result<()> {
        let worker = worker()?;
        let first = worker.checkout()?;
        let second = worker.checkout()?;
        worker.release(first);
        worker.release(second);
        worker.trim_idle_workers();
        assert_eq!(worker.pool.len(), 1);
        let _warm = worker.checkout()?;
        assert_eq!(worker.workers_created(), 2);
        Ok(())
    }

    #[test]
    fn runs_phases_and_queries() -> wasmtime::Result<()> {
        let worker = worker()?;
        let mut chunk = chunk(&worker);
        worker.step_to_noise(&mut chunk);
        let y = local_y(&chunk, 64).ok_or_else(|| wasmtime::Error::msg("y 64 outside chunk"))?;
        assert_eq!(chunk.get_block_state_raw(0, y, 0).as_u16(), stone());

        assert_eq!(worker.find_spawn_position(), Some(BlockPos::new(1, 2, 3)));
        assert_eq!(worker.structure_surface(2, 5), Ok(Some(7)));
        assert_eq!(worker.structure_biome(0, -1, 0), Ok(None));
        assert_eq!(
            worker
                .structure_biome(0, 1, 0)
                .ok()
                .flatten()
                .map(|biome| biome.id),
            Some(3)
        );
        assert!(!worker.disabled.load(Ordering::Relaxed));
        assert_eq!(worker.workers_created(), 1);
        Ok(())
    }

    #[test]
    fn initial_entity_uses_chunk_local_coordinates() -> wasmtime::Result<()> {
        let guest = br#"(module
            (import "pumpkin" "spawn_initial_entity"
              (func $spawn (param i32 i32 f64 f64 f64 i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "sheep")
            (func (export "wg_generate_phase") (param i32)
              (drop (call $spawn (i32.const 0) (i32.const 5) (f64.const 8.5) (f64.const 64)
                (f64.const 8) (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0)))))"#;
        let worker = Arc::new(SyncWasmWorldgen::with_engine(
            Engine::new(&SyncWasmWorldgen::engine_config())?,
            guest,
            Dimension::OVERWORLD,
            0,
            Vec::new(),
        )?);
        let mut chunk = ProtoChunk::new(2, -1, &WorldGenerator::Custom(worker.clone()));
        worker.step_to_noise(&mut chunk);
        let entities = chunk.take_pending_structure_entities();
        assert_eq!(entities.len(), 1);
        assert_eq!(
            entities[0].get_list("Pos"),
            Some(
                [
                    NbtTag::Double(40.5),
                    NbtTag::Double(64.0),
                    NbtTag::Double(-8.0)
                ]
                .as_slice()
            )
        );
        Ok(())
    }

    #[test]
    fn out_of_bounds_pointer_disables_worker() -> wasmtime::Result<()> {
        let worker = worker()?;
        let mut chunk = chunk(&worker);
        worker.step_to_surface(&mut chunk);
        assert!(worker.disabled.load(Ordering::Relaxed));
        assert_eq!(worker.structure_surface(2, 5), Err(StructureQueryFailed));
        Ok(())
    }

    #[test]
    fn fuel_exhaustion_fails_only_that_phase() -> wasmtime::Result<()> {
        let worker = worker()?;
        let mut chunk = chunk(&worker);
        worker.step_to_carvers(&mut chunk);
        assert!(!worker.disabled.load(Ordering::Relaxed));
        worker.step_to_noise(&mut chunk);
        let y = local_y(&chunk, 64).ok_or_else(|| wasmtime::Error::msg("y 64 outside chunk"))?;
        assert_eq!(chunk.get_block_state_raw(0, y, 0).as_u16(), stone());
        // The store that ran out of fuel isn't reused.
        assert_eq!(worker.workers_created(), 2);
        Ok(())
    }

    fn trapping_worker() -> wasmtime::Result<Arc<SyncWasmWorldgen>> {
        Ok(Arc::new(SyncWasmWorldgen::with_engine(
            Engine::new(&SyncWasmWorldgen::engine_config())?,
            TRAPPING_GUEST.as_bytes(),
            Dimension::OVERWORLD,
            0,
            Vec::new(),
        )?))
    }

    #[test]
    fn fuel_failure_discards_writes_before_vanilla_fallback() -> wasmtime::Result<()> {
        let worker = trapping_worker()?;
        let mut chunk = chunk(&worker);
        let stone = pumpkin_data::Block::STONE.default_state;
        chunk.set_block_state(0, 64, 0, stone);
        let y = local_y(&chunk, 64).ok_or_else(|| wasmtime::Error::msg("y 64 outside chunk"))?;
        let vanilla = |chunk: &mut ProtoChunk| {
            assert_eq!(chunk.get_block_state_raw(0, y, 0), stone.id);
            chunk.set_block_state(1, 64, 0, stone);
        };

        worker.step_to_carvers_with_vanilla(&mut chunk, None, Some(&vanilla));

        assert_eq!(chunk.get_block_state_raw(0, y, 0), stone.id);
        assert_eq!(chunk.get_block_state_raw(1, y, 0), stone.id);
        assert_eq!(chunk.stage, StagedChunkEnum::Carvers);
        assert!(!worker.disabled.load(Ordering::Relaxed));
        Ok(())
    }

    #[test]
    fn failed_noise_without_fallback_keeps_the_previous_stage() -> wasmtime::Result<()> {
        let worker = trapping_worker()?;
        let mut chunk = chunk(&worker);
        chunk.stage = StagedChunkEnum::StructureReferences;
        assert!(!worker.step_to_noise_with_vanilla(&mut chunk, None, None));
        assert_eq!(chunk.stage, StagedChunkEnum::StructureReferences);
        Ok(())
    }

    #[test]
    fn trap_replays_vanilla_noise_from_a_clean_chunk() -> wasmtime::Result<()> {
        let worker = trapping_worker()?;
        let mut chunk = chunk(&worker);
        let stone = pumpkin_data::Block::STONE.default_state;
        chunk.set_block_state(0, 64, 0, stone);
        let y = local_y(&chunk, 64).ok_or_else(|| wasmtime::Error::msg("y 64 outside chunk"))?;
        let initial_block_seen = std::cell::Cell::new(BlockStateId::AIR);
        let vanilla = |chunk: &mut ProtoChunk| {
            initial_block_seen.set(chunk.get_block_state_raw(0, y, 0));
            chunk.set_block_state(1, 64, 0, stone);
        };

        assert!(worker.step_to_noise_with_vanilla(&mut chunk, None, Some(&vanilla)));

        assert_eq!(initial_block_seen.get(), stone.id);
        assert_eq!(chunk.get_block_state_raw(0, y, 0), stone.id);
        assert_eq!(chunk.get_block_state_raw(1, y, 0), stone.id);
        assert_eq!(chunk.stage, StagedChunkEnum::Noise);
        Ok(())
    }

    /// The steps vanilla decoration ran with when the guest asked for `mask`.
    fn vanilla_feature_steps(mask: u32) -> wasmtime::Result<Vec<FeatureSteps>> {
        let worker = Arc::new(SyncWasmWorldgen::with_engine(
            Engine::new(&SyncWasmWorldgen::engine_config())?,
            FEATURE_STEPS_GUEST.as_bytes(),
            Dimension::OVERWORLD,
            0,
            mask.to_le_bytes().to_vec(),
        )?);
        let mut cache = Cache::new(-1, -1, 3);
        let generator = WorldGenerator::Custom(worker.clone());
        for x in -1..=1 {
            for z in -1..=1 {
                cache
                    .chunks
                    .push(Chunk::Proto(Box::new(ProtoChunk::new(x, z, &generator))));
            }
        }
        let runs = std::cell::RefCell::new(Vec::new());
        let vanilla = |_: &mut Cache, steps: FeatureSteps| runs.borrow_mut().push(steps);
        worker.invoke_features(&mut cache, &TestPortal, None, Some(&vanilla));
        Ok(runs.into_inner())
    }

    #[test]
    fn placed_feature_is_undone_when_the_phase_traps() -> wasmtime::Result<()> {
        let placed = |trap: u8| -> wasmtime::Result<usize> {
            let worker = Arc::new(SyncWasmWorldgen::with_engine(
                Engine::new(&SyncWasmWorldgen::engine_config())?,
                PLACE_FEATURE_GUEST.as_bytes(),
                Dimension::OVERWORLD,
                0,
                vec![trap],
            )?);
            let mut cache = stone_region(&worker);
            worker.invoke_features(&mut cache, &TestPortal, None, None);
            Ok(iron_ore_count(&cache))
        };
        assert!(placed(0)? > 0);
        assert_eq!(placed(1)?, 0);
        Ok(())
    }

    #[test]
    fn feature_step_mask_reaches_vanilla() -> wasmtime::Result<()> {
        for mask in [1 << GenerationStep::UndergroundOres.ordinal(), 0] {
            let steps = FeatureSteps::from_bits(mask)
                .ok_or_else(|| wasmtime::Error::msg("invalid test mask"))?;
            assert_eq!(vanilla_feature_steps(mask)?, [steps]);
        }
        // An unknown step traps, and the failed phase falls back to all of vanilla.
        assert_eq!(
            vanilla_feature_steps(1 << FeatureSteps::COUNT)?,
            [FeatureSteps::ALL]
        );
        Ok(())
    }

    #[test]
    fn features_trap_keeps_vanilla_writes_and_restores_guest_edits_in_neighbors()
    -> wasmtime::Result<()> {
        let worker = trapping_worker()?;
        let mut cache = Cache::new(-1, -1, 3);
        let generator = WorldGenerator::Custom(worker.clone());
        for x in -1..=1 {
            for z in -1..=1 {
                cache
                    .chunks
                    .push(Chunk::Proto(Box::new(ProtoChunk::new(x, z, &generator))));
            }
        }
        let y = local_y(cache.chunks[4].get_proto_chunk(), 64)
            .ok_or_else(|| wasmtime::Error::msg("y 64 outside chunk"))?;
        let stone = pumpkin_data::Block::STONE.default_state;
        cache.chunks[4]
            .get_proto_chunk_mut()
            .set_block_state(0, 64, 0, stone);
        let neighbor = cache.chunks[7].get_proto_chunk_mut();
        neighbor.set_block_state(16, 64, 0, stone);
        neighbor.set_block_state(16, 63, 0, stone);
        let calls = std::cell::Cell::new(0);
        let vanilla = |cache: &mut Cache, _: FeatureSteps| {
            calls.set(calls.get() + 1);
            cache.chunks[4]
                .get_proto_chunk_mut()
                .set_structure_chest_loot(
                    Vector3::new(1, 64, 0),
                    "minecraft:chests/shipwreck_supply",
                    123,
                );
            cache.chunks[4]
                .get_proto_chunk_mut()
                .set_block_state(1, 64, 0, stone);
            cache.chunks[7].get_proto_chunk_mut().set_block_state(
                16,
                63,
                0,
                pumpkin_data::Block::AIR.default_state,
            );
        };

        worker.invoke_features(&mut cache, &TestPortal, None, Some(&vanilla));

        let center = cache.chunks[4].get_proto_chunk();
        let neighbor = cache.chunks[7].get_proto_chunk();
        assert_eq!(calls.get(), 1);
        assert_eq!(center.pending_block_entities.len(), 1);
        let chest = &center.pending_block_entities[0];
        assert_eq!(
            chest.get_string("LootTable"),
            Some("minecraft:chests/shipwreck_supply")
        );
        assert!(!chest.child_tags.contains_key("guest"));
        assert_eq!(center.get_block_state_raw(0, y, 0), stone.id);
        assert_eq!(center.get_block_state_raw(1, y, 0), stone.id);
        assert_eq!(neighbor.get_block_state_raw(0, y, 0), stone.id);
        assert_eq!(neighbor.get_block_state_raw(0, y - 1, 0), BlockStateId::AIR);
        Ok(())
    }

    #[test]
    fn growth_failure_keeps_committed_memory_charged() -> wasmtime::Result<()> {
        let mut budget = MemoryBudget::default();
        let half = WORKER_MEMORY_LIMIT_BYTES / 2;
        assert!(budget.memory_growing(0, half, None)?);
        budget.memory_grow_failed(wasmtime::Error::msg("memory growth failed"))?;
        assert!(!budget.memory_growing(0, WORKER_MEMORY_LIMIT_BYTES, None)?);
        assert!(budget.memory_growing(0, half, None)?);
        Ok(())
    }

    #[test]
    fn spawn_export_works_without_allocator() -> wasmtime::Result<()> {
        let engine = Engine::new(&SyncWasmWorldgen::engine_config())?;
        let worker = r#"
            (module
              (memory (export "memory") 1)
              (func (export "wg_generate_phase") (param i32))
              (func (export "wg_find_spawn_position") (result i32)
                (i32.store (i32.const 16) (i32.const 10))
                (i32.store (i32.const 20) (i32.const 64))
                (i32.store (i32.const 24) (i32.const -5))
                (i32.const 16)))
        "#;
        let worldgen = SyncWasmWorldgen::with_engine(
            engine,
            worker.as_bytes(),
            Dimension::OVERWORLD,
            0,
            Vec::new(),
        )?;
        assert_eq!(
            worldgen.find_spawn_position(),
            Some(BlockPos::new(10, 64, -5))
        );
        Ok(())
    }
}
