use std::io::Cursor;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crossbeam::queue::SegQueue;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::tag::Taggable;
use pumpkin_data::{Mirror, Rotation};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::ProtoChunk;
use pumpkin_world::chunk_system::generation_cache::Cache;
use pumpkin_world::chunk_system::{Chunk, StagedChunkEnum};
use pumpkin_world::generation::generator::{CustomChunkGenerator, VanillaGenerator};
use pumpkin_world::generation::positions::chunk_pos;
use pumpkin_world::generation::structure::template::{BlockStateResolver, StructureTemplate};
use pumpkin_world::world::WorldPortalExt;
use wasmtime::component::{Component, HasSelf, Linker, Resource, ResourceTable};
use wasmtime::{CacheConfig, Config, Engine, Store, StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

wasmtime::component::bindgen!({
    path: "../pumpkin-plugin-wit/v0.2",
    world: "worldgen-worker",
    with: {
        "pumpkin:plugin/worldgen-chunk.worldgen-chunk-buffer": HostWorldgenChunkBuffer,
    },
});

use pumpkin::plugin::worldgen_chunk::{
    BlockMirror, BlockRotation, HeightmapKind, Host, HostWorldgenChunkBuffer as WitChunkBuffer,
};

/// Per-worker Wasm linear memory limit (64 MiB).
const WORKER_MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;

/// Per-invocation Wasm fuel budget to prevent runaway loops from stalling chunk threads.
const WORKER_PHASE_FUEL_BUDGET: u64 = 500_000_000;

/// Borrowed target valid strictly for the duration of a single synchronous `generate-phase` call.
enum ChunkTarget {
    Single(NonNull<ProtoChunk>),
    Region(NonNull<Cache>),
}

/// Borrowed vanilla phase callback valid strictly for the duration of a single synchronous
/// `generate-phase` call. Holds a type-erased pointer to a stack-resident `&dyn Fn` that captures
/// only shared references to vanilla generator state; the mutable chunk/cache reference is passed
/// in at invocation time from `ChunkTarget`.
enum VanillaRunner {
    Single {
        data: *const (),
        call: unsafe fn(*const (), &mut ProtoChunk),
    },
    Region {
        data: *const (),
        call: unsafe fn(*const (), &mut Cache),
    },
}

unsafe fn invoke_single_runner(data: *const (), chunk: &mut ProtoChunk) {
    // SAFETY: `data` points to a stack-resident `&dyn Fn(&mut ProtoChunk)` in `invoke_phase`
    // that outlives the synchronous `generate-phase` call.
    let runner = unsafe { *data.cast::<&dyn Fn(&mut ProtoChunk)>() };
    runner(chunk);
}

unsafe fn invoke_region_runner(data: *const (), cache: &mut Cache) {
    // SAFETY: `data` points to a stack-resident `&dyn Fn(&mut Cache)` in `invoke_features`
    // that outlives the synchronous `generate-phase` call.
    let runner = unsafe { *data.cast::<&dyn Fn(&mut Cache)>() };
    runner(cache);
}

/// Borrowed read-only pointer to the world's `VanillaGenerator`, valid strictly for the duration
/// of a single synchronous `generate-phase` call.
struct VanillaSamplerPtr(*const VanillaGenerator);

// SAFETY: `ChunkTarget` is only constructed on the Rayon thread executing `invoke_phase` /
// `invoke_features`, accessed exclusively inside that synchronous call, and removed from the
// store's `ResourceTable` by `ScopedChunkGuard` before the borrowed reference expires.
unsafe impl Send for ChunkTarget {}

// SAFETY: `VanillaRunner` shares the same thread-confined synchronous lifetime as `ChunkTarget`.
unsafe impl Send for VanillaRunner {}

// SAFETY: `VanillaSamplerPtr` points to a `Sync` `VanillaGenerator` for the duration of the
// synchronous call and is removed by `ScopedChunkGuard` before the borrow expires.
unsafe impl Send for VanillaSamplerPtr {}

pub struct HostWorldgenChunkBuffer {
    x: i32,
    z: i32,
    min_y: i32,
    height: u32,
    dimension: String,
    target: ChunkTarget,
    vanilla_sampler: Option<VanillaSamplerPtr>,
    vanilla_runner: Option<VanillaRunner>,
}

impl HostWorldgenChunkBuffer {
    fn center_chunk(&self) -> &ProtoChunk {
        match self.target {
            ChunkTarget::Single(ptr) => {
                // SAFETY: `ptr` is valid for the duration of the scoped synchronous host call.
                unsafe { ptr.as_ref() }
            }
            ChunkTarget::Region(ptr) => {
                // SAFETY: `ptr` is valid for the duration of the scoped synchronous host call.
                let cache = unsafe { ptr.as_ref() };
                let mid = ((cache.size * cache.size) >> 1) as usize;
                cache.chunks[mid].get_proto_chunk()
            }
        }
    }

    #[allow(clippy::needless_pass_by_ref_mut)]
    fn center_chunk_mut(&mut self) -> &mut ProtoChunk {
        match &mut self.target {
            ChunkTarget::Single(ptr) => {
                // SAFETY: `&mut self` guarantees exclusive access to the scoped `ProtoChunk`.
                unsafe { ptr.as_mut() }
            }
            ChunkTarget::Region(ptr) => {
                // SAFETY: `&mut self` guarantees exclusive access to the scoped `Cache`.
                let cache = unsafe { ptr.as_mut() };
                let mid = ((cache.size * cache.size) >> 1) as usize;
                cache.chunks[mid].get_proto_chunk_mut()
            }
        }
    }

    fn neighbor_chunk(&self, offset_cx: i32, offset_cz: i32) -> Option<&ProtoChunk> {
        match self.target {
            ChunkTarget::Single(ptr) => {
                // SAFETY: `ptr` is valid for the duration of the scoped synchronous host call.
                (offset_cx == 0 && offset_cz == 0).then_some(unsafe { ptr.as_ref() })
            }
            ChunkTarget::Region(ptr) => {
                // SAFETY: `ptr` is valid for the duration of the scoped synchronous host call.
                let cache = unsafe { ptr.as_ref() };
                let half = cache.size / 2;
                let tx = half + offset_cx;
                let tz = half + offset_cz;
                if tx < 0 || tx >= cache.size || tz < 0 || tz >= cache.size {
                    return None;
                }
                let idx = (tx * cache.size + tz) as usize;
                match cache.chunks.get(idx)? {
                    Chunk::Proto(proto) => Some(proto),
                    Chunk::Level(_) => None,
                }
            }
        }
    }

    #[allow(clippy::needless_pass_by_ref_mut)]
    fn neighbor_chunk_mut(&mut self, offset_cx: i32, offset_cz: i32) -> Option<&mut ProtoChunk> {
        match &mut self.target {
            ChunkTarget::Single(ptr) => {
                // SAFETY: `&mut self` guarantees exclusive access to the scoped `ProtoChunk`.
                (offset_cx == 0 && offset_cz == 0).then_some(unsafe { ptr.as_mut() })
            }
            ChunkTarget::Region(ptr) => {
                // SAFETY: `&mut self` guarantees exclusive access to the scoped `Cache`.
                let cache = unsafe { ptr.as_mut() };
                let half = cache.size / 2;
                let tx = half + offset_cx;
                let tz = half + offset_cz;
                if tx < 0 || tx >= cache.size || tz < 0 || tz >= cache.size {
                    return None;
                }
                let idx = (tx * cache.size + tz) as usize;
                match cache.chunks.get_mut(idx)? {
                    Chunk::Proto(proto) => Some(proto),
                    Chunk::Level(_) => None,
                }
            }
        }
    }
}

struct WorkerState {
    wasi: WasiCtx,
    table: ResourceTable,
    limits: StoreLimits,
}

impl WasiView for WorkerState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl pumpkin::plugin::biomes::Host for WorkerState {}

impl pumpkin::plugin::logging::Host for WorkerState {
    fn log(&mut self, level: pumpkin::plugin::logging::Level, message: String) {
        match level {
            pumpkin::plugin::logging::Level::Trace => {
                tracing::trace!("[worldgen-worker] {message}");
            }
            pumpkin::plugin::logging::Level::Debug => {
                tracing::debug!("[worldgen-worker] {message}");
            }
            pumpkin::plugin::logging::Level::Info => {
                tracing::info!("[worldgen-worker] {message}");
            }
            pumpkin::plugin::logging::Level::Warn => {
                tracing::warn!("[worldgen-worker] {message}");
            }
            pumpkin::plugin::logging::Level::Error => {
                tracing::error!("[worldgen-worker] {message}");
            }
        }
    }

    fn log_tracing(&mut self, event: Vec<u8>) {
        pumpkin_wasm_host_common::logging::log_tracing(&event);
    }
}

#[inline]
fn block_state_from_u16(state_id: u16) -> &'static pumpkin_data::BlockState {
    pumpkin_data::BlockState::from_id(
        pumpkin_data::BlockStateId::new(state_id).unwrap_or(pumpkin_data::BlockStateId::AIR),
    )
}

