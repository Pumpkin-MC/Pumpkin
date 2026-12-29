//! Rust SDK for Pumpkin worldgen workers: core Wasm modules built for `wasm32-unknown-unknown`
//! that talk to the server through the C ABI in `include/pumpkin_worldgen.h`.
//!
//! Implement [`WorldgenGenerator`] and register it with [`register_worldgen_worker!`].
//! `tracing` events (`tracing::info!`, `tracing::debug!`, ...) are forwarded to the server log.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

pub use pumpkin_worldgen_math as math;
pub use tracing;

mod biome;
pub mod helpers;

pub use biome::Biome;

/// Raw block state ID exchanged across the worker ABI.
pub type BlockStateId = u16;

impl Biome {
    /// Network ID of this biome.
    #[must_use]
    pub const fn id(self) -> u8 {
        self as u8
    }

    /// The vanilla biome with network ID `id`.
    #[must_use]
    pub fn from_id(id: u8) -> Option<Self> {
        Self::ALL.get(usize::from(id)).copied()
    }
}

/// Raw host imports. Prefer the safe wrappers on [`WorldgenChunkBuffer`] and the free functions.
#[doc(hidden)]
pub mod sys {
    // Native linkers can pull in unused worker code alongside the pure SDK helpers.
    // Keep one signature list, but only import functions from the host on Wasm.
    macro_rules! host_imports {
        ($(pub $safety:ident fn $name:ident($($arg:ident: $ty:ty),* $(,)?) $(-> $ret:ty)?;)*) => {
            #[cfg(target_family = "wasm")]
            #[link(wasm_import_module = "pumpkin")]
            unsafe extern "C" {
                $(pub $safety fn $name($($arg: $ty),*) $(-> $ret)?;)*
            }

            $(
                #[cfg(not(target_family = "wasm"))]
                host_imports!(@native $safety fn $name($(_: $ty),*) $(-> $ret)? { unavailable() });
            )*
        };
        (@native safe $($item:tt)*) => { pub $($item)* };
        (@native unsafe $($item:tt)*) => {
            #[allow(clippy::too_many_arguments, reason = "matches the worker ABI")]
            pub unsafe $($item)*
        };
    }

    #[cfg(not(target_family = "wasm"))]
    #[cold]
    #[expect(clippy::panic, reason = "native builds have no worldgen worker host")]
    fn unavailable() -> ! {
        panic!("Worldgen host calls require a Wasm worker")
    }

    host_imports! {
        pub safe fn log(level: i32, msg: *const u8, len: usize);

        pub safe fn get_default_block_state(name: *const u8, name_len: usize) -> i32;
        pub safe fn resolve_block_state(
            name: *const u8,
            name_len: usize,
            props: *const u8,
            props_len: usize,
        ) -> i32;
        pub safe fn is_block_in_tag(
            state_id: super::BlockStateId,
            tag: *const u8,
            tag_len: usize,
        ) -> bool;
        pub safe fn rotate_block_state(state_id: super::BlockStateId, rotation: i32) -> i32;
        pub safe fn mirror_block_state(state_id: super::BlockStateId, mirror: i32) -> i32;
        pub unsafe fn get_tag_block_states(
            tag: *const u8,
            tag_len: usize,
            out: *mut super::BlockStateId,
            cap: usize,
        ) -> i32;
        pub safe fn get_biome_id_by_name(name: *const u8, name_len: usize) -> i32;

        pub safe fn get_x() -> i32;
        pub safe fn get_z() -> i32;
        pub safe fn get_min_y() -> i32;
        pub safe fn get_height() -> u32;
        pub safe fn get_sea_level() -> i32;
        pub unsafe fn get_dimension(out: *mut u8, cap: usize) -> usize;
        pub safe fn run_vanilla() -> bool;
        pub safe fn run_vanilla_feature_steps(step_mask: u32) -> bool;
        pub safe fn place_feature(
            name: *const u8,
            name_len: usize,
            dx: i32,
            y: i32,
            dz: i32,
            seed: i64,
            flags: u32,
        ) -> i32;
        pub safe fn sample_vanilla_biome_id(x: i32, y: i32, z: i32) -> i32;
        pub safe fn sample_vanilla_height(x: i32, z: i32) -> i64;
        pub unsafe fn sample_vanilla_heightmap(out: *mut i32) -> usize;
        pub unsafe fn sample_vanilla_climate_grid(out: *mut super::ClimatePoint, cap: usize) -> usize;

        pub safe fn get_block_state_id(x: u8, y: i32, z: u8) -> super::BlockStateId;
        pub safe fn set_block_state_id(x: u8, y: i32, z: u8, state_id: super::BlockStateId);
        pub safe fn is_air(x: u8, y: i32, z: u8) -> bool;
        pub safe fn is_solid(x: u8, y: i32, z: u8) -> bool;
        pub safe fn is_liquid(x: u8, y: i32, z: u8) -> bool;
        pub safe fn replace_block(
            x: u8,
            y: i32,
            z: u8,
            expected: super::BlockStateId,
            new_state: super::BlockStateId,
        ) -> bool;
        pub safe fn get_top_y(x: u8, z: u8) -> i32;
        pub safe fn get_top_y_by_kind(x: u8, z: u8, kind: i32) -> i32;
        pub safe fn fill_layer(y: i32, state_id: super::BlockStateId);
        pub safe fn fill_cuboid(
            min_x: u8,
            min_y: i32,
            min_z: u8,
            max_x: u8,
            max_y: i32,
            max_z: u8,
            state_id: super::BlockStateId,
        );

        pub unsafe fn get_heightmap_by_kind(kind: i32, out: *mut i32) -> usize;
        pub unsafe fn get_column_blocks(
            x: u8,
            z: u8,
            min_y: i32,
            max_y: i32,
            out: *mut super::BlockStateId,
            cap: usize,
        ) -> usize;
        pub safe fn set_column_blocks(
            x: u8,
            z: u8,
            min_y: i32,
            states: *const super::BlockStateId,
            count: usize,
        );
        pub safe fn set_blocks_batch(entries: *const super::BlockEntry, count: usize);
        pub unsafe fn get_section_blocks(section_y: i32, out: *mut super::BlockStateId) -> usize;
        pub safe fn set_section_blocks(
            section_y: i32,
            states: *const super::BlockStateId,
            count: usize,
        );

        pub safe fn get_biome_id(x: u8, y: i32, z: u8) -> u8;
        pub safe fn set_biome_id(x: u8, y: i32, z: u8, biome_id: u8);
        pub safe fn fill_biome_id(biome_id: u8);
        pub unsafe fn get_biomes_grid(out: *mut u8, cap: usize) -> usize;
        pub safe fn set_biomes_grid(biomes: *const u8, len: usize);

        pub unsafe fn set_block_entity_nbt(
            x: u8,
            y: i32,
            z: u8,
            nbt: *const u8,
            nbt_len: usize,
            err: *mut u8,
            err_cap: usize,
        ) -> i32;
        pub unsafe fn spawn_initial_entity(
            entity_type: *const u8,
            entity_type_len: usize,
            x: f64,
            y: f64,
            z: f64,
            nbt: *const u8,
            nbt_len: usize,
            err: *mut u8,
            err_cap: usize,
        ) -> i32;
        pub unsafe fn place_structure_nbt(
            dx: i32,
            y: i32,
            dz: i32,
            nbt: *const u8,
            nbt_len: usize,
            rotation: i32,
            mirror: i32,
            err: *mut u8,
            err_cap: usize,
        ) -> i32;
        pub unsafe fn place_structure_nbt_ex(
            dx: i32,
            y: i32,
            dz: i32,
            nbt: *const u8,
            nbt_len: usize,
            rotation: i32,
            mirror: i32,
            flags: u32,
            integrity: f32,
            seed: i64,
            swaps: *const super::BlockSwap,
            swap_count: usize,
            err: *mut u8,
            err_cap: usize,
        ) -> i32;
        pub unsafe fn set_block_entity_loot_table(
            x: u8,
            y: i32,
            z: u8,
            table: *const u8,
            table_len: usize,
            seed: i64,
            err: *mut u8,
            err_cap: usize,
        ) -> i32;

        pub safe fn has_neighbor_access() -> bool;
        pub safe fn get_neighbor_block(dx: i8, y: i32, dz: i8) -> super::BlockStateId;
        pub safe fn get_neighbor_top_y(dx: i8, dz: i8, kind: i32) -> i32;
        pub safe fn set_neighbor_block(dx: i8, y: i32, dz: i8, state_id: super::BlockStateId);
        pub safe fn set_neighbor_blocks_batch(
            entries: *const super::NeighborBlockEntry,
            count: usize,
        );
    }
}

