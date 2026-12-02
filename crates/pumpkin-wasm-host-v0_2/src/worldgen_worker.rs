use std::io::Cursor;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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
use wasmtime::{CacheConfig, Config, Engine, ResourceLimiter, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use crate::pumpkin::plugin::biomes::Biome as WitBiome;
use crate::world::{from_wit_biome, to_wit_biome};

wasmtime::component::bindgen!({
    path: "../pumpkin-plugin-wit/v0.2",
    world: "worldgen-worker",
    exports: { default: async },
    with: {
        "pumpkin:plugin/worldgen-chunk.worldgen-chunk-buffer": HostWorldgenChunkBuffer,
        "pumpkin:plugin/biomes": crate::pumpkin::plugin::biomes,
    },
});

use pumpkin::plugin::worldgen_chunk::{
    BlockMirror, BlockRotation, HeightmapKind, Host, HostWorldgenChunkBuffer as WitChunkBuffer,
};

/// Linear memory one worker can hold across all of its memories (64 MiB).
const WORKER_MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;

/// Per-invocation Wasm fuel budget to prevent runaway loops from stalling chunk threads.
const WORKER_PHASE_FUEL_BUDGET: u64 = 500_000_000;

/// Fuel doesn't tick while the guest waits on a timer or stream, so the wait is capped here.
const WORKER_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// What one synchronous `generate-phase` call works on: the chunk (or the 3x3 region during
/// `features`) and the vanilla step for that phase.
enum Target<'a> {
    Single(&'a mut ProtoChunk, Option<&'a dyn Fn(&mut ProtoChunk)>),
    Region(&'a mut Cache, Option<&'a dyn Fn(&mut Cache)>),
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
    Region(NonNull<Cache>, Option<NonNull<VanillaStep<Cache>>>),
}

/// The borrows of one `generate-phase` call with their lifetimes erased, so they can sit in the
/// worker's `ResourceTable`, which only holds `'static + Send` values.
///
/// They are built in `invoke_phase` / `invoke_features` on the chunk generation thread and only
/// read during that synchronous call. `ScopedChunkGuard` removes them from the table before the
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
            Target::Region(cache, run_vanilla) => ErasedTarget::Region(
                NonNull::from(cache),
                run_vanilla.map(|f| {
                    // SAFETY: only the trait object lifetime changes, see `ErasedBorrows`.
                    unsafe {
                        std::mem::transmute::<
                            NonNull<dyn Fn(&mut Cache) + '_>,
                            NonNull<VanillaStep<Cache>>,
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
                ErasedTarget::Region(cache, _) => TargetRef::Region(cache.as_ref()),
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
                ErasedTarget::Region(cache, run_vanilla) => {
                    Target::Region(cache.as_mut(), run_vanilla.map(|f| &*f.as_ptr()))
                }
            }
        }
    }

    fn vanilla(&self) -> Option<&VanillaGenerator> {
        // SAFETY: the generator outlives the current call, see `ErasedBorrows`.
        self.vanilla.map(|vanilla| unsafe { vanilla.as_ref() })
    }
}