fn rotate_cardinal(dir: &str, rotation: BlockRotation) -> &str {
    match rotation {
        BlockRotation::None => dir,
        BlockRotation::Clockwise90 => match dir {
            "north" => "east",
            "east" => "south",
            "south" => "west",
            "west" => "north",
            other => other,
        },
        BlockRotation::Clockwise180 => match dir {
            "north" => "south",
            "south" => "north",
            "east" => "west",
            "west" => "east",
            other => other,
        },
        BlockRotation::Counterclockwise90 => match dir {
            "north" => "west",
            "west" => "south",
            "south" => "east",
            "east" => "north",
            other => other,
        },
    }
}

fn mirror_cardinal(dir: &str, mirror: BlockMirror) -> &str {
    match mirror {
        BlockMirror::None => dir,
        BlockMirror::LeftRight => match dir {
            "north" => "south",
            "south" => "north",
            other => other,
        },
        BlockMirror::FrontBack => match dir {
            "east" => "west",
            "west" => "east",
            other => other,
        },
    }
}

fn transform_block_state_props(state_id: u16, transform: impl Fn(&str, &str) -> String) -> u16 {
    let Some(id) = pumpkin_data::BlockStateId::new(state_id) else {
        return state_id;
    };
    let block = pumpkin_data::Block::from_state_id(id);
    let Some(props) = block.properties(id) else {
        return state_id;
    };
    let pairs: Vec<(String, String)> = props
        .to_props()
        .into_iter()
        .map(|prop| {
            let k = prop.key_str().to_string();
            let new_v = transform(&k, prop.value_str());
            (k, new_v)
        })
        .collect();
    let parsed: Vec<pumpkin_data::Property> = pairs
        .iter()
        .filter_map(|(k, v)| pumpkin_data::Property::from_str_pair(k, v))
        .collect();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        block.from_properties(&parsed).to_state_id(block).as_u16()
    }))
    .unwrap_or(state_id)
}

fn matches_heightmap(state_id: u16, kind: HeightmapKind) -> bool {
    if state_id == 0 {
        return false;
    }
    let state = block_state_from_u16(state_id);
    if state.is_air() {
        return false;
    }
    match kind {
        HeightmapKind::WorldSurface => true,
        HeightmapKind::OceanFloor => state.is_solid() && !state.is_liquid(),
        HeightmapKind::MotionBlocking => state.is_solid() || state.is_liquid(),
        HeightmapKind::MotionBlockingNoLeaves => {
            if !(state.is_solid() || state.is_liquid()) {
                return false;
            }
            let block = pumpkin_data::Block::from_state_id(state.id);
            !block.is_tagged_with("minecraft:leaves").unwrap_or(false)
        }
    }
}

impl Host for WorkerState {
    fn get_default_block_state(&mut self, name: String) -> Option<u16> {
        let stripped = name.strip_prefix("minecraft:").unwrap_or(&name);
        pumpkin_data::Block::from_name(stripped).map(|b| b.default_state.id.as_u16())
    }