/// Generation stage passed to a worldgen worker.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldgenPhase {
    Biomes = 0,
    Noise = 1,
    Surface = 2,
    Carvers = 3,
    Features = 4,
}

impl WorldgenPhase {
    const fn from_abi(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::Biomes),
            1 => Some(Self::Noise),
            2 => Some(Self::Surface),
            3 => Some(Self::Carvers),
            4 => Some(Self::Features),
            _ => None,
        }
    }
}

/// Heightmap filter used by `get_top_y_by_kind` and `get_heightmap_by_kind`.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeightmapKind {
    /// Highest non-air block (including liquids and leaves).
    WorldSurface = 0,
    /// Highest solid, non-liquid block (skips water and lava).
    OceanFloor = 1,
    /// Highest solid or liquid block.
    MotionBlocking = 2,
    /// Highest solid or liquid block, skipping leaves.
    MotionBlockingNoLeaves = 3,
}

/// Vanilla's multi-noise climate parameters at one biome cell, unquantized.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClimatePoint {
    pub temperature: f32,
    pub humidity: f32,
    pub continentalness: f32,
    pub erosion: f32,
    pub depth: f32,
    pub weirdness: f32,
}

/// Replaces `from` with `to` while a structure template is placed.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockSwap {
    pub from: BlockStateId,
    pub to: BlockStateId,
}

/// Extra settings for [`WorldgenChunkBuffer::place_structure_nbt_ex`].
#[derive(Clone, Debug)]
pub struct StructurePlacement<'a> {
    pub rotation: BlockRotation,
    pub mirror: BlockMirror,
    /// Skips `minecraft:air` as vanilla's block ignore processor does.
    pub ignore_air: bool,
    pub ignore_entities: bool,
    /// Chance (`0.0..=1.0`) each block is placed, rolled per position from `seed`.
    pub integrity: f32,
    pub seed: u64,
    pub swaps: &'a [BlockSwap],
}

impl Default for StructurePlacement<'_> {
    fn default() -> Self {
        Self {
            rotation: BlockRotation::None,
            mirror: BlockMirror::None,
            ignore_air: false,
            ignore_entities: false,
            integrity: 1.0,
            seed: 0,
            swaps: &[],
        }
    }
}

/// A vanilla decoration step, in the order they run.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeatureStep {
    RawGeneration = 0,
    Lakes = 1,
    LocalModifications = 2,
    UndergroundStructures = 3,
    SurfaceStructures = 4,
    Strongholds = 5,
    UndergroundOres = 6,
    UndergroundDecoration = 7,
    FluidSprings = 8,
    VegetalDecoration = 9,
    TopLayerModification = 10,
}

/// 90-degree step rotation around the vertical Y axis.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockRotation {
    None = 0,
    Clockwise90 = 1,
    Clockwise180 = 2,
    Counterclockwise90 = 3,
}

/// Axis mirror transformation.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockMirror {
    None = 0,
    LeftRight = 1,
    FrontBack = 2,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Trace = 0,
    Debug = 1,
    Info = 2,
    Warn = 3,
    Error = 4,
}

/// One block of [`WorldgenChunkBuffer::set_blocks_batch`], laid out as the ABI expects.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockEntry {
    pub x: u8,
    pub z: u8,
    pub state_id: BlockStateId,
    pub y: i32,
}

impl BlockEntry {
    #[must_use]
    pub const fn new(x: u8, y: i32, z: u8, state_id: BlockStateId) -> Self {
        Self { x, z, state_id, y }
    }
}