pub struct HostWorldgenChunkBuffer {
    x: i32,
    z: i32,
    min_y: i32,
    height: u32,
    dimension: String,
    borrows: ErasedBorrows,
    vanilla_ran: bool,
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

/// Whether `id` belongs to a vanilla biome or one registered at runtime.
fn is_known_biome_id(id: u8) -> bool {
    pumpkin_data::biome::Biome::from_id(id).is_some()
        || pumpkin_world::biome::custom::name(id).is_some()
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

    fn center_chunk_mut(&mut self) -> &mut ProtoChunk {
        match self.borrows.target_mut() {
            Target::Single(chunk, _) => chunk,
            Target::Region(cache, _) => {
                let mid = ((cache.size * cache.size) >> 1) as usize;
                cache.chunks[mid].get_proto_chunk_mut()
            }
        }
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

    fn neighbor_chunk_mut(&mut self, offset_cx: i32, offset_cz: i32) -> Option<&mut ProtoChunk> {
        match self.borrows.target_mut() {
            Target::Single(chunk, _) => (offset_cx == 0 && offset_cz == 0).then_some(chunk),
            Target::Region(cache, _) => {
                let idx = Self::neighbor_index(cache, offset_cx, offset_cz)?;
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
    limits: MemoryBudget,
}

impl WasiView for WorkerState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl crate::pumpkin::plugin::biomes::Host for WorkerState {}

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
        if buf.vanilla_ran {
            return false;
        }
        let ran = match buf.borrows.target_mut() {
            Target::Single(chunk, Some(run_vanilla)) => {
                run_vanilla(chunk);
                true
            }
            Target::Region(cache, Some(run_vanilla)) => {
                run_vanilla(cache);
                true
            }
            _ => false,
        };
        buf.vanilla_ran = ran;
        ran
    }

    fn sample_vanilla_biome_id(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<u8> {
        let buf = self.table.get(&this).ok()?;
        Some(buf.borrows.vanilla()?.sample_biome_id(x, y, z))
    }

    fn sample_vanilla_biome(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<WitBiome> {
        let id = self.sample_vanilla_biome_id(this, x, y, z)?;
        to_wit_biome(pumpkin_data::biome::Biome::from_id(id)?).ok()
    }

    fn sample_vanilla_height(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: i32,
        z: i32,
    ) -> Option<i32> {
        let buf = self.table.get(&this).ok()?;
        Some(buf.borrows.vanilla()?.sample_surface_height(x, z))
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
        let proto = buf.center_chunk_mut();
        if local_y(proto, y).is_some() {
            proto.set_block_state(world_x, y, world_z, block_state_from_u16(state_id));
        }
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
        local_y(proto, y).map_or(0, |local_y| {
            proto
                .get_block_state_raw(i32::from(x), local_y, i32::from(z))
                .as_u16()
        })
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
        let Some(local_y) = local_y(proto, y) else {
            return false;
        };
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
        // Air pads the part outside the chunk, so cap the request at one chunk height.
        let count = i64::from(max_y) - i64::from(min_y) + 1;
        if count > i64::from(proto.height()) {
            return Vec::new();
        }
        (min_y..=max_y)
            .map(|y| {
                local_y(proto, y).map_or(0, |local_y| {
                    proto
                        .get_block_state_raw(i32::from(x), local_y, i32::from(z))
                        .as_u16()
                })
            })
            .collect()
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
        for (y, state_id) in (min_y..).zip(states) {
            if local_y(proto, y).is_some() {
                proto.set_block_state(world_x, y, world_z, block_state_from_u16(state_id));
            }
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
            if x < 16 && z < 16 && local_y(proto, y).is_some() {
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
        let mut out = vec![0u16; 4096];
        let Some(base_local_y) = section_y
            .checked_mul(16)
            .filter(|&base_y| local_y(proto, base_y + 15).is_some())
            .and_then(|base_y| local_y(proto, base_y))
        else {
            return out;
        };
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
        let proto = buf.center_chunk_mut();
        let Some(base_y) = section_y.checked_mul(16).filter(|&base_y| {
            local_y(proto, base_y).is_some() && local_y(proto, base_y + 15).is_some()
        }) else {
            return;
        };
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
        if local_y(proto, y).is_none() {
            return;
        }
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
        for y in clip_y(proto, min_y, max_y) {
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
        let ys = clip_y(proto, min_y, max_y);
        for x in min_x..=max_x {
            for y in ys.clone() {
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
        if local_y(buf.center_chunk(), y).is_none() {
            return Err("block coordinates out of chunk bounds".to_string());
        }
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
    ) -> Option<WitBiome> {
        let id = self.get_biome_id(this, x, y, z);
        to_wit_biome(pumpkin_data::biome::Biome::from_id(id)?).ok()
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
        local_y(proto, y).map_or(0, |local_y| {
            let index = proto.local_biome_pos_to_biome_index(biome_x, local_y / 4, biome_z);
            proto.flat_biome_map.get(index).copied().unwrap_or(0)
        })
    }

    fn set_biome(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        x: u8,
        y: i32,
        z: u8,
        biome: WitBiome,
    ) {
        if x >= 16 || z >= 16 {
            return;
        }
        let Ok(biome_id) = from_wit_biome(biome).map(|b| b.id) else {
            return;
        };
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let proto = buf.center_chunk_mut();
        let biome_x = i32::from(x) / 4;
        let biome_z = i32::from(z) / 4;
        if let Some(biome_y) = local_y(proto, y).map(|local_y| local_y / 4) {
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
        if x >= 16 || z >= 16 || !is_known_biome_id(biome_id) {
            return;
        }
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        let proto = buf.center_chunk_mut();
        let biome_x = i32::from(x) / 4;
        let biome_z = i32::from(z) / 4;
        if let Some(biome_y) = local_y(proto, y).map(|local_y| local_y / 4) {
            let index = proto.local_biome_pos_to_biome_index(biome_x, biome_y, biome_z);
            if index < proto.flat_biome_map.len() {
                proto.flat_biome_map[index] = biome_id;
            }
        }
    }

    fn fill_biome(&mut self, this: Resource<HostWorldgenChunkBuffer>, biome: WitBiome) {
        let Ok(biome_id) = from_wit_biome(biome).map(|b| b.id) else {
            return;
        };
        let Ok(buf) = self.table.get_mut(&this) else {
            return;
        };
        buf.center_chunk_mut().flat_biome_map.fill(biome_id);
    }

    fn fill_biome_id(&mut self, this: Resource<HostWorldgenChunkBuffer>, biome_id: u8) {
        if !is_known_biome_id(biome_id) {
            return;
        }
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
        if biomes.len() == map.len() && biomes.iter().all(|&id| is_known_biome_id(id)) {
            map.copy_from_slice(&biomes);
        }
    }

    fn has_neighbor_access(&mut self, this: Resource<HostWorldgenChunkBuffer>) -> bool {
        self.table
            .get(&this)
            .is_ok_and(|buf| matches!(buf.borrows.target, ErasedTarget::Region(..)))
    }

    fn get_neighbor_block(
        &mut self,
        this: Resource<HostWorldgenChunkBuffer>,
        dx: i32,
        y: i32,
        dz: i32,
    ) -> u16 {
        self.table
            .get(&this)
            .ok()
            .and_then(|buf| buf.neighbor_block_state(dx, y, dz))
            .unwrap_or(0)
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
        if local_y(proto, y).is_none() {
            return;
        }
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
            if let Some(proto) = buf.neighbor_chunk_mut(offset_cx, offset_cz)
                && local_y(proto, y).is_some()
            {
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
                let compound = pumpkin_nbt::Nbt::read(&mut reader)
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
            let Some(target_y) = y.checked_add(ry) else {
                continue;
            };
            let offset_cx = rel_x.div_euclid(16);
            let offset_cz = rel_z.div_euclid(16);
            if let Some(proto) = buf.neighbor_chunk_mut(offset_cx, offset_cz)
                && local_y(proto, target_y).is_some()
            {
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

/// Deletes the chunk buffer from the table when the phase ends, even on a trap.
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

/// Caps the total size of a worker's linear memories, since a component can have more than one.
#[derive(Default)]
struct MemoryBudget {
    used: usize,
}

impl ResourceLimiter for MemoryBudget {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let used = self.used - current + desired;
        if used > WORKER_MEMORY_LIMIT_BYTES {
            return Ok(false);
        }
        self.used = used;
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        _desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(true)
    }
}

/// Pool of Wasm worldgen workers shared by the chunk generation threads.
pub struct SyncWasmWorldgen {
    engine: Engine,
    instance_pre: WorldgenWorkerPre<WorkerState>,
    tokio_handle: tokio::runtime::Handle,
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
    ) -> wasmtime::Result<Self> {
        let mut cfg = Config::new();
        cfg.wasm_component_model(true);
        cfg.wasm_component_model_async(true);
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
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)?;
        wasmtime_wasi::p3::add_to_linker(&mut linker)?;
        WorldgenWorker::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?;

        let component = Component::new(&engine, wasm_bytes)?;
        let instance_pre = WorldgenWorkerPre::new(linker.instantiate_pre(&component)?)?;

        // WASI timers and I/O run on the server runtime while a chunk thread waits on the call.
        let tokio_handle = tokio::runtime::Handle::try_current().map_err(|_| {
            wasmtime::Error::msg("worldgen workers must be created inside the server runtime")
        })?;

        Ok(Self {
            engine,
            instance_pre,
            tokio_handle,
            dimension,
            seed,
            config: config.into(),
            pool: SegQueue::new(),
            workers_created: AtomicUsize::new(0),
            disabled: AtomicBool::new(false),
        })
    }

    #[must_use]
    pub fn workers_created(&self) -> usize {
        self.workers_created.load(Ordering::Relaxed)
    }

    /// Blocks the current thread until the worker call finishes.
    ///
    /// On a Tokio worker thread, such as the world tick asking whether a structure covers a block,
    /// it moves off the runtime with `block_in_place` first.
    fn block_on<T>(
        &self,
        call: impl std::future::Future<Output = wasmtime::Result<T>>,
    ) -> wasmtime::Result<T> {
        // `timeout` needs the runtime context to create its timer.
        let run = || {
            self.tokio_handle
                .block_on(async { tokio::time::timeout(WORKER_CALL_TIMEOUT, call).await })
        };
        let result = if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::block_in_place(run)
        } else {
            run()
        };
        result.map_err(|_| {
            wasmtime::Error::msg(format!(
                "worldgen worker call waited longer than {WORKER_CALL_TIMEOUT:?}"
            ))
        })?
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
                limits: MemoryBudget::default(),
            },
        );
        store.limiter(|state| &mut state.limits);
        store.set_fuel(WORKER_PHASE_FUEL_BUDGET)?;
        let instance = self.block_on(self.instance_pre.instantiate_async(&mut store))?;
        self.block_on(instance.call_init(&mut store, self.seed, &self.config))?;
        Ok(PooledWorker { store, instance })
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

        let res = match worker.store.data_mut().table.push(buffer) {
            Ok(res) => res,
            Err(err) => {
                tracing::error!("Failed to allocate worldgen chunk buffer: {err}");
                return true;
            }
        };
        let rep = res.rep();
        let (call_result, vanilla_ran) = {
            let guard = ScopedChunkGuard {
                worker: &mut worker,
                rep,
            };
            let result = self.block_on(guard.worker.instance.call_generate_phase(
                &mut guard.worker.store,
                phase,
                Resource::new_borrow(guard.rep),
            ));
            let vanilla_ran = guard
                .worker
                .store
                .data()
                .table
                .get(&Resource::<HostWorldgenChunkBuffer>::new_borrow(guard.rep))
                .is_ok_and(|buf| buf.vanilla_ran);
            (result, vanilla_ran)
        };

        match call_result {
            Ok(()) => {
                self.release(worker);
                false
            }
            Err(err) => {
                self.disable(&format!("phase {phase:?}"), &err);
                !vanilla_ran
            }
        }
    }

    /// Runs a query export on a pooled worker. An error disables the worker, as a failed phase does.
    fn query<T>(
        &self,
        name: &str,
        call: impl FnOnce(&mut PooledWorker) -> wasmtime::Result<T>,
    ) -> Option<T> {
        if self.disabled.load(Ordering::Relaxed) {
            return None;
        }
        let mut worker = self
            .checkout()
            .inspect_err(|err| self.disable("init", err))
            .ok()?;
        worker.store.set_fuel(WORKER_PHASE_FUEL_BUDGET).ok()?;
        match call(&mut worker) {
            Ok(value) => {
                self.release(worker);
                Some(value)
            }
            Err(err) => {
                self.disable(name, &err);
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
    ) {
        let buffer = HostWorldgenChunkBuffer {
            x: proto_chunk.x,
            z: proto_chunk.z,
            min_y: i32::from(proto_chunk.bottom_y()),
            height: u32::from(proto_chunk.height()),
            dimension: self.dimension.minecraft_name.to_string(),
            borrows: ErasedBorrows::new(Target::Single(&mut *proto_chunk, run_vanilla), vanilla),
            vanilla_ran: false,
        };
        // A broken worker shouldn't leave the chunk without this phase when vanilla can do it.
        if self.run_with_target(phase, buffer)
            && let Some(run_vanilla) = run_vanilla
        {
            run_vanilla(proto_chunk);
        }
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
        let buffer = HostWorldgenChunkBuffer {
            x,
            z,
            min_y,
            height,
            dimension: self.dimension.minecraft_name.to_string(),
            borrows: ErasedBorrows::new(Target::Region(&mut *cache, run_vanilla), vanilla),
            vanilla_ran: false,
        };
        if self.run_with_target(WorldgenPhase::Features, buffer)
            && let Some(run_vanilla) = run_vanilla
        {
            run_vanilla(cache);
        }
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
        self.query("find_spawn_position", |worker| {
            self.block_on(worker.instance.call_find_spawn_position(&mut worker.store))
        })
        .flatten()
        .map(|(x, y, z)| BlockPos::new(x, y, z))
    }

    fn structure_surface(&self, x: i32, z: i32) -> Option<i32> {
        self.query("structure_surface", |worker| {
            self.block_on(
                worker
                    .instance
                    .call_structure_surface(&mut worker.store, x, z),
            )
        })
        .flatten()
    }

    fn structure_biome(
        &self,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<&'static pumpkin_data::chunk::Biome> {
        self.query("structure_biome", |worker| {
            self.block_on(
                worker
                    .instance
                    .call_structure_biome(&mut worker.store, x, y, z),
            )
        })
        .flatten()
        .and_then(|biome| from_wit_biome(biome).ok())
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
        chunk.prime_heightmaps();
        chunk.snapshot_wg_heightmaps();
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