    fn resolve_block_state(
        &mut self,
        name: String,
        properties: Vec<(String, String)>,
    ) -> Option<u16> {
        let stripped = name.strip_prefix("minecraft:").unwrap_or(&name);
        let block = pumpkin_data::Block::from_name(stripped)?;
        if properties.is_empty() {
            return Some(block.default_state.id.as_u16());
        }
        let props: Vec<pumpkin_data::Property> = properties
            .iter()
            .filter_map(|(k, v)| pumpkin_data::Property::from_str_pair(k, v))
            .collect();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            block.from_properties(&props).to_state_id(block).as_u16()
        }))
        .ok()
    }

    fn is_block_in_tag(&mut self, state_id: u16, tag: String) -> bool {
        let Some(id) = pumpkin_data::BlockStateId::new(state_id) else {
            return false;
        };
        let clean_tag = tag.strip_prefix('#').unwrap_or(&tag);
        let block = pumpkin_data::Block::from_state_id(id);
        block.is_tagged_with(clean_tag).unwrap_or(false)
    }

    fn rotate_block_state(&mut self, state_id: u16, rotation: BlockRotation) -> u16 {
        if matches!(rotation, BlockRotation::None) {
            return state_id;
        }
        transform_block_state_props(state_id, |k, v| match k {
            "facing" => rotate_cardinal(v, rotation).to_string(),
            "axis" => match (v, rotation) {
                ("x", BlockRotation::Clockwise90 | BlockRotation::Counterclockwise90) => {
                    "z".to_string()
                }
                ("z", BlockRotation::Clockwise90 | BlockRotation::Counterclockwise90) => {
                    "x".to_string()
                }
                _ => v.to_string(),
            },
            "rotation" => v.parse::<u8>().map_or_else(
                |_| v.to_string(),
                |r| {
                    let delta = match rotation {
                        BlockRotation::None => 0,
                        BlockRotation::Clockwise90 => 4,
                        BlockRotation::Clockwise180 => 8,
                        BlockRotation::Counterclockwise90 => 12,
                    };
                    ((r + delta) % 16).to_string()
                },
            ),
            _ => v.to_string(),
        })
    }

    fn mirror_block_state(&mut self, state_id: u16, mirror: BlockMirror) -> u16 {
        if matches!(mirror, BlockMirror::None) {
            return state_id;
        }
        transform_block_state_props(state_id, |k, v| match k {
            "facing" => mirror_cardinal(v, mirror).to_string(),
            "rotation" => v.parse::<u8>().map_or_else(
                |_| v.to_string(),
                |r| {
                    let mirrored = match mirror {
                        BlockMirror::None => r,
                        BlockMirror::LeftRight => (8u8.wrapping_sub(r)) & 15,
                        BlockMirror::FrontBack => (16u8.wrapping_sub(r)) & 15,
                    };
                    mirrored.to_string()
                },
            ),
            _ => v.to_string(),
        })
    }
}

impl WitChunkBuffer for WorkerState {
    fn get_x(&mut self, this: Resource<HostWorldgenChunkBuffer>) -> i32 {
        self.table.get(&this).map_or(0, |buf| buf.x)
    }

    fn get_z(&mut self, this: Resource<HostWorldgenChunkBuffer>) -> i32 {
        self.table.get(&this).map_or(0, |buf| buf.z)
    }

    fn get_min_y(&mut self, this: Resource<HostWorldgenChunkBuffer>) -> i32 {
        self.table.get(&this).map_or(0, |buf| buf.min_y)
    }

    fn get_height(&mut self, this: Resource<HostWorldgenChunkBuffer>) -> u32 {
        self.table.get(&this).map_or(0, |buf| buf.height)
    }

    fn get_sea_level(&mut self, this: Resource<HostWorldgenChunkBuffer>) -> i32 {
        self.table
            .get(&this)
            .map_or(63, |buf| buf.center_chunk().get_sea_level())
    }

    fn get_dimension(&mut self, this: Resource<HostWorldgenChunkBuffer>) -> String {
        self.table
            .get(&this)
            .map_or_else(|_| String::new(), |buf| buf.dimension.clone())
    }

    fn run_vanilla(&mut self, this: Resource<HostWorldgenChunkBuffer>) -> bool {
        let Ok(buf) = self.table.get_mut(&this) else {
            return false;
        };
        let Some(runner) = buf.vanilla_runner.take() else {
            return false;
        };
        match (&mut buf.target, runner) {
            (ChunkTarget::Single(ptr), VanillaRunner::Single { data, call }) => {
                // SAFETY: `buf` is exclusively borrowed and `data` points to a live stack callback
                // holding only shared vanilla generator references.
                let proto = unsafe { ptr.as_mut() };
                // SAFETY: `call` and `data` were paired in `invoke_phase` for this synchronous call.
                unsafe { call(data, proto) };
                true
            }
            (ChunkTarget::Region(ptr), VanillaRunner::Region { data, call }) => {
                // SAFETY: `buf` is exclusively borrowed and `data` points to a live stack callback
                // holding only shared vanilla generator references.
                let cache = unsafe { ptr.as_mut() };
                // SAFETY: `call` and `data` were paired in `invoke_features` for this synchronous call.
                unsafe { call(data, cache) };
                true
            }
            _ => false,
        }
    }