impl From<(u8, i32, u8, BlockStateId)> for BlockEntry {
    fn from((x, y, z, state_id): (u8, i32, u8, BlockStateId)) -> Self {
        Self::new(x, y, z, state_id)
    }
}

/// One block of [`WorldgenChunkBuffer::set_neighbor_blocks_batch`], laid out as the ABI expects.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NeighborBlockEntry {
    pub dx: i8,
    pub dz: i8,
    pub state_id: BlockStateId,
    pub y: i32,
}

impl NeighborBlockEntry {
    #[must_use]
    pub const fn new(dx: i8, y: i32, dz: i8, state_id: BlockStateId) -> Self {
        Self {
            dx,
            dz,
            state_id,
            y,
        }
    }
}

impl From<(i8, i32, i8, BlockStateId)> for NeighborBlockEntry {
    fn from((dx, y, dz, state_id): (i8, i32, i8, BlockStateId)) -> Self {
        Self::new(dx, y, dz, state_id)
    }
}

/// Bytes the host may write for an error message.
const ERROR_CAPACITY: usize = 512;

/// Calls a host function that reports errors through a guest buffer.
fn with_error_buffer(call: impl FnOnce(*mut u8, usize) -> i32) -> Result<u32, String> {
    let mut err = [0u8; ERROR_CAPACITY];
    let status = call(err.as_mut_ptr(), err.len());
    u32::try_from(status).map_err(|_| {
        let len = usize::try_from(-(i64::from(status) + 1)).unwrap_or(0);
        String::from_utf8_lossy(&err[..len.min(ERROR_CAPACITY)]).into_owned()
    })
}

fn optional_state(raw: i32) -> Option<BlockStateId> {
    BlockStateId::try_from(raw).ok()
}

pub fn log(level: LogLevel, message: &str) {
    sys::log(level as i32, message.as_ptr(), message.len());
}

/// Resolves a block's default state ID by registry name (e.g. `"minecraft:moss_block"` or `"moss_block"`).
#[must_use]
pub fn get_default_block_state(name: &str) -> Option<BlockStateId> {
    optional_state(sys::get_default_block_state(name.as_ptr(), name.len()))
}

/// Resolves a block state ID by registry name and property key-value pairs.
#[must_use]
pub fn resolve_block_state<K: AsRef<str>, V: AsRef<str>>(
    name: &str,
    properties: &[(K, V)],
) -> Option<BlockStateId> {
    let mut props = String::new();
    for (key, value) in properties {
        if !props.is_empty() {
            props.push(',');
        }
        let _ = write!(props, "{}={}", key.as_ref(), value.as_ref());
    }
    optional_state(sys::resolve_block_state(
        name.as_ptr(),
        name.len(),
        props.as_ptr(),
        props.len(),
    ))
}

/// Whether the block of `state_id` is in `tag` (e.g. `"#minecraft:base_stone_overworld"`).
#[must_use]
pub fn is_block_in_tag(state_id: BlockStateId, tag: &str) -> bool {
    sys::is_block_in_tag(state_id, tag.as_ptr(), tag.len())
}

/// Rotates directional properties (`facing`, `axis`, `rotation`) of `state_id`.
#[must_use]
pub fn rotate_block_state(state_id: BlockStateId, rotation: BlockRotation) -> BlockStateId {
    optional_state(sys::rotate_block_state(state_id, rotation as i32)).unwrap_or(state_id)
}

/// Mirrors directional properties (`facing`, `rotation`) of `state_id`.
#[must_use]
pub fn mirror_block_state(state_id: BlockStateId, mirror: BlockMirror) -> BlockStateId {
    optional_state(sys::mirror_block_state(state_id, mirror as i32)).unwrap_or(state_id)
}

/// The default state of every block in `tag` (e.g. `"#minecraft:logs"`), or `None` for an
/// unknown tag.
#[must_use]
pub fn get_tag_block_states(tag: &str) -> Option<Vec<BlockStateId>> {
    // SAFETY: a zero capacity writes nothing.
    let len =
        unsafe { sys::get_tag_block_states(tag.as_ptr(), tag.len(), core::ptr::null_mut(), 0) };
    let mut states = vec![0; usize::try_from(len).ok()?];
    loop {
        // A datapack reload can change the membership between the two calls.
        // SAFETY: the host writes at most states.len() entries.
        let count = unsafe {
            sys::get_tag_block_states(tag.as_ptr(), tag.len(), states.as_mut_ptr(), states.len())
        };
        let count = usize::try_from(count).ok()?;
        if count <= states.len() {
            states.truncate(count);
            return Some(states);
        }
        states.resize(count, 0);
    }
}

/// The network ID of a vanilla (`"minecraft:plains"` or `"plains"`) or plugin-registered biome.
#[must_use]
pub fn get_biome_id_by_name(name: &str) -> Option<u8> {
    u8::try_from(sys::get_biome_id_by_name(name.as_ptr(), name.len())).ok()
}

/// The 16x16 chunk column of the running generation stage.
///
/// During the `features` phase, 3x3 neighbor chunk access is available via the `*_neighbor_*`
/// methods.
pub struct WorldgenChunkBuffer(());

impl WorldgenChunkBuffer {
    #[must_use]
    pub fn get_x(&self) -> i32 {
        sys::get_x()
    }

    #[must_use]
    pub fn get_z(&self) -> i32 {
        sys::get_z()
    }

    #[must_use]
    pub fn get_min_y(&self) -> i32 {
        sys::get_min_y()
    }

    #[must_use]
    pub fn get_height(&self) -> u32 {
        sys::get_height()
    }

    #[must_use]
    pub fn get_sea_level(&self) -> i32 {
        sys::get_sea_level()
    }

    #[must_use]
    pub fn get_dimension(&self) -> String {
        let mut buf = vec![0u8; 64];
        loop {
            // SAFETY: the host writes at most `buf.len()` bytes into `buf`.
            let len = unsafe { sys::get_dimension(buf.as_mut_ptr(), buf.len()) };
            if len <= buf.len() {
                buf.truncate(len);
                return String::from_utf8_lossy(&buf).into_owned();
            }
            buf.resize(len, 0);
        }
    }