    fn sample_vanilla_biome_id(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<u8> {
        let buf = self.table.get(&this).ok()?;
        let ptr = buf.vanilla_sampler.as_ref()?.0;
        // SAFETY: `ptr` points to the world's `VanillaGenerator` for the duration of this call.
        let vanilla = unsafe { &*ptr };
        Some(vanilla.sample_biome_id(x, y, z))
    }

    fn sample_vanilla_biome(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<pumpkin::plugin::biomes::Biome> {
        let id = self.sample_vanilla_biome_id(this, x, y, z)?;
        let biome = pumpkin_data::biome::Biome::from_id(id)?;
        let index = pumpkin_data::biome::Biome::ALL
            .binary_search_by_key(&biome.registry_id, |b| b.registry_id)
            .ok()?;
        // SAFETY: The WIT `biome` enum is generated in alphabetical order matching `Biome::ALL`.
        Some(unsafe { std::mem::transmute::<u8, pumpkin::plugin::biomes::Biome>(index as u8) })
    }

    fn sample_vanilla_height(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: i32,
        z: i32,
    ) -> Option<i32> {
        let buf = self.table.get(&this).ok()?;
        let ptr = buf.vanilla_sampler.as_ref()?.0;
        // SAFETY: `ptr` points to the world's `VanillaGenerator` for the duration of this call.
        let vanilla = unsafe { &*ptr };
        Some(vanilla.sample_surface_height(x, z))
    }

    fn set_block_state_id(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: u8,
        y: i32,
        z: u8,
        state_id: u16,
    ) {
        if x >= 16 || z >= 16 {
            return;
        }
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let world_x = chunk_pos::start_block_x(buf.x) + i32::from(x);
        let world_z = chunk_pos::start_block_z(buf.z) + i32::from(z);
        buf.center_chunk_mut()
            .set_block_state(world_x, y, world_z, block_state_from_u16(state_id));
    }

    fn get_block_state_id(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: u8,
        y: i32,
        z: u8,
    ) -> u16 {
        if x >= 16 || z >= 16 {
            return 0;
        }
        let Ok(buf) = self.table.get(&this) else {
            return 0;
        };
        let proto = buf.center_chunk();
        let local_y = y - i32::from(proto.bottom_y());
        if local_y >= 0 && local_y < i32::from(proto.height()) {
            proto
                .get_block_state_raw(i32::from(x), local_y, i32::from(z))
                .as_u16()
        } else {
            0
        }
    }

    fn is_air(&mut self, this: Resource<HostWorldgenChunkBuffer>, x: u8, y: i32, z: u8) -> bool {
        let state_id = self.get_block_state_id(this, x, y, z);
        block_state_from_u16(state_id).is_air()
    }

    fn is_solid(&mut self, this: Resource<HostWorldgenChunkBuffer>, x: u8, y: i32, z: u8) -> bool {
        let state_id = self.get_block_state_id(this, x, y, z);
        block_state_from_u16(state_id).is_solid()
    }

    fn is_liquid(&mut self, this: Resource<HostWorldgenChunkBuffer>, x: u8, y: i32, z: u8) -> bool {
        let state_id = self.get_block_state_id(this, x, y, z);
        block_state_from_u16(state_id).is_liquid()
    }

    fn replace_block(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: u8,
        y: i32,
        z: u8,
        expected_state: u16,
        new_state: u16,
    ) -> bool {
        if x >= 16 || z >= 16 {
            return false;
        }
        let Ok(buf) = self.table.get_mut(&this) else {
            return false;
        };
        let proto = buf.center_chunk();
        let local_y = y - i32::from(proto.bottom_y());
        if local_y < 0 || local_y >= i32::from(proto.height()) {
            return false;
        }
        let current = proto
            .get_block_state_raw(i32::from(x), local_y, i32::from(z))
            .as_u16();
        if current != expected_state {
            return false;
        }
        let world_x = chunk_pos::start_block_x(buf.x) + i32::from(x);
        let world_z = chunk_pos::start_block_z(buf.z) + i32::from(z);
        buf.center_chunk_mut().set_block_state(
            world_x,
            y,
            world_z,
            block_state_from_u16(new_state),
        );
        true
    }

    fn get_top_y(&mut self, this: Resource<HostWorldgenChunkBuffer>, x: u8, z: u8) -> i32 {
        self.get_top_y_by_kind(this, x, z, HeightmapKind::WorldSurface)
    }

    fn get_top_y_by_kind(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: u8,
        z: u8,
        kind: HeightmapKind,
    ) -> i32 {
        let Ok(buf) = self.table.get(&this) else {
            return 0;
        };
        if x >= 16 || z >= 16 {
            return buf.min_y - 1;
        }
        let proto = buf.center_chunk();
        let bottom_y = i32::from(proto.bottom_y());
        let height = i32::from(proto.height());
        for local_y in (0..height).rev() {
            let state_id = proto
                .get_block_state_raw(i32::from(x), local_y, i32::from(z))
                .as_u16();
            if matches_heightmap(state_id, kind) {
                return bottom_y + local_y;
            }
        }
        bottom_y - 1
    }

    fn get_heightmap(&mut self, this: Resource<HostWorldgenChunkBuffer>) -> Vec<i32> {
        self.get_heightmap_by_kind(this, HeightmapKind::WorldSurface)
    }

    fn get_heightmap_by_kind(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        kind: HeightmapKind,
    ) -> Vec<i32> {
        let Ok(buf) = self.table.get(&this) else {
            return Vec::new();
        };
        let proto = buf.center_chunk();
        let bottom_y = i32::from(proto.bottom_y());
        let height = i32::from(proto.height());
        let mut out = vec![bottom_y - 1; 256];
        for x in 0..16 {
            for z in 0..16 {
                for local_y in (0..height).rev() {
                    let state_id = proto.get_block_state_raw(x, local_y, z).as_u16();
                    if matches_heightmap(state_id, kind) {
                        out[(x as usize) * 16 + (z as usize)] = bottom_y + local_y;
                        break;
                    }
                }
            }
        }
        out
    }

    fn get_column_blocks(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: u8,
        z: u8,
        min_y: i32,
        max_y: i32,
    ) -> Vec<u16> {
        if x >= 16 || z >= 16 || max_y < min_y {
            return Vec::new();
        }
        let Ok(buf) = self.table.get(&this) else {
            return Vec::new();
        };
        let proto = buf.center_chunk();
        let bottom_y = i32::from(proto.bottom_y());
        let height = i32::from(proto.height());
        let count = (max_y - min_y + 1) as usize;
        let mut out = Vec::with_capacity(count);
        for y in min_y..=max_y {
            let local_y = y - bottom_y;
            if local_y >= 0 && local_y < height {
                out.push(
                    proto
                        .get_block_state_raw(i32::from(x), local_y, i32::from(z))
                        .as_u16(),
                );
            } else {
                out.push(0);
            }
        }
        out
    }

    fn set_column_blocks(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: u8,
        z: u8,
        min_y: i32,
        states: Vec<u16>,
    ) {
        if x >= 16 || z >= 16 {
            return;
        }
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let world_x = chunk_pos::start_block_x(buf.x) + i32::from(x);
        let world_z = chunk_pos::start_block_z(buf.z) + i32::from(z);
        let proto = buf.center_chunk_mut();
        for (i, state_id) in states.into_iter().enumerate() {
            proto.set_block_state(
                world_x,
                min_y + i as i32,
                world_z,
                block_state_from_u16(state_id),
            );
        }
    }

    fn set_blocks_batch(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        blocks: Vec<(u8, i32, u8, u16)>,
    ) {
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let start_x = chunk_pos::start_block_x(buf.x);
        let start_z = chunk_pos::start_block_z(buf.z);
        let proto = buf.center_chunk_mut();
        for (x, y, z, state_id) in blocks {
            if x < 16 && z < 16 {
                proto.set_block_state(
                    start_x + i32::from(x),
                    y,
                    start_z + i32::from(z),
                    block_state_from_u16(state_id),
                );
            }
        }
    }

    fn get_section_blocks(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        section_y: i32,
    ) -> Vec<u16> {
        let Ok(buf) = self.table.get(&this) else {
            return Vec::new();
        };
        let proto = buf.center_chunk();
        let bottom_y = i32::from(proto.bottom_y());
        let height = i32::from(proto.height());
        let base_local_y = section_y * 16 - bottom_y;
        let mut out = vec![0u16; 4096];
        if base_local_y < 0 || base_local_y + 16 > height {
            return out;
        }
        for dy in 0..16 {
            let ly = base_local_y + dy;
            let y_off = (dy as usize) * 256;
            for z in 0..16 {
                let z_off = y_off + (z as usize) * 16;
                for x in 0..16 {
                    out[z_off + (x as usize)] = proto.get_block_state_raw(x, ly, z).as_u16();
                }
            }
        }
        out
    }

    fn set_section_blocks(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        section_y: i32,
        states: Vec<u16>,
    ) {
        if states.len() != 4096 {
            return;
        }
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let start_x = chunk_pos::start_block_x(buf.x);
        let start_z = chunk_pos::start_block_z(buf.z);
        let base_y = section_y * 16;
        let proto = buf.center_chunk_mut();
        for dy in 0..16 {
            let y = base_y + dy;
            let y_off = (dy as usize) * 256;
            for z in 0..16 {
                let z_off = y_off + (z as usize) * 16;
                for x in 0..16 {
                    let state_id = states[z_off + (x as usize)];
                    proto.set_block_state(
                        start_x + x,
                        y,
                        start_z + z,
                        block_state_from_u16(state_id),
                    );
                }
            }
        }
    }

    fn fill_layer(&mut self, this: Resource<HostWorldgenChunkBuffer>, y: i32, state_id: u16) {
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let start_x = chunk_pos::start_block_x(buf.x);
        let start_z = chunk_pos::start_block_z(buf.z);
        let block_state = block_state_from_u16(state_id);
        let proto = buf.center_chunk_mut();
        for x in 0..16 {
            for z in 0..16 {
                proto.set_block_state(start_x + x, y, start_z + z, block_state);
            }
        }
    }

    fn fill_range(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: u8,
        min_y: i32,
        max_y: i32,
        z: u8,
        state_id: u16,
    ) {
        if x >= 16 || z >= 16 {
            return;
        }
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let world_x = chunk_pos::start_block_x(buf.x) + i32::from(x);
        let world_z = chunk_pos::start_block_z(buf.z) + i32::from(z);
        let block_state = block_state_from_u16(state_id);
        let proto = buf.center_chunk_mut();
        for y in min_y..=max_y {
            proto.set_block_state(world_x, y, world_z, block_state);
        }
    }

    fn fill_cuboid(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        min_x: u8,
        min_y: i32,
        min_z: u8,
        max_x: u8,
        max_y: i32,
        max_z: u8,
        state_id: u16,
    ) {
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let start_x = chunk_pos::start_block_x(buf.x);
        let start_z = chunk_pos::start_block_z(buf.z);
        let block_state = block_state_from_u16(state_id);
        let max_x = max_x.min(15);
        let max_z = max_z.min(15);
        let proto = buf.center_chunk_mut();
        for x in min_x..=max_x {
            for y in min_y..=max_y {
                for z in min_z..=max_z {
                    proto.set_block_state(
                        start_x + i32::from(x),
                        y,
                        start_z + i32::from(z),
                        block_state,
                    );
                }
            }
        }
    }

    fn set_block_entity_nbt(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: u8,
        y: i32,
        z: u8,
        nbt: Vec<u8>,
    ) -> Result<(), String> {
        if x >= 16 || z >= 16 {
            return Err("block coordinates out of chunk bounds".to_string());
        }
        let Ok(buf) = self.table.get_mut(&this) else {
            return Err("invalid chunk buffer handle".to_string());
        };
        let mut cursor = Cursor::new(nbt.as_slice());
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
            pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
        );
        let mut compound: NbtCompound = pumpkin_nbt::Nbt::read_unnamed(&mut reader)
            .map_err(|err| format!("failed to decode block entity NBT: {err}"))?
            .root_tag;
        let world_x = chunk_pos::start_block_x(buf.x) + i32::from(x);
        let world_z = chunk_pos::start_block_z(buf.z) + i32::from(z);
        compound.put_int("x", world_x);
        compound.put_int("y", y);
        compound.put_int("z", world_z);
        buf.center_chunk_mut().pending_block_entities.push(compound);
        Ok(())
    }

    fn spawn_initial_entity(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        entity_type: String,
        x: f64,
        y: f64,
        z: f64,
        nbt: Option<Vec<u8>>,
    ) -> Result<(), String> {
        let buf = self
            .table
            .get_mut(&this)
            .map_err(|e| format!("invalid chunk buffer: {e}"))?;

        let mut compound = if let Some(bytes) = nbt {
            let mut cursor = Cursor::new(&bytes[..]);
            let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
                pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
            );
            pumpkin_nbt::Nbt::read_unnamed(&mut reader)
                .map_err(|e| format!("failed to parse entity NBT: {e}"))?
                .root_tag
        } else {
            NbtCompound::new()
        };

        let full_id = if entity_type.contains(':') {
            entity_type
        } else {
            format!("minecraft:{entity_type}")
        };
        compound.put_string("id", full_id);
        compound.put_list(
            "Pos",
            vec![NbtTag::Double(x), NbtTag::Double(y), NbtTag::Double(z)],
        );
        buf.center_chunk_mut().add_structure_entity(compound);
        Ok(())
    }