    /// Runs the vanilla generator for the current phase on this chunk (at most once per phase).
    /// Returns `true` if vanilla ran, or `false` if it already ran or is unavailable.
    #[expect(
        clippy::must_use_candidate,
        reason = "callers usually run vanilla for its effect"
    )]
    pub fn run_vanilla(&self) -> bool {
        sys::run_vanilla()
    }

    /// Like [`run_vanilla`](Self::run_vanilla) during the `features` phase, but only places the
    /// features of `steps`. Structures are still placed in every step. Returns `false` outside
    /// `features` or once vanilla ran. What it placed stays if the worker traps later.
    #[expect(
        clippy::must_use_candidate,
        reason = "callers usually run vanilla for its effect"
    )]
    pub fn run_vanilla_feature_steps(&self, steps: &[FeatureStep]) -> bool {
        let mask = steps.iter().fold(0, |mask, &step| mask | 1 << step as u32);
        sys::run_vanilla_feature_steps(mask)
    }

    /// Places the vanilla placed feature `name` (e.g. `"minecraft:ore_iron_middle"`) with its
    /// origin at `(dx, y, dz)` from this chunk's origin, during the `features` phase. With
    /// `with_modifiers` its placement modifiers (count, height range, biome filter and so on)
    /// pick the positions; without them its configured feature is placed at the origin.
    ///
    /// Returns whether a block state changed, or `None` for an unknown name.
    #[expect(
        clippy::must_use_candidate,
        reason = "callers usually place features for their effect"
    )]
    pub fn place_feature(
        &self,
        name: &str,
        (dx, y, dz): (i32, i32, i32),
        seed: u64,
        with_modifiers: bool,
    ) -> Option<bool> {
        let placed = sys::place_feature(
            name.as_ptr(),
            name.len(),
            dx,
            y,
            dz,
            seed as i64,
            u32::from(with_modifiers),
        );
        (placed >= 0).then_some(placed != 0)
    }

    /// Vanilla biome ID at world coordinates `(x, y, z)`, if a vanilla generator is attached.
    #[must_use]
    pub fn sample_vanilla_biome_id(&self, x: i32, y: i32, z: i32) -> Option<u8> {
        u8::try_from(sys::sample_vanilla_biome_id(x, y, z)).ok()
    }

    /// Vanilla biome at world coordinates `(x, y, z)`, if a vanilla generator is attached.
    #[must_use]
    pub fn sample_vanilla_biome(&self, x: i32, y: i32, z: i32) -> Option<Biome> {
        self.sample_vanilla_biome_id(x, y, z)
            .and_then(Biome::from_id)
    }

    /// Vanilla preliminary surface height at world coordinates `(x, z)`, if available.
    #[must_use]
    pub fn sample_vanilla_height(&self, x: i32, z: i32) -> Option<i32> {
        i32::try_from(sys::sample_vanilla_height(x, z)).ok()
    }

    /// [`sample_vanilla_height`](Self::sample_vanilla_height) for every column of this chunk,
    /// indexed `x * 16 + z`, if a vanilla generator is attached.
    #[must_use]
    pub fn sample_vanilla_heightmap(&self) -> Option<[i32; 256]> {
        let mut out = [0i32; 256];
        // SAFETY: `out` holds the 256 values the host writes.
        let count = unsafe { sys::sample_vanilla_heightmap(out.as_mut_ptr()) };
        (count == 256).then_some(out)
    }

    /// Vanilla's climate at every biome cell (4x4x4 blocks) of this chunk, indexed like
    /// [`get_biomes_grid`](Self::get_biomes_grid). Empty without a vanilla generator.
    #[must_use]
    pub fn sample_vanilla_climate_grid(&self) -> Vec<ClimatePoint> {
        let cells = (self.get_height() / 4) as usize * 16;
        let mut out = vec![ClimatePoint::default(); cells];
        // SAFETY: `out` has room for `out.len()` points.
        let count = unsafe { sys::sample_vanilla_climate_grid(out.as_mut_ptr(), out.len()) };
        out.truncate(count);
        out
    }

    pub fn set_block_state_id(&self, x: u8, y: i32, z: u8, state_id: BlockStateId) {
        sys::set_block_state_id(x, y, z, state_id);
    }

    #[must_use]
    pub fn get_block_state_id(&self, x: u8, y: i32, z: u8) -> BlockStateId {
        sys::get_block_state_id(x, y, z)
    }

    #[must_use]
    pub fn is_air(&self, x: u8, y: i32, z: u8) -> bool {
        sys::is_air(x, y, z)
    }

    #[must_use]
    pub fn is_solid(&self, x: u8, y: i32, z: u8) -> bool {
        sys::is_solid(x, y, z)
    }

    #[must_use]
    pub fn is_liquid(&self, x: u8, y: i32, z: u8) -> bool {
        sys::is_liquid(x, y, z)
    }

    /// Replaces the block at `(x, y, z)` only if its current state equals `expected_state`.
    #[must_use = "the block may not have been replaced"]
    pub fn replace_block(
        &self,
        x: u8,
        y: i32,
        z: u8,
        expected_state: BlockStateId,
        new_state: BlockStateId,
    ) -> bool {
        sys::replace_block(x, y, z, expected_state, new_state)
    }

    /// Highest non-air Y at `(x, z)`, or `min_y - 1` if the column is empty.
    #[must_use]
    pub fn get_top_y(&self, x: u8, z: u8) -> i32 {
        sys::get_top_y(x, z)
    }

    /// Highest Y matching `kind` at `(x, z)`, or `min_y - 1` if none does.
    #[must_use]
    pub fn get_top_y_by_kind(&self, x: u8, z: u8, kind: HeightmapKind) -> i32 {
        sys::get_top_y_by_kind(x, z, kind as i32)
    }

    /// 256 top non-air Y coordinates indexed as `x * 16 + z`.
    #[must_use]
    pub fn get_heightmap(&self) -> Vec<i32> {
        self.get_heightmap_by_kind(HeightmapKind::WorldSurface)
    }

    /// 256 top Y coordinates matching `kind` indexed as `x * 16 + z`.
    #[must_use]
    pub fn get_heightmap_by_kind(&self, kind: HeightmapKind) -> Vec<i32> {
        let mut out = vec![0i32; 256];
        // SAFETY: `out` holds the 256 values the host writes.
        let count = unsafe { sys::get_heightmap_by_kind(kind as i32, out.as_mut_ptr()) };
        out.truncate(count);
        out
    }

    /// Block state IDs in `min_y..=max_y` at `(x, z)`. Empty when the range is taller than the
    /// chunk.
    #[must_use]
    pub fn get_column_blocks(&self, x: u8, z: u8, min_y: i32, max_y: i32) -> Vec<BlockStateId> {
        let requested = usize::try_from(i64::from(max_y) - i64::from(min_y) + 1).unwrap_or(0);
        let mut out = vec![0; requested.min(self.get_height() as usize)];
        // SAFETY: the host writes at most `out.len()` values into `out`.
        let count =
            unsafe { sys::get_column_blocks(x, z, min_y, max_y, out.as_mut_ptr(), out.len()) };
        out.truncate(count);
        out
    }

    /// Writes block state IDs starting at `(x, min_y, z)` going upward.
    pub fn set_column_blocks(&self, x: u8, z: u8, min_y: i32, states: &[BlockStateId]) {
        sys::set_column_blocks(x, z, min_y, states.as_ptr(), states.len());
    }

    /// Writes a batch of blocks into the center chunk.
    pub fn set_blocks_batch(&self, blocks: &[BlockEntry]) {
        sys::set_blocks_batch(blocks.as_ptr(), blocks.len());
    }

    /// A 16x16x16 section as 4096 state IDs ordered `local_y * 256 + z * 16 + x`.
    #[must_use]
    pub fn get_section_blocks(&self, section_y: i32) -> Vec<BlockStateId> {
        let mut out = vec![0; 4096];
        // SAFETY: `out` holds the 4096 values the host writes.
        let count = unsafe { sys::get_section_blocks(section_y, out.as_mut_ptr()) };
        out.truncate(count);
        out
    }

    /// Reads a 16x16x16 section into `out` (ordered `local_y * 256 + z * 16 + x`) without
    /// allocating. Returns how many states the host wrote; the rest of `out` is left untouched.
    pub fn read_section_into(&self, section_y: i32, out: &mut [u16; 4096]) -> usize {
        // SAFETY: `out` holds the 4096 values the host writes.
        unsafe { sys::get_section_blocks(section_y, out.as_mut_ptr()) }
    }

    /// Writes a 16x16x16 section of 4096 state IDs ordered `local_y * 256 + z * 16 + x`.
    pub fn set_section_blocks(&self, section_y: i32, states: &[BlockStateId]) {
        sys::set_section_blocks(section_y, states.as_ptr(), states.len());
    }

    pub fn fill_layer(&self, y: i32, state_id: BlockStateId) {
        sys::fill_layer(y, state_id);
    }

    #[expect(clippy::too_many_arguments, reason = "two corners and a state")]
    pub fn fill_cuboid(
        &self,
        min_x: u8,
        min_y: i32,
        min_z: u8,
        max_x: u8,
        max_y: i32,
        max_z: u8,
        state_id: BlockStateId,
    ) {
        sys::fill_cuboid(min_x, min_y, min_z, max_x, max_y, max_z, state_id);
    }

    /// Queues a block entity from unnamed Java NBT at `(x, y, z)` in the center chunk.
    pub fn set_block_entity_nbt(&self, x: u8, y: i32, z: u8, nbt: &[u8]) -> Result<(), String> {
        with_error_buffer(|err, err_cap| {
            // SAFETY: the host writes at most `err_cap` bytes into `err`.
            unsafe { sys::set_block_entity_nbt(x, y, z, nbt.as_ptr(), nbt.len(), err, err_cap) }
        })
        .map(drop)
    }

    /// Queues an initial entity to spawn when this chunk finishes generation.
    /// `entity_type` is a namespaced ID (e.g. `"minecraft:villager"` or `"sheep"`) and `nbt` is
    /// optional unnamed Java NBT merged into the entity compound.
    pub fn spawn_initial_entity(
        &self,
        entity_type: &str,
        x: f64,
        y: f64,
        z: f64,
        nbt: Option<&[u8]>,
    ) -> Result<(), String> {
        let (nbt_ptr, nbt_len) = nbt.map_or((std::ptr::null(), 0), |nbt| (nbt.as_ptr(), nbt.len()));
        with_error_buffer(|err, err_cap| {
            // SAFETY: the host writes at most `err_cap` bytes into `err`.
            unsafe {
                sys::spawn_initial_entity(
                    entity_type.as_ptr(),
                    entity_type.len(),
                    x,
                    y,
                    z,
                    nbt_ptr,
                    nbt_len,
                    err,
                    err_cap,
                )
            }
        })
        .map(drop)
    }

    #[must_use]
    pub fn get_biome(&self, x: u8, y: i32, z: u8) -> Option<Biome> {
        Biome::from_id(self.get_biome_id(x, y, z))
    }

    #[must_use]
    pub fn get_biome_id(&self, x: u8, y: i32, z: u8) -> u8 {
        sys::get_biome_id(x, y, z)
    }

    pub fn set_biome(&self, x: u8, y: i32, z: u8, biome: Biome) {
        self.set_biome_id(x, y, z, biome.id());
    }

    /// Sets a raw network biome ID, including custom biomes registered by a plugin.
    pub fn set_biome_id(&self, x: u8, y: i32, z: u8, biome_id: u8) {
        sys::set_biome_id(x, y, z, biome_id);
    }

    pub fn fill_biome(&self, biome: Biome) {
        self.fill_biome_id(biome.id());
    }

    /// Fills the whole chunk with a raw network biome ID (vanilla or custom).
    pub fn fill_biome_id(&self, biome_id: u8) {
        sys::fill_biome_id(biome_id);
    }

    #[must_use]
    pub fn get_biomes_grid(&self) -> Vec<u8> {
        // SAFETY: a zero capacity makes the host only report the length.
        let len = unsafe { sys::get_biomes_grid(std::ptr::null_mut(), 0) };
        let mut out = vec![0u8; len];
        // SAFETY: the host writes at most `out.len()` bytes into `out`.
        unsafe { sys::get_biomes_grid(out.as_mut_ptr(), out.len()) };
        out
    }

    pub fn set_biomes_grid(&self, biomes: &[u8]) {
        sys::set_biomes_grid(biomes.as_ptr(), biomes.len());
    }

    #[must_use]
    pub fn has_neighbor_access(&self) -> bool {
        sys::has_neighbor_access()
    }

    /// Block at `(dx, y, dz)` from the center chunk's origin (`dx`, `dz` in `-16..32`).
    #[must_use]
    pub fn get_neighbor_block(&self, dx: i8, y: i32, dz: i8) -> BlockStateId {
        sys::get_neighbor_block(dx, y, dz)
    }

    /// [`get_top_y_by_kind`](Self::get_top_y_by_kind) at `(dx, dz)` from the center chunk's
    /// origin (`dx`, `dz` in `-16..32`), or `None` outside the region this phase can read.
    #[must_use]
    pub fn get_neighbor_top_y(&self, dx: i8, dz: i8, kind: HeightmapKind) -> Option<i32> {
        let y = sys::get_neighbor_top_y(dx, dz, kind as i32);
        (y != i32::MIN).then_some(y)
    }

    pub fn set_neighbor_block(&self, dx: i8, y: i32, dz: i8, state_id: BlockStateId) {
        sys::set_neighbor_block(dx, y, dz, state_id);
    }

    pub fn set_neighbor_blocks_batch(&self, blocks: &[NeighborBlockEntry]) {
        sys::set_neighbor_blocks_batch(blocks.as_ptr(), blocks.len());
    }

    /// Pastes a vanilla `.nbt` structure template (gzipped or uncompressed) at `(dx, y, dz)`
    /// relative to the center chunk and returns the number of blocks placed.
    pub fn place_structure_nbt(
        &self,
        dx: i32,
        y: i32,
        dz: i32,
        nbt_bytes: &[u8],
        rotation: BlockRotation,
        mirror: BlockMirror,
    ) -> Result<u32, String> {
        with_error_buffer(|err, err_cap| {
            // SAFETY: the host writes at most `err_cap` bytes into `err`.
            unsafe {
                sys::place_structure_nbt(
                    dx,
                    y,
                    dz,
                    nbt_bytes.as_ptr(),
                    nbt_bytes.len(),
                    rotation as i32,
                    mirror as i32,
                    err,
                    err_cap,
                )
            }
        })
    }

    /// [`place_structure_nbt`](Self::place_structure_nbt) with the extra settings of
    /// `placement`.
    pub fn place_structure_nbt_ex(
        &self,
        (dx, y, dz): (i32, i32, i32),
        nbt_bytes: &[u8],
        placement: &StructurePlacement<'_>,
    ) -> Result<u32, String> {
        let flags = u32::from(placement.ignore_air) | u32::from(placement.ignore_entities) << 1;
        with_error_buffer(|err, err_cap| {
            // SAFETY: the host writes at most `err_cap` bytes into `err`.
            unsafe {
                sys::place_structure_nbt_ex(
                    dx,
                    y,
                    dz,
                    nbt_bytes.as_ptr(),
                    nbt_bytes.len(),
                    placement.rotation as i32,
                    placement.mirror as i32,
                    flags,
                    placement.integrity,
                    placement.seed as i64,
                    placement.swaps.as_ptr(),
                    placement.swaps.len(),
                    err,
                    err_cap,
                )
            }
        })
    }

    /// Sets the loot table (e.g. `"minecraft:chests/simple_dungeon"`) of the container at
    /// `(x, y, z)` in the center chunk.
    pub fn set_block_entity_loot_table(
        &self,
        x: u8,
        y: i32,
        z: u8,
        table: &str,
        seed: i64,
    ) -> Result<(), String> {
        with_error_buffer(|err, err_cap| {
            // SAFETY: the host writes at most `err_cap` bytes into `err`.
            unsafe {
                sys::set_block_entity_loot_table(
                    x,
                    y,
                    z,
                    table.as_ptr(),
                    table.len(),
                    seed,
                    err,
                    err_cap,
                )
            }
        })
        .map(drop)
    }
}

struct HostSubscriber {
    next_id: AtomicU64,
}

impl HostSubscriber {
    const fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
        }
    }
}

/// Formats an event as its message followed by `name=value` fields.
struct EventFormatter(String);

impl tracing::field::Visit for EventFormatter {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if !self.0.is_empty() {
            self.0.push(' ');
        }
        let _ = if field.name() == "message" {
            write!(self.0, "{value:?}")
        } else {
            write!(self.0, "{}={value:?}", field.name())
        };
    }
}

impl tracing::Subscriber for HostSubscriber {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _attrs: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut formatter = EventFormatter(String::new());
        event.record(&mut formatter);
        let level = match *event.metadata().level() {
            tracing::Level::TRACE => LogLevel::Trace,
            tracing::Level::DEBUG => LogLevel::Debug,
            tracing::Level::INFO => LogLevel::Info,
            tracing::Level::WARN => LogLevel::Warn,
            tracing::Level::ERROR => LogLevel::Error,
        };
        log(level, &formatter.0);
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

/// Trait implemented by synchronous Wasm worldgen workers.
///
/// Each generation stage has its own defaulted method so workers only override the stages they
/// need. Call `chunk.run_vanilla()` inside any stage to execute vanilla generation for that phase.
///
/// A trap disables the worker for the rest of the session. Running out of fuel only fails that
/// phase of that chunk. Either way, phases with a vanilla generator fall back to it when the
/// worker hadn't run it yet; the others leave the chunk without that phase, and it is saved
/// that way.
#[allow(unused_variables)]
pub trait WorldgenGenerator: 'static {
    /// Constructs a new worker instance for the given world `seed` and `config` bytes.
    fn new(seed: u64, config: &[u8]) -> Self
    where
        Self: Sized;