    fn get_biome(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: u8,
        y: i32,
        z: u8,
    ) -> Option<pumpkin::plugin::biomes::Biome> {
        let id = self.get_biome_id(this, x, y, z);
        let biome = pumpkin_data::biome::Biome::from_id(id)?;
        let index = pumpkin_data::biome::Biome::ALL
            .binary_search_by_key(&biome.registry_id, |b| b.registry_id)
            .ok()?;
        // SAFETY: The WIT `biome` enum is generated in alphabetical order matching `Biome::ALL`.
        Some(unsafe { std::mem::transmute::<u8, pumpkin::plugin::biomes::Biome>(index as u8) })
    }

    fn get_biome_id(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: u8,
        y: i32,
        z: u8,
    ) -> u8 {
        if x >= 16 || z >= 16 {
            return 0;
        }
        let Ok(buf) = self.table.get(&this) else {
            return 0;
        };
        let proto = buf.center_chunk();
        let biome_x = i32::from(x) / 4;
        let biome_z = i32::from(z) / 4;
        let biome_y = (y - i32::from(proto.bottom_y())) / 4;
        if biome_y >= 0 && (biome_y as usize) < (usize::from(proto.height()) / 4) {
            let index = proto.local_biome_pos_to_biome_index(biome_x, biome_y, biome_z);
            proto.flat_biome_map.get(index).copied().unwrap_or(0)
        } else {
            0
        }
    }

    fn set_biome(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: u8,
        y: i32,
        z: u8,
        biome: pumpkin::plugin::biomes::Biome,
    ) {
        if x >= 16 || z >= 16 {
            return;
        }
        let Some(biome_id) = pumpkin_data::biome::Biome::ALL
            .get(biome as usize)
            .map(|b| b.id)
        else {
            return;
        };
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let proto = buf.center_chunk_mut();
        let biome_x = i32::from(x) / 4;
        let biome_z = i32::from(z) / 4;
        let biome_y = (y - i32::from(proto.bottom_y())) / 4;
        if biome_y >= 0 && (biome_y as usize) < (usize::from(proto.height()) / 4) {
            let index = proto.local_biome_pos_to_biome_index(biome_x, biome_y, biome_z);
            if index < proto.flat_biome_map.len() {
                proto.flat_biome_map[index] = biome_id;
            }
        }
    }

    fn set_biome_id(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: u8,
        y: i32,
        z: u8,
        biome_id: u8,
    ) {
        if x >= 16 || z >= 16 {
            return;
        }
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let proto = buf.center_chunk_mut();
        let biome_x = i32::from(x) / 4;
        let biome_z = i32::from(z) / 4;
        let biome_y = (y - i32::from(proto.bottom_y())) / 4;
        if biome_y >= 0 && (biome_y as usize) < (usize::from(proto.height()) / 4) {
            let index = proto.local_biome_pos_to_biome_index(biome_x, biome_y, biome_z);
            if index < proto.flat_biome_map.len() {
                proto.flat_biome_map[index] = biome_id;
            }
        }
    }

    fn fill_biome(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        biome: pumpkin::plugin::biomes::Biome,
    ) {
        let Some(biome_id) = pumpkin_data::biome::Biome::ALL
            .get(biome as usize)
            .map(|b| b.id)
        else {
            return;
        };
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        buf.center_chunk_mut().flat_biome_map.fill(biome_id);
    }

    fn fill_biome_id(&mut self, this: Resource<HostWorldgenChunkBuffer>, biome_id: u8) {
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        buf.center_chunk_mut().flat_biome_map.fill(biome_id);
    }

    fn get_biomes_grid(&mut self, this: Resource<HostWorldgenChunkBuffer>) -> Vec<u8> {
        self.table.get(&this).map_or_else(
            |_| Vec::new(),
            |buf| buf.center_chunk().flat_biome_map.to_vec(),
        )
    }

    fn set_biomes_grid(&mut self, this: Resource<HostWorldgenChunkBuffer>, biomes: Vec<u8>) {
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let map = &mut buf.center_chunk_mut().flat_biome_map;
        if biomes.len() == map.len() {
            map.copy_from_slice(&biomes);
        }
    }

    fn has_neighbor_access(&mut self, this: Resource<HostWorldgenChunkBuffer>) -> bool {
        self.table
            .get(&this)
            .is_ok_and(|buf| matches!(buf.target, ChunkTarget::Region(_)))
    }

    fn get_neighbor_block(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        dx: i32,
        y: i32,
        dz: i32,
    ) -> u16 {
        let Ok(buf) = self.table.get(&this) else {
            return 0;
        };
        let offset_cx = dx.div_euclid(16);
        let offset_cz = dz.div_euclid(16);
        let Some(proto) = buf.neighbor_chunk(offset_cx, offset_cz) else {
            return 0;
        };
        let local_y = y - i32::from(proto.bottom_y());
        if local_y >= 0 && local_y < i32::from(proto.height()) {
            proto
                .get_block_state_raw(dx.rem_euclid(16), local_y, dz.rem_euclid(16))
                .as_u16()
        } else {
            0
        }
    }