    /// Assigns biomes across the chunk column.
    fn generate_biomes(&mut self, chunk: &WorldgenChunkBuffer) {}

    /// Generates the basic terrain shape.
    fn generate_noise(&mut self, chunk: &WorldgenChunkBuffer) {}

    /// Applies surface rules such as top layers of grass, sand, and stone.
    fn generate_surface(&mut self, chunk: &WorldgenChunkBuffer) {}

    /// Carves caves and canyons.
    fn generate_carvers(&mut self, chunk: &WorldgenChunkBuffer) {}

    /// Places features and decorations (3x3 neighbor chunk access is available here).
    fn generate_features(&mut self, chunk: &WorldgenChunkBuffer) {}

    /// Optional spawn position override `(x, y, z)`. Return `None` to fall back to vanilla/origin.
    fn find_spawn_position(&mut self) -> Option<(i32, i32, i32)> {
        None
    }

    /// Top solid block this worker generates at `(x, z)`, so vanilla structures land on its
    /// terrain. Return `None` to keep vanilla's estimate.
    fn structure_surface(&mut self, x: i32, z: i32) -> Option<i32> {
        None
    }

    /// Biome this worker gives the block at `(x, y, z)`, for vanilla structure biome checks.
    /// Return `None` to keep the vanilla biome source.
    fn structure_biome(&mut self, x: i32, y: i32, z: i32) -> Option<Biome> {
        None
    }