    fn set_neighbor_block(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        dx: i32,
        y: i32,
        dz: i32,
        state_id: u16,
    ) {
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let center_x = buf.x;
        let center_z = buf.z;
        let offset_cx = dx.div_euclid(16);
        let offset_cz = dz.div_euclid(16);
        let Some(proto) = buf.neighbor_chunk_mut(offset_cx, offset_cz) else {
            return;
        };
        let world_x = chunk_pos::start_block_x(center_x) + dx;
        let world_z = chunk_pos::start_block_z(center_z) + dz;
        proto.set_block_state(world_x, y, world_z, block_state_from_u16(state_id));
    }

    fn set_neighbor_blocks_batch(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        blocks: Vec<(i32, i32, i32, u16)>,
    ) {
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let center_x = buf.x;
        let center_z = buf.z;
        let start_x = chunk_pos::start_block_x(center_x);
        let start_z = chunk_pos::start_block_z(center_z);
        for (dx, y, dz, state_id) in blocks {
            let offset_cx = dx.div_euclid(16);
            let offset_cz = dz.div_euclid(16);
            if let Some(proto) = buf.neighbor_chunk_mut(offset_cx, offset_cz) {
                proto.set_block_state(
                    start_x + dx,
                    y,
                    start_z + dz,
                    block_state_from_u16(state_id),
                );
            }
        }
    }

    fn place_structure_nbt(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        dx: i32,
        y: i32,
        dz: i32,
        nbt_bytes: Vec<u8>,
        rotation: BlockRotation,
        mirror: BlockMirror,
    ) -> Result<u32, String> {
        let template = StructureTemplate::from_nbt_bytes(&nbt_bytes)
            .or_else(|_| {
                let mut cursor = Cursor::new(&nbt_bytes[..]);
                let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
                    pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
                );
                let compound = pumpkin_nbt::Nbt::read_unnamed(&mut reader)
                    .map_err(|e| format!("failed to parse structure NBT: {e}"))?
                    .root_tag;
                StructureTemplate::from_nbt_compound(&compound)
                    .map_err(|e| format!("invalid structure template: {e}"))
            })
            .map_err(|e| format!("failed to load structure template: {e}"))?;

        let rot = match rotation {
            BlockRotation::None => Rotation::None,
            BlockRotation::Clockwise90 => Rotation::Clockwise90,
            BlockRotation::Clockwise180 => Rotation::Rotate180,
            BlockRotation::Counterclockwise90 => Rotation::CounterClockwise90,
        };
        let mir = match mirror {
            BlockMirror::None => Mirror::None,
            BlockMirror::LeftRight => Mirror::LeftRight,
            BlockMirror::FrontBack => Mirror::FrontBack,
        };

        let buf = self
            .table
            .get_mut(&this)
            .map_err(|e| format!("invalid chunk buffer: {e}"))?;
        let center_x = buf.x;
        let center_z = buf.z;
        let start_x = chunk_pos::start_block_x(center_x);
        let start_z = chunk_pos::start_block_z(center_z);

        let mut placed = 0u32;
        for block in &template.blocks {
            let Some(palette) = template.palette.get(block.state as usize) else {
                continue;
            };
            if palette.name == "minecraft:structure_void" {
                continue;
            }
            let Some(block_state) = BlockStateResolver::resolve(palette, rot, mir) else {
                continue;
            };

            let mut rx = block.pos.x;
            let ry = block.pos.y;
            let mut rz = block.pos.z;
            match mir {
                Mirror::LeftRight => rz = -rz,
                Mirror::FrontBack => rx = -rx,
                Mirror::None => {}
            }
            let (tx, tz) = match rot {
                Rotation::None => (rx, rz),
                Rotation::Clockwise90 => (-rz, rx),
                Rotation::Rotate180 => (-rx, -rz),
                Rotation::CounterClockwise90 => (rz, -rx),
            };

            let rel_x = dx + tx;
            let rel_z = dz + tz;
            let target_y = y + ry;
            let offset_cx = rel_x.div_euclid(16);
            let offset_cz = rel_z.div_euclid(16);
            if let Some(proto) = buf.neighbor_chunk_mut(offset_cx, offset_cz) {
                let world_x = start_x + rel_x;
                let world_z = start_z + rel_z;
                proto.set_block_state(world_x, target_y, world_z, block_state);
                if let Some(be_nbt) = &block.nbt {
                    let mut nbt = be_nbt.clone();
                    nbt.put_int("x", world_x);
                    nbt.put_int("y", target_y);
                    nbt.put_int("z", world_z);
                    proto.add_block_entity(nbt);
                }
                placed += 1;
            }
        }

        Ok(placed)
    }

    fn drop(&mut self, rep: Resource<HostWorldgenChunkBuffer>) -> wasmtime::Result<()> {
        let _ = self.table.delete(rep);
        Ok(())
    }
}

struct PooledWorker {
    store: Store<WorkerState>,
    instance: WorldgenWorker,
}

/// RAII guard ensuring the scoped `HostWorldgenChunkBuffer` resource (and its borrowed pointers)
/// is unconditionally removed from the worker's `ResourceTable` on return, trap, or unwind.
struct ScopedChunkGuard<'a> {
    worker: &'a mut PooledWorker,
    rep: u32,
}

impl Drop for ScopedChunkGuard<'_> {
    fn drop(&mut self) {
        let _ = self
            .worker
            .store
            .data_mut()
            .table
            .delete(Resource::<HostWorldgenChunkBuffer>::new_own(self.rep));
    }
}

/// Synchronous, pooled Wasm worldgen runtime executing directly on Rayon chunk-generation threads.
pub struct SyncWasmWorldgen {
    engine: Engine,
    instance_pre: WorldgenWorkerPre<WorkerState>,
    dimension: Dimension,
    seed: u64,
    config: Arc<[u8]>,
    pool: SegQueue<PooledWorker>,
    workers_created: AtomicUsize,
}

impl SyncWasmWorldgen {
    pub fn new(
        wasm_bytes: &[u8],
        dimension: Dimension,
        seed: u64,
        config: Vec<u8>,
    ) -> wasmtime::Result<Self> {
        let mut cfg = Config::new();
        cfg.wasm_component_model(true);
        cfg.consume_fuel(true);
        let cache_dir = std::path::Path::new("./plugins/cache");
        if std::fs::create_dir_all(cache_dir).is_ok() {
            let mut cache_config = CacheConfig::new();
            cache_config.with_directory(cache_dir);
            if let Ok(cache) = wasmtime::Cache::new(cache_config) {
                cfg.cache(Some(cache));
            }
        }
        let engine = Engine::new(&cfg)?;

        let mut linker = Linker::<WorkerState>::new(&engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
        WorldgenWorker::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?;

        let component = Component::new(&engine, wasm_bytes)?;
        let instance_pre = WorldgenWorkerPre::new(linker.instantiate_pre(&component)?)?;

        Ok(Self {
            engine,
            instance_pre,
            dimension,
            seed,
            config: config.into(),
            pool: SegQueue::new(),
            workers_created: AtomicUsize::new(0),
        })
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
                wasi: WasiCtxBuilder::new().build(),
                table: ResourceTable::new(),
                limits: StoreLimitsBuilder::new()
                    .memory_size(WORKER_MEMORY_LIMIT_BYTES)
                    .build(),
            },
        );
        store.limiter(|state| &mut state.limits);
        store.set_fuel(WORKER_PHASE_FUEL_BUDGET)?;
        let instance = self.instance_pre.instantiate(&mut store)?;
        instance.call_init(&mut store, self.seed, &self.config)?;
        Ok(PooledWorker { store, instance })
    }

    fn run_with_target(&self, phase: WorldgenPhase, buffer: HostWorldgenChunkBuffer) {
        let mut worker = match self.checkout() {
            Ok(worker) => worker,
            Err(err) => {
                tracing::error!("Failed to initialize worldgen worker: {err}");
                return;
            }
        };

        if let Err(err) = worker.store.set_fuel(WORKER_PHASE_FUEL_BUDGET) {
            tracing::error!("Failed to reset worldgen worker fuel: {err}");
            return;
        }

        let res = match worker.store.data_mut().table.push(buffer) {
            Ok(res) => res,
            Err(err) => {
                tracing::error!("Failed to allocate worldgen chunk buffer: {err}");
                return;
            }
        };
        let rep = res.rep();
        let call_result = {
            let guard = ScopedChunkGuard {
                worker: &mut worker,
                rep,
            };
            guard.worker.instance.call_generate_phase(
                &mut guard.worker.store,
                phase,
                Resource::new_borrow(guard.rep),
            )
        };

        match call_result {
            Ok(()) => self.pool.push(worker),
            Err(err) => {
                tracing::error!("Worldgen worker trapped in phase {phase:?}: {err}");
            }
        }
    }

    fn invoke_phase(
        &self,
        phase: WorldgenPhase,
        proto_chunk: &mut ProtoChunk,
        vanilla: Option<&VanillaGenerator>,
        run_vanilla: Option<&dyn Fn(&mut ProtoChunk)>,
    ) {
        let vanilla_runner = run_vanilla.as_ref().map(|f| VanillaRunner::Single {
            data: std::ptr::from_ref(f).cast::<()>(),
            call: invoke_single_runner,
        });
        let buffer = HostWorldgenChunkBuffer {
            x: proto_chunk.x,
            z: proto_chunk.z,
            min_y: i32::from(proto_chunk.bottom_y()),
            height: u32::from(proto_chunk.height()),
            dimension: self.dimension.minecraft_name.to_string(),
            target: ChunkTarget::Single(NonNull::from(proto_chunk)),
            vanilla_sampler: vanilla.map(|v| VanillaSamplerPtr(std::ptr::from_ref(v))),
            vanilla_runner,
        };
        self.run_with_target(phase, buffer);
    }

    fn invoke_features(
        &self,
        cache: &mut Cache,
        vanilla: Option<&VanillaGenerator>,
        run_vanilla: Option<&dyn Fn(&mut Cache)>,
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
        let vanilla_runner = run_vanilla.as_ref().map(|f| VanillaRunner::Region {
            data: std::ptr::from_ref(f).cast::<()>(),
            call: invoke_region_runner,
        });
        let buffer = HostWorldgenChunkBuffer {
            x,
            z,
            min_y,
            height,
            dimension: self.dimension.minecraft_name.to_string(),
            target: ChunkTarget::Region(NonNull::from(cache)),
            vanilla_sampler: vanilla.map(|v| VanillaSamplerPtr(std::ptr::from_ref(v))),
            vanilla_runner,
        };
        self.run_with_target(WorldgenPhase::Features, buffer);
    }
}

impl CustomChunkGenerator for SyncWasmWorldgen {
    fn dimension(&self) -> &Dimension {
        &self.dimension
    }

    fn seed(&self) -> u64 {
        self.seed
    }

    fn find_spawn_position(&self) -> Option<BlockPos> {
        let mut worker = self.checkout().ok()?;
        worker.store.set_fuel(WORKER_PHASE_FUEL_BUDGET).ok()?;
        let result = worker.instance.call_find_spawn_position(&mut worker.store);
        match result {
            Ok(pos) => {
                self.pool.push(worker);
                pos.map(|(x, y, z)| BlockPos::new(x, y, z))
            }
            Err(err) => {
                tracing::error!("Worldgen worker trapped in find_spawn_position: {err}");
                None
            }
        }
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
    ) {
        self.invoke_phase(WorldgenPhase::Noise, chunk, vanilla, run_vanilla);
        chunk.stage = StagedChunkEnum::Noise;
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
        chunk.stage = StagedChunkEnum::Carvers;
    }

    fn step_to_features_with_vanilla(
        &self,
        cache: &mut Cache,
        _block_registry: &dyn WorldPortalExt,
        vanilla: Option<&VanillaGenerator>,
        run_vanilla: Option<&dyn Fn(&mut Cache)>,
    ) {
        self.invoke_features(cache, vanilla, run_vanilla);
        let mid = ((cache.size * cache.size) >> 1) as usize;
        cache.chunks[mid].get_proto_chunk_mut().stage = StagedChunkEnum::Features;
    }
}