    /// Raw biome ID for vanilla structure checks, including plugin-registered biomes.
    /// Return `None` to keep the vanilla biome source.
    fn structure_biome_id(&mut self, x: i32, y: i32, z: i32) -> Option<u8> {
        self.structure_biome(x, y, z).map(Biome::id)
    }
}

/// The guest exports behind [`register_worldgen_worker!`].
#[doc(hidden)]
pub mod runtime {
    use super::{HostSubscriber, RefCell, WorldgenChunkBuffer, WorldgenGenerator, WorldgenPhase};
    use std::alloc::Layout;

    thread_local! {
        static WORKER: RefCell<Option<Box<dyn WorldgenGenerator>>> = const { RefCell::new(None) };
    }

    fn with_worker<T>(call: impl FnOnce(&mut dyn WorldgenGenerator) -> Option<T>) -> Option<T> {
        WORKER.with(|cell| cell.borrow_mut().as_deref_mut().and_then(call))
    }

    #[must_use]
    pub fn alloc(size: usize, align: usize) -> *mut u8 {
        match Layout::from_size_align(size, align) {
            // SAFETY: the layout has a non-zero size.
            Ok(layout) if layout.size() > 0 => unsafe { std::alloc::alloc(layout) },
            _ => std::ptr::null_mut(),
        }
    }

    /// # Safety
    ///
    /// `config` must be null with `len == 0`, or a buffer of `len` bytes from `alloc(len, 1)`
    /// that this call takes ownership of.
    pub unsafe fn init<G: WorldgenGenerator>(seed: i64, config: *mut u8, len: usize) {
        let _ = tracing::subscriber::set_global_default(HostSubscriber::new());
        let instance: Box<dyn WorldgenGenerator> = if len == 0 {
            Box::new(G::new(seed.cast_unsigned(), &[]))
        } else {
            // SAFETY: the caller passes a live `len` byte allocation.
            let worker = G::new(seed.cast_unsigned(), unsafe {
                std::slice::from_raw_parts(config, len)
            });
            if let Ok(layout) = Layout::from_size_align(len, 1) {
                // SAFETY: the buffer came from `alloc(len, 1)` and is no longer borrowed.
                unsafe { std::alloc::dealloc(config, layout) };
            }
            Box::new(worker)
        };
        WORKER.with(|cell| *cell.borrow_mut() = Some(instance));
    }

    pub fn generate_phase(phase: i32) {
        let Some(phase) = WorldgenPhase::from_abi(phase) else {
            return;
        };
        let chunk = WorldgenChunkBuffer(());
        with_worker(|worker| {
            match phase {
                WorldgenPhase::Biomes => worker.generate_biomes(&chunk),
                WorldgenPhase::Noise => worker.generate_noise(&chunk),
                WorldgenPhase::Surface => worker.generate_surface(&chunk),
                WorldgenPhase::Carvers => worker.generate_carvers(&chunk),
                WorldgenPhase::Features => worker.generate_features(&chunk),
            }
            Some(())
        });
    }

    /// Static return buffer for `wg_find_spawn_position`.
    /// Each worker instance runs synchronously on a single thread and the host reads the
    /// three `i32`s immediately on return.
    static SPAWN_POSITION: [core::sync::atomic::AtomicI32; 3] = [
        core::sync::atomic::AtomicI32::new(0),
        core::sync::atomic::AtomicI32::new(0),
        core::sync::atomic::AtomicI32::new(0),
    ];

    #[must_use]
    pub fn find_spawn_position() -> *const i32 {
        let Some((x, y, z)) = with_worker(WorldgenGenerator::find_spawn_position) else {
            return core::ptr::null();
        };
        SPAWN_POSITION[0].store(x, core::sync::atomic::Ordering::Relaxed);
        SPAWN_POSITION[1].store(y, core::sync::atomic::Ordering::Relaxed);
        SPAWN_POSITION[2].store(z, core::sync::atomic::Ordering::Relaxed);
        SPAWN_POSITION.as_ptr().cast::<i32>()
    }

    #[must_use]
    pub fn structure_surface(x: i32, z: i32) -> i64 {
        with_worker(|worker| worker.structure_surface(x, z)).map_or(i64::MIN, i64::from)
    }

    #[must_use]
    pub fn structure_biome(x: i32, y: i32, z: i32) -> i32 {
        with_worker(|worker| worker.structure_biome_id(x, y, z)).map_or(-1, i32::from)
    }

    #[cfg(test)]
    mod tests {
        use super::{WORKER, WorldgenGenerator, structure_biome};
        use crate::Biome;

        struct TypedBiomeWorker;

        impl WorldgenGenerator for TypedBiomeWorker {
            fn new(_seed: u64, _config: &[u8]) -> Self {
                Self
            }

            fn structure_biome(&mut self, _x: i32, _y: i32, _z: i32) -> Option<Biome> {
                Some(Biome::Plains)
            }
        }

        struct RawBiomeWorker;

        impl WorldgenGenerator for RawBiomeWorker {
            fn new(_seed: u64, _config: &[u8]) -> Self {
                Self
            }

            fn structure_biome_id(&mut self, x: i32, _y: i32, _z: i32) -> Option<u8> {
                (x == 0).then_some(250)
            }
        }

        #[test]
        fn structure_exports_accept_typed_and_custom_biome_ids() {
            WORKER.with(|worker| *worker.borrow_mut() = Some(Box::new(TypedBiomeWorker)));
            assert_eq!(structure_biome(0, 64, 0), i32::from(Biome::Plains.id()));

            WORKER.with(|worker| *worker.borrow_mut() = Some(Box::new(RawBiomeWorker)));
            assert_eq!(structure_biome(0, 64, 0), 250);
            assert_eq!(structure_biome(1, 64, 0), -1);
        }
    }
}

/// Registers a type as the worldgen worker and exports the `wg_*` functions of the ABI.
///
/// Call it once at the top level of the worker crate with a type that implements
/// [`WorldgenGenerator`]:
///
/// ```rust,ignore
/// register_worldgen_worker!(MyGenerator);
/// ```
#[macro_export]
macro_rules! register_worldgen_worker {
    ($worker_type:ty) => {
        const _: () = {
            #[unsafe(no_mangle)]
            extern "C" fn wg_alloc(size: usize, align: usize) -> *mut u8 {
                $crate::runtime::alloc(size, align)
            }

            #[unsafe(no_mangle)]
            unsafe extern "C" fn wg_init(seed: i64, config: *mut u8, len: usize) {
                // SAFETY: the host passes a buffer from `wg_alloc(len, 1)`, or null and 0.
                unsafe { $crate::runtime::init::<$worker_type>(seed, config, len) }
            }

            #[unsafe(no_mangle)]
            extern "C" fn wg_generate_phase(phase: i32) {
                $crate::runtime::generate_phase(phase);
            }

            #[unsafe(no_mangle)]
            extern "C" fn wg_find_spawn_position() -> *const i32 {
                $crate::runtime::find_spawn_position()
            }

            #[unsafe(no_mangle)]
            extern "C" fn wg_structure_surface(x: i32, z: i32) -> i64 {
                $crate::runtime::structure_surface(x, z)
            }

            #[unsafe(no_mangle)]
            extern "C" fn wg_structure_biome(x: i32, y: i32, z: i32) -> i32 {
                $crate::runtime::structure_biome(x, y, z)
            }
        };
    };
}

/// Defines a struct of cached block state IDs resolved once during worker initialization.
///
/// Each field resolves to a `u16` state ID via [`get_default_block_state`] (when no properties are
/// given) or [`resolve_block_state`] (when `[key = "value", ...]` properties are listed).
///
/// ```rust,ignore
/// define_blocks! {
///     pub struct Blocks {
///         stone: "minecraft:stone",
///         oak_log_x: "minecraft:oak_log" [axis = "x"],
///     }
/// }
///
/// let blocks = Blocks::resolve();
/// ```
#[macro_export]
macro_rules! define_blocks {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $(
                $(#[$field_meta:meta])*
                $field:ident : $block:literal $( [ $( $prop:ident = $val:literal ),+ $(,)? ] )?
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        $vis struct $name {
            $(
                $(#[$field_meta])*
                $vis $field: u16,
            )*
        }

        impl $name {
            /// Resolves every block state via the host, logging a warning and falling back to `0`
            /// (air) for any unknown block or property combination.
            #[allow(dead_code)]
            #[must_use]
            $vis fn resolve() -> Self {
                Self {
                    $(
                        $field: $crate::define_blocks!(@resolve_or_warn $block $( [ $( $prop = $val ),+ ] )?),
                    )*
                }
            }

            /// Resolves every block state via the host.
            ///
            /// # Errors
            ///
            /// Returns the registry name of the first block that failed to resolve.
            #[allow(dead_code)]
            $vis fn try_resolve() -> ::core::result::Result<Self, &'static str> {
                ::core::result::Result::Ok(Self {
                    $(
                        $field: $crate::define_blocks!(@resolve $block $( [ $( $prop = $val ),+ ] )?)
                            .ok_or($block)?,
                    )*
                })
            }
        }
    };
    (@resolve $block:literal) => {
        $crate::get_default_block_state($block)
    };
    (@resolve $block:literal [ $( $prop:ident = $val:literal ),+ ]) => {
        $crate::resolve_block_state($block, &[ $( (stringify!($prop), $val) ),+ ])
    };
    (@resolve_or_warn $block:literal) => {
        $crate::get_default_block_state($block).unwrap_or_else(|| {
            $crate::tracing::warn!("failed to resolve block state: {}", $block);
            0
        })
    };
    (@resolve_or_warn $block:literal [ $( $prop:ident = $val:literal ),+ ]) => {
        $crate::resolve_block_state($block, &[ $( (stringify!($prop), $val) ),+ ])
            .unwrap_or_else(|| {
                $crate::tracing::warn!(
                    "failed to resolve block state: {} {:?}",
                    $block,
                    &[ $( (stringify!($prop), $val) ),+ ],
                );
                0
            })
    };
}

#[cfg(test)]
mod define_blocks_compile_check {
    // Shadow `Result` to verify macro hygiene inside `try_resolve`.
    #[allow(dead_code)]
    type Result<T> = ::core::result::Result<T, ()>;

    define_blocks! {
        struct SampleBlocks {
            stone: "minecraft:stone",
            oak_log_x: "minecraft:oak_log" [axis = "x"],
            top_slab: "minecraft:oak_slab" [type = "top", waterlogged = "false"],
        }
    }
}
