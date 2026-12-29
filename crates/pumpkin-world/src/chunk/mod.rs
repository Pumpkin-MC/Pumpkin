use crate::chunk::format::LightContainer;
use crate::generation::section_coords;
use crate::tick::scheduler::ChunkTickScheduler;
use palette::{BiomePalette, BlockPalette, has_random_ticking_fluid};
use pumpkin_data::block_properties::{blocks_movement, has_random_ticks, is_air};
use pumpkin_data::chunk::ChunkStatus;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::tag::Block::MINECRAFT_LEAVES;
use pumpkin_data::{Block, BlockState, BlockStateId};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use rustc_hash::{FxHashMap, FxHashSet};

use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use thiserror::Error;

pub mod format;
pub mod io;
pub mod palette;

// TODO
pub const CHUNK_WIDTH: usize = BlockPalette::SIZE;
pub const CHUNK_AREA: usize = CHUNK_WIDTH * CHUNK_WIDTH;
pub const BIOME_VOLUME: usize = BiomePalette::VOLUME;
pub const SUBCHUNK_VOLUME: usize = CHUNK_AREA * CHUNK_WIDTH;

#[derive(Error, Debug)]
pub enum ChunkReadingError {
    #[error("Io error: {0}")]
    IoError(std::io::Error),
    #[error("Invalid header")]
    InvalidHeader,
    #[error("Region is invalid")]
    RegionIsInvalid,
    #[error("Compression error {0}")]
    Compression(CompressionError),
    #[error("Tried to read chunk which does not exist")]
    ChunkNotExist,
    #[error("Failed to parse chunk from bytes: {0}")]
    ParsingError(ChunkParsingError),
}

impl ChunkReadingError {
    #[must_use]
    /// The chunk was saved in a version this build can't read, so it must stay untouched.
    pub const fn is_unsupported_version(&self) -> bool {
        matches!(
            self,
            Self::ParsingError(
                ChunkParsingError::UnsupportedDataVersion(_)
                    | ChunkParsingError::UnsupportedPumpVersion(_)
            )
        )
    }
}

#[derive(Error, Debug)]
pub enum ChunkWritingError {
    #[error("Io error: {0}")]
    IoError(std::io::Error),
    #[error("Compression error {0}")]
    Compression(CompressionError),
    #[error("Chunk serializing error: {0}")]
    ChunkSerializingError(String),
}

#[derive(Error, Debug)]
pub enum CompressionError {
    #[error("Compression scheme not recognised")]
    UnknownCompression,
    #[error("Error while working with zlib compression: {0}")]
    ZlibError(std::io::Error),
    #[error("Error while working with Gzip compression: {0}")]
    GZipError(std::io::Error),
    #[error("Error while working with LZ4 compression: {0}")]
    LZ4Error(std::io::Error),
    #[error("Error while working with zstd compression: {0}")]
    ZstdError(std::io::Error),
}

/// Cached structure and piece bounding boxes for structures with `spawn_overrides` intersecting a chunk.
#[derive(Clone, Debug)]
pub struct ChunkStructureBounds {
    pub structure: pumpkin_data::structures::StructureKeys,
    pub bounding_box: pumpkin_util::math::block_box::BlockBox,
    pub pieces: Box<[pumpkin_util::math::block_box::BlockBox]>,
}

impl ChunkStructureBounds {
    #[must_use]
    pub fn from_collectors<'a>(
        chunk_x: i32,
        chunk_z: i32,
        collectors: impl IntoIterator<
            Item = (
                pumpkin_data::structures::StructureKeys,
                &'a std::sync::Mutex<
                    crate::generation::structure::structures::StructurePiecesCollector,
                >,
            ),
        >,
    ) -> Box<[Self]> {
        let start_x = crate::generation::positions::chunk_pos::start_block_x(chunk_x);
        let start_z = crate::generation::positions::chunk_pos::start_block_z(chunk_z);
        let end_x = start_x + 15;
        let end_z = start_z + 15;

        let mut result: Vec<Self> = Vec::new();
        for (structure, collector) in collectors {
            if pumpkin_data::structures::Structure::get(&structure)
                .spawn_overrides
                .is_empty()
            {
                continue;
            }
            let mut guard = collector
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.pieces.is_empty() {
                continue;
            }
            let bounding_box = guard.get_adjusted_bounding_box(&structure);
            if bounding_box.max.x < start_x
                || bounding_box.min.x > end_x
                || bounding_box.max.z < start_z
                || bounding_box.min.z > end_z
            {
                continue;
            }
            if result.iter().any(|existing| {
                existing.structure == structure && existing.bounding_box == bounding_box
            }) {
                continue;
            }
            let pieces: Box<[pumpkin_util::math::block_box::BlockBox]> = guard
                .pieces
                .iter()
                .map(|p| p.bounding_box())
                .filter(|b| {
                    b.max.x >= start_x && b.min.x <= end_x && b.max.z >= start_z && b.min.z <= end_z
                })
                .collect();
            result.push(Self {
                structure,
                bounding_box,
                pieces,
            });
        }
        result.into_boxed_slice()
    }
}

pub type StructureSpawnCache = arc_swap::ArcSwapOption<StructureSpawnBounds>;

pub struct StructureSpawnBounds {
    // Generated bounds describe actual pieces. Reconstructed bounds depend on the active generator.
    pub(crate) source: Option<std::sync::Weak<crate::generation::generator::WorldGenerator>>,
    pub(crate) bounds: Box<[ChunkStructureBounds]>,
}

// Clone here cause we want to clone a snapshot of the chunk so we don't block writing for too long
pub struct ChunkData {
    pub section: ChunkSections,
    /// See `https://minecraft.wiki/w/Heightmap` for more info
    pub heightmap: std::sync::Mutex<ChunkHeightmaps>,
    pub x: i32,
    pub z: i32,
    pub block_ticks: ChunkTickScheduler<&'static Block>,
    pub fluid_ticks: ChunkTickScheduler<&'static Fluid>,
    /// Incremented under the pending block entities lock when new live snapshots are installed.
    pub block_entity_snapshot_revision: AtomicU64,
    pub pending_block_entities: std::sync::Mutex<FxHashMap<BlockPos, NbtCompound>>,
    // Shared with proto-chunk rebuilds so relighting cannot replay consumed spawns.
    pub(crate) generation_entities:
        Arc<std::sync::Mutex<crate::generation::entity::GenerationBatch>>,
    pub light_engine: std::sync::Mutex<ChunkLight>,
    pub light_populated: AtomicBool,
    pub status: ChunkStatus,
    pub blending_data: Option<crate::generation::blender::blending_data::BlendingData>,
    pub dirty: AtomicBool,
    pub inhabited_time: AtomicU64,
    pub custom_data: std::sync::Mutex<NbtCompound>,
    pub sky_light_height_cache: std::sync::atomic::AtomicU32,
    /// Root tags this server does not model, kept verbatim so a save does not
    /// strip them. A vanilla chunk carries `structures`, `PostProcessing`,
    /// `carving_mask` and others; writing the chunk back without them loses
    /// map data that nothing here can regenerate.
    pub preserved_tags: std::sync::Mutex<NbtCompound>,
    pub structure_spawn_bounds: StructureSpawnCache,
}

#[derive(Default)]
pub struct ChunkEntityData {
    /// Chunk X
    pub x: i32,
    /// Chunk Z
    pub z: i32,
    pub data: std::sync::Mutex<Vec<NbtCompound>>,
    /// Set once all saved entities have been registered in the world.
    pub live: AtomicBool,
    /// Prevents unloading or eviction while the world registers the entities.
    pub activation_lock: Arc<tokio::sync::Mutex<()>>,
    /// Changes after registration so a save can detect an outdated snapshot.
    pub activation_revision: AtomicU64,
    /// Serialized with the records under the data lock, even if every mob has since left.
    pub(crate) applied_generation: AtomicU64,
    /// The first save must include the original records alongside their batch ID.
    pub(crate) generation_pending_sync: AtomicBool,

    pub dirty: AtomicBool,
}

impl ChunkEntityData {
    /// Publish the records and their batch ID together so a save sees both or neither.
    pub fn finish_generation(&self, batch: u64, records: Vec<NbtCompound>) {
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        data.extend(records);
        self.dirty.store(true, std::sync::atomic::Ordering::Release);
        self.applied_generation
            .store(batch, std::sync::atomic::Ordering::Release);
        self.generation_pending_sync.store(true, Ordering::Release);
    }

    /// Returns the revision published after all entities in this chunk were registered.
    #[must_use]
    pub fn live_revision(&self) -> Option<u64> {
        self.live
            .load(std::sync::atomic::Ordering::Acquire)
            .then(|| {
                self.activation_revision
                    .load(std::sync::atomic::Ordering::Acquire)
            })
    }
}

/// Represents pure block data for a chunk.
/// Subchunks are vertical portions of a chunk. They are 16 blocks tall.
/// There are currently 24 subchunks per chunk.
///
/// A chunk can be:
/// - Subchunks: 24 separate subchunks are stored.
pub struct ChunkSections {
    pub count: usize,
    pub block_sections: RwLock<Box<[BlockPalette]>>,
    pub random_tick_sections: RwLock<Option<Box<[RandomTickSectionCache]>>>,
    pub randomly_ticking_mask: RandomTickMask,
    pub biome_sections: RwLock<Box<[BiomePalette]>>,
    pub min_y: i32,
    block_entity_records_checked: AtomicBool,
}

#[derive(Default, Clone, Copy)]
pub struct RandomTickSectionCache {
    pub random_ticking_block_count: u16,
    pub random_ticking_fluid_count: u16,
}

impl RandomTickSectionCache {
    #[must_use]
    pub const fn is_randomly_ticking(&self) -> bool {
        self.random_ticking_block_count > 0 || self.random_ticking_fluid_count > 0
    }
}

/// Most sections a chunk can have: vanilla dimension types allow a height of up to 4064 blocks (254 sections).
pub const MAX_CHUNK_SECTIONS: usize = 256;
const RANDOM_TICK_MASK_WORDS: usize = MAX_CHUNK_SECTIONS / 64;

/// Plain bits of a [`RandomTickMask`], one bit per section index.
pub type RandomTickMaskBits = [u64; RANDOM_TICK_MASK_WORDS];

/// One bit per section that holds at least one randomly ticking block or fluid.
///
/// Covers every section index vanilla allows (up to 256), so tall datapack dimensions cannot overflow
/// the shift the way a single `u32` would.
#[derive(Default)]
pub struct RandomTickMask([AtomicU64; RANDOM_TICK_MASK_WORDS]);

impl RandomTickMask {
    #[must_use]
    pub fn from_bits(bits: RandomTickMaskBits) -> Self {
        Self(bits.map(AtomicU64::new))
    }

    /// Sets or clears the bit of `section_index`. Indices past [`MAX_CHUNK_SECTIONS`] are ignored.
    pub fn set(&self, section_index: usize, ticking: bool) {
        let Some(word) = self.0.get(section_index / 64) else {
            debug_assert!(
                false,
                "section index {section_index} exceeds MAX_CHUNK_SECTIONS"
            );
            return;
        };
        let bit = 1u64 << (section_index % 64);
        if ticking {
            word.fetch_or(bit, Ordering::Relaxed);
        } else {
            word.fetch_and(!bit, Ordering::Relaxed);
        }
    }

    #[must_use]
    pub fn contains(&self, section_index: usize) -> bool {
        self.0
            .get(section_index / 64)
            .is_some_and(|word| word.load(Ordering::Relaxed) & (1u64 << (section_index % 64)) != 0)
    }

    #[must_use]
    pub fn load(&self) -> RandomTickMaskBits {
        std::array::from_fn(|i| self.0[i].load(Ordering::Relaxed))
    }
}

/// Section indices whose bit is set, in ascending order.
pub fn iter_random_tick_sections(bits: RandomTickMaskBits) -> impl Iterator<Item = usize> {
    bits.into_iter()
        .enumerate()
        .flat_map(|(word_index, mut word)| {
            std::iter::from_fn(move || {
                if word == 0 {
                    return None;
                }
                let bit = word.trailing_zeros() as usize;
                word &= word - 1;
                Some(word_index * 64 + bit)
            })
        })
}

impl ChunkSections {
    #[cfg(test)]
    #[must_use]
    pub fn dump_blocks(&self) -> Vec<BlockStateId> {
        self.block_sections
            .read()
            .unwrap()
            .iter()
            .flat_map(|section| section.iter())
            .collect()
    }

    #[cfg(test)]
    #[must_use]
    pub fn dump_biomes(&self) -> Vec<u8> {
        self.biome_sections
            .read()
            .unwrap()
            .iter()
            .flat_map(|section| section.iter())
            .collect()
    }
}

#[derive(Default, Clone)]
pub struct ChunkLight {
    pub sky_light: Box<[LightContainer]>,
    pub block_light: Box<[LightContainer]>,
}

#[derive(Debug, Clone, Copy)]
pub enum ChunkHeightmapType {
    WorldSurface = 0,
    MotionBlocking = 1,
    MotionBlockingNoLeaves = 2,
}
impl TryFrom<usize> for ChunkHeightmapType {
    type Error = &'static str;

    fn try_from(value: usize) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::WorldSurface),
            1 => Ok(Self::MotionBlocking),
            2 => Ok(Self::MotionBlockingNoLeaves),
            _ => Err("Invalid usize value for ChunkHeightmapType. The value should be 0~2."),
        }
    }
}

impl ChunkHeightmapType {
    pub const ALL: [Self; 3] = [
        Self::WorldSurface,
        Self::MotionBlocking,
        Self::MotionBlockingNoLeaves,
    ];

    #[must_use]
    pub fn is_opaque(&self, block_state: &BlockState) -> bool {
        let block = block_state.id.to_block_id();
        match self {
            Self::WorldSurface => !block_state.is_air(),
            Self::MotionBlocking => blocks_movement(block_state, block) || block_state.is_liquid(),
            Self::MotionBlockingNoLeaves => {
                (blocks_movement(block_state, block) || block_state.is_liquid())
                    && !block.has_tag(MINECRAFT_LEAVES)
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChunkHeightmaps {
    pub world_surface: Option<Box<[i64]>>,
    pub motion_blocking: Option<Box<[i64]>>,
    pub motion_blocking_no_leaves: Option<Box<[i64]>>,
}

impl ChunkHeightmaps {
    /// Longs a heightmap occupies: 256 columns of 9 bits, 7 columns per long.
    pub const LONGS: usize = 37;

    pub fn set(&mut self, heightmap: ChunkHeightmapType, x: i32, z: i32, height: i32, min_y: i32) {
        let data = match heightmap {
            ChunkHeightmapType::WorldSurface => &mut self.world_surface,
            ChunkHeightmapType::MotionBlocking => &mut self.motion_blocking,
            ChunkHeightmapType::MotionBlockingNoLeaves => &mut self.motion_blocking_no_leaves,
        };

        let data = data.get_or_insert_with(|| vec![0; Self::LONGS].into_boxed_slice());

        let local_x = (x & 15) as usize;
        let local_z = (z & 15) as usize;
        let column_idx = local_z * 16 + local_x;

        // In Minecraft 1.16+, height is stored as (y - min_y + 1). 0 means below min_y.
        // It uses 9 bits per value, packed such that they do not cross u64 boundaries.
        // 64 / 9 = 7 values per u64.
        let val = (height - min_y + 1).max(0) as u64;

        let array_idx = column_idx / 7;
        let shift = (column_idx % 7) * 9;

        let mask = 0x1FFu64 << shift;

        let mut current = data[array_idx] as u64;
        current = (current & !mask) | ((val & 0x1FF) << shift);
        data[array_idx] = current as i64;
    }

    #[must_use]
    pub fn get(&self, heightmap: ChunkHeightmapType, x: i32, z: i32, min_y: i32) -> i32 {
        let data = match heightmap {
            ChunkHeightmapType::WorldSurface => &self.world_surface,
            ChunkHeightmapType::MotionBlocking => &self.motion_blocking,
            ChunkHeightmapType::MotionBlockingNoLeaves => &self.motion_blocking_no_leaves,
        };

        let Some(data) = data else {
            return min_y - 1;
        };

        let local_x = (x & 15) as usize;
        let local_z = (z & 15) as usize;
        let column_idx = local_z * 16 + local_x;

        let array_idx = column_idx / 7;
        let shift = (column_idx % 7) * 9;

        let current = data[array_idx] as u64;
        let val = (current >> shift) & 0x1FF;

        (val as i32) + min_y - 1
    }

    /// Whether both hold the same height in every column of every map. A missing map
    /// reads as all columns empty, so it equals an all-empty one.
    #[must_use]
    pub fn same_columns(&self, other: &Self, min_y: i32) -> bool {
        ChunkHeightmapType::ALL.iter().all(|&hm_type| {
            (0..16).all(|x| {
                (0..16).all(|z| self.get(hm_type, x, z, min_y) == other.get(hm_type, x, z, min_y))
            })
        })
    }

    /// Applies a block change to every heightmap in a single downward walk.
    ///
    /// Each map settles on its own predicate, so one walk reads and unpacks a column block
    /// once instead of once per map.
    pub fn update_all<F>(
        &mut self,
        local_x: i32,
        local_y: i32,
        local_z: i32,
        block_state: &BlockState,
        min_y: i32,
        get_block: F,
    ) where
        F: Fn(i32) -> &'static BlockState,
    {
        let mut searching = [None; ChunkHeightmapType::ALL.len()];
        let mut remaining = 0usize;

        for &heightmap_type in &ChunkHeightmapType::ALL {
            let first_available = self.get(heightmap_type, local_x, local_z, min_y) + 1;
            if local_y <= first_available - 2 {
                continue;
            }

            if heightmap_type.is_opaque(block_state) {
                if local_y >= first_available {
                    self.set(heightmap_type, local_x, local_z, local_y, min_y);
                }
            } else if first_available - 1 == local_y {
                searching[remaining] = Some(heightmap_type);
                remaining += 1;
            }
        }

        if remaining == 0 {
            return;
        }

        let mut open = remaining;
        for y in (min_y..local_y).rev() {
            let state = get_block(y);
            for slot in &mut searching[..remaining] {
                if let Some(heightmap_type) = *slot
                    && heightmap_type.is_opaque(state)
                {
                    self.set(heightmap_type, local_x, local_z, y, min_y);
                    *slot = None;
                    open -= 1;
                }
            }
            if open == 0 {
                return;
            }
        }

        // Nothing opaque below, so whatever is still searching bottoms out.
        for slot in searching[..remaining].iter().flatten() {
            self.set(*slot, local_x, local_z, min_y - 1, min_y);
        }
    }
}

/// The Heightmap for a completely empty chunk
impl Default for ChunkHeightmaps {
    fn default() -> Self {
        Self {
            motion_blocking: None,
            motion_blocking_no_leaves: None,
            world_surface: None,
        }
    }
}

impl ChunkSections {
    #[must_use]
    pub fn build_random_tick_sections_cache(
        block_sections: &[BlockPalette],
    ) -> (Option<Box<[RandomTickSectionCache]>>, RandomTickMaskBits) {
        let mut mask = RandomTickMaskBits::default();
        let mut has_ticks = false;
        let cache = block_sections
            .iter()
            .enumerate()
            .map(|(i, section)| {
                let (random_ticking_block_count, random_ticking_fluid_count) =
                    section.random_ticking_counts();
                if random_ticking_block_count > 0 || random_ticking_fluid_count > 0 {
                    if let Some(word) = mask.get_mut(i / 64) {
                        *word |= 1u64 << (i % 64);
                    }
                    has_ticks = true;
                }
                RandomTickSectionCache {
                    random_ticking_block_count,
                    random_ticking_fluid_count,
                }
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();

        if has_ticks {
            (Some(cache), mask)
        } else {
            (None, RandomTickMaskBits::default())
        }
    }

    #[must_use]
    pub fn new(num_sections: usize, min_y: i32) -> Self {
        let block_sections = vec![BlockPalette::default(); num_sections].into_boxed_slice();
        let (random_tick_sections, randomly_ticking_mask) =
            Self::build_random_tick_sections_cache(&block_sections);
        let biome_sections = vec![BiomePalette::default(); num_sections].into_boxed_slice();

        Self {
            count: num_sections,
            block_sections: RwLock::new(block_sections),
            random_tick_sections: RwLock::new(random_tick_sections),
            randomly_ticking_mask: RandomTickMask::from_bits(randomly_ticking_mask),
            biome_sections: RwLock::new(biome_sections),
            min_y,
            block_entity_records_checked: AtomicBool::new(true),
        }
    }

    #[must_use]
    pub(crate) fn from_palettes(
        block_sections: Box<[BlockPalette]>,
        biome_sections: Box<[BiomePalette]>,
        min_y: i32,
        block_entity_records_checked: bool,
    ) -> Self {
        assert_eq!(
            block_sections.len(),
            biome_sections.len(),
            "block and biome section counts must match"
        );
        let count = block_sections.len();
        let (random_tick_sections, randomly_ticking_mask) =
            Self::build_random_tick_sections_cache(&block_sections);

        Self {
            count,
            block_sections: RwLock::new(block_sections),
            random_tick_sections: RwLock::new(random_tick_sections),
            randomly_ticking_mask: RandomTickMask::from_bits(randomly_ticking_mask),
            biome_sections: RwLock::new(biome_sections),
            min_y,
            block_entity_records_checked: AtomicBool::new(block_entity_records_checked),
        }
    }

    pub(crate) fn block_entity_records_checked(&self) -> bool {
        self.block_entity_records_checked.load(Ordering::Acquire)
    }

    /// Checks whether the absolute height is backed by this chunk's block sections.
    #[must_use]
    pub fn contains_absolute_y(&self, y: i32) -> bool {
        y.checked_sub(self.min_y)
            .and_then(|relative_y| usize::try_from(relative_y).ok())
            .is_some_and(|relative_y| relative_y / BlockPalette::SIZE < self.count)
    }

    #[must_use]
    pub fn get_block_absolute_y(
        &self,
        relative_x: usize,
        y: i32,
        relative_z: usize,
    ) -> Option<BlockStateId> {
        self.read_block_absolute_y(relative_x, y, relative_z, std::convert::identity)
    }

    /// Reads the block while keeping the section locked through the supplied operation.
    pub fn read_block_absolute_y<R>(
        &self,
        relative_x: usize,
        y: i32,
        relative_z: usize,
        read: impl FnOnce(BlockStateId) -> R,
    ) -> Option<R> {
        let relative_y = usize::try_from(y.checked_sub(self.min_y)?).ok()?;
        self.read_relative_block(relative_x, relative_y, relative_z, read)
    }

    pub fn set_block_absolute_y(
        &self,
        relative_x: usize,
        y: i32,
        relative_z: usize,
        block_state_id: BlockStateId,
    ) -> BlockStateId {
        let y = y - self.min_y;
        if y < 0 {
            return Block::AIR.default_state.id;
        }
        let relative_y = y as usize;
        self.set_block_no_heightmap_update(relative_x, relative_y, relative_z, block_state_id)
    }

    #[must_use]
    pub fn get_rough_biome_absolute_y(
        &self,
        relative_x: usize,
        y: i32,
        relative_z: usize,
    ) -> Option<u8> {
        let y = y - self.min_y;
        if y < 0 {
            None
        } else {
            let relative_y = y as usize;
            self.get_noise_biome(
                relative_y / BlockPalette::SIZE,
                relative_x >> 2 & 3,
                relative_y >> 2 & 3,
                relative_z >> 2 & 3,
            )
        }
    }

    /// Reads the biome at world quart coordinates, clamping `quart_y` to this chunk's height
    /// like vanilla `ChunkAccess.getNoiseBiome`.
    #[must_use]
    pub fn get_noise_biome_quart(&self, quart_x: i32, quart_y: i32, quart_z: i32) -> Option<u8> {
        if self.count == 0 {
            return None;
        }
        let min_quart = self.min_y >> 2;
        let max_quart = min_quart + (self.count as i32) * 4 - 1;
        let clamped_y = quart_y.clamp(min_quart, max_quart);
        let rel_quart_y = (clamped_y - min_quart) as usize;
        self.get_noise_biome(
            rel_quart_y / 4,
            (quart_x & 3) as usize,
            rel_quart_y & 3,
            (quart_z & 3) as usize,
        )
    }

    /// Runs `f` with the block sections read guard held once.
    ///
    /// `get_relative_block` takes and releases that guard per block. A caller walking a
    /// whole column pays it per step for one and the same chunk, which for a full-height
    /// scan is a few hundred lock round trips that all protect the same data. Taking the
    /// guard once and indexing inside is the same work minus the lock traffic.
    pub fn with_blocks<R>(&self, f: impl FnOnce(&[BlockPalette]) -> R) -> R {
        let sections = self
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&sections)
    }

    /// Gets the given block in the chunk
    fn get_relative_block(
        &self,
        relative_x: usize,
        relative_y: usize,
        relative_z: usize,
    ) -> Option<BlockStateId> {
        self.read_relative_block(relative_x, relative_y, relative_z, std::convert::identity)
    }

    #[inline]
    fn read_relative_block<R>(
        &self,
        relative_x: usize,
        relative_y: usize,
        relative_z: usize,
        read: impl FnOnce(BlockStateId) -> R,
    ) -> Option<R> {
        debug_assert!(relative_x < BlockPalette::SIZE);
        debug_assert!(relative_z < BlockPalette::SIZE);

        let section_index = relative_y / BlockPalette::SIZE;
        let relative_y = relative_y % BlockPalette::SIZE;
        self.block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(section_index)
            .map(|section| read(section.get(relative_x, relative_y, relative_z)))
    }

    /// Sets the given block in the chunk, returning the old block state ID
    #[inline]
    pub fn set_relative_block(
        &self,
        relative_x: usize,
        relative_y: usize,
        relative_z: usize,
        block_state_id: BlockStateId,
    ) -> BlockStateId {
        self.set_block_no_heightmap_update(relative_x, relative_y, relative_z, block_state_id)
    }

    /// Sets the given block in the chunk, returning the old block
    /// Contrary to `set_block` this does not update the heightmap.
    ///
    /// Only use this if you know you don't need to update the heightmap
    /// or if you manually set the heightmap in `empty_with_heightmap`
    pub fn set_block_no_heightmap_update(
        &self,
        relative_x: usize,
        relative_y: usize,
        relative_z: usize,
        block_state_id: BlockStateId,
    ) -> BlockStateId {
        self.set_block_if_no_heightmap_update(
            relative_x,
            relative_y,
            relative_z,
            block_state_id,
            |_| true,
        )
        .unwrap_or(BlockStateId::AIR)
    }

    /// Like `set_block_no_heightmap_update`, but only sets the block when `condition` accepts
    /// the current state. The check and the write share one lock, so no other write can land
    /// in between. Returns the replaced state, or `None` when nothing was written.
    pub fn set_block_if_no_heightmap_update(
        &self,
        relative_x: usize,
        relative_y: usize,
        relative_z: usize,
        block_state_id: BlockStateId,
        condition: impl FnOnce(BlockStateId) -> bool,
    ) -> Option<BlockStateId> {
        debug_assert!(relative_x < BlockPalette::SIZE);
        debug_assert!(relative_z < BlockPalette::SIZE);

        let section_index = relative_y / BlockPalette::SIZE;
        let relative_y = relative_y % BlockPalette::SIZE;

        // Keep lock order consistent to avoid deadlocks: block sections first, then random-tick cache.
        let mut sections = self
            .block_sections
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut random_tick_sections_guard = self
            .random_tick_sections
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if let Some(section) = sections.get_mut(section_index) {
            if !condition(section.get(relative_x, relative_y, relative_z)) {
                return None;
            }
            let replaced_block_state_id =
                section.set(relative_x, relative_y, relative_z, block_state_id);
            if replaced_block_state_id == block_state_id {
                return Some(replaced_block_state_id);
            }

            if (has_random_ticks(block_state_id) || has_random_ticking_fluid(block_state_id))
                && random_tick_sections_guard.is_none()
            {
                let new_cache =
                    vec![RandomTickSectionCache::default(); self.count].into_boxed_slice();
                *random_tick_sections_guard = Some(new_cache);
            }

            if let Some(random_tick_sections) = random_tick_sections_guard.as_mut() {
                let random_tick_cache = &mut random_tick_sections[section_index];
                if has_random_ticks(replaced_block_state_id) {
                    random_tick_cache.random_ticking_block_count = random_tick_cache
                        .random_ticking_block_count
                        .saturating_sub(1);
                }
                if has_random_ticking_fluid(replaced_block_state_id) {
                    random_tick_cache.random_ticking_fluid_count = random_tick_cache
                        .random_ticking_fluid_count
                        .saturating_sub(1);
                }

                if has_random_ticks(block_state_id) {
                    random_tick_cache.random_ticking_block_count = random_tick_cache
                        .random_ticking_block_count
                        .saturating_add(1);
                }
                if has_random_ticking_fluid(block_state_id) {
                    random_tick_cache.random_ticking_fluid_count = random_tick_cache
                        .random_ticking_fluid_count
                        .saturating_add(1);
                }

                // Update the bitmask
                self.randomly_ticking_mask
                    .set(section_index, random_tick_cache.is_randomly_ticking());
            }

            return Some(replaced_block_state_id);
        }
        None
    }

    pub fn set_relative_biome(
        &self,
        relative_x: usize,
        relative_y: usize,
        relative_z: usize,
        biome_id: u8,
    ) {
        debug_assert!(relative_x < BiomePalette::SIZE);
        debug_assert!(relative_z < BiomePalette::SIZE);

        let section_index = relative_y / BiomePalette::SIZE;
        let relative_y = relative_y % BiomePalette::SIZE;
        if let Some(section) = self
            .biome_sections
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(section_index)
        {
            section.set(relative_x, relative_y, relative_z, biome_id);
        }
    }

    #[must_use]
    pub fn get_noise_biome(
        &self,
        index: usize,
        scale_x: usize,
        scale_y: usize,
        scale_z: usize,
    ) -> Option<u8> {
        debug_assert!(scale_x < BiomePalette::SIZE);
        debug_assert!(scale_z < BiomePalette::SIZE);
        self.biome_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(index)
            .map(|section| section.get(scale_x, scale_y, scale_z))
    }

    #[must_use]
    pub fn get_top_y(&self, relative_x: usize, relative_z: usize, first_y: i32) -> Option<i32> {
        debug_assert!(relative_x < BlockPalette::SIZE);
        debug_assert!(relative_z < BlockPalette::SIZE);

        let mut y = first_y;
        while y >= self.min_y {
            if let Some(block_state_id) = self.get_block_absolute_y(relative_x, y, relative_z)
                && !is_air(block_state_id)
            {
                return Some(y);
            }
            y -= 1;
        }
        None
    }
}

#[must_use]
pub fn block_entity_type_name(state_id: BlockStateId) -> Option<&'static str> {
    use pumpkin_data::tag::{self, Taggable};

    let block = state_id.to_block();
    pumpkin_data::block_properties::BLOCK_ENTITY_TYPES
        .get(usize::from(block.block_entity_type))
        .copied()
        // Beds have a Bedrock block actor even without a Java block entity type.
        .or_else(|| {
            (block == &Block::STRAW_BED || block.has_built_in_tag(&tag::Block::MINECRAFT_BEDS))
                .then_some("bed")
        })
}

impl ChunkData {
    /// Return spawns that still need to be registered. The caller holds the entity
    /// chunk's activation lock, but can release the terrain lock before firing events.
    pub fn pending_generated_entities(
        &self,
        chunk: &ChunkEntityData,
    ) -> Option<(u64, Vec<crate::generation::entity::GeneratedEntity>)> {
        let batch = self
            .generation_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if batch.entities.is_empty()
            || chunk
                .applied_generation
                .load(std::sync::atomic::Ordering::Acquire)
                == batch.id
        {
            return None;
        }
        Some((batch.id, batch.entities.clone()))
    }

    pub(crate) fn clear_generated_entities(&self, saved: u64) {
        let mut batch = self
            .generation_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if batch.id == saved && saved != 0 {
            *batch = crate::generation::entity::GenerationBatch::default();
            self.dirty.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    #[must_use]
    pub fn contains_block_position(&self, pos: BlockPos) -> bool {
        let chunk = pos.chunk_position();
        chunk.x == self.x && chunk.y == self.z && self.section.contains_absolute_y(pos.0.y)
    }

    /// Finds candidate positions for the one-time repair of older chunk saves.
    #[must_use]
    pub fn legacy_block_entity_positions(&self) -> Option<Vec<BlockPos>> {
        if self.section.block_entity_records_checked() {
            return None;
        }

        let origin_x = section_coords::section_to_block(self.x);
        let origin_z = section_coords::section_to_block(self.z);
        let is_block_entity = |state| block_entity_type_name(state).is_some();
        let sections = self
            .section
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut positions = Vec::new();
        for (section_index, palette) in sections.iter().enumerate() {
            if !palette.contains_matching(is_block_entity) {
                continue;
            }
            positions.extend(
                palette
                    .iter()
                    .enumerate()
                    .filter(|(_, state)| is_block_entity(*state))
                    .filter_map(|(index, _)| {
                        let x = origin_x + (index % CHUNK_WIDTH) as i32;
                        let y = self.section.min_y.checked_add(
                            (section_index * CHUNK_WIDTH + index / CHUNK_AREA) as i32,
                        )?;
                        let z = origin_z + (index / CHUNK_WIDTH % CHUNK_WIDTH) as i32;
                        Some(BlockPos::new(x, y, z))
                    }),
            );
        }
        Some(positions)
    }

    /// Marks a legacy chunk checked after any recovered records have been stored.
    pub fn finish_block_entity_recovery(&self) {
        if !self
            .section
            .block_entity_records_checked
            .swap(true, Ordering::AcqRel)
        {
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    #[must_use]
    pub fn empty(x: i32, z: i32) -> Self {
        Self {
            section: ChunkSections::new(24, -64),
            heightmap: std::sync::Mutex::new(ChunkHeightmaps::default()),
            x,
            z,
            block_ticks: ChunkTickScheduler::default(),
            fluid_ticks: ChunkTickScheduler::default(),
            block_entity_snapshot_revision: AtomicU64::new(0),
            pending_block_entities: std::sync::Mutex::new(FxHashMap::default()),
            generation_entities: Arc::default(),
            light_engine: std::sync::Mutex::new(ChunkLight::default()),
            light_populated: std::sync::atomic::AtomicBool::new(false),
            status: ChunkStatus::Full,
            blending_data: None,
            dirty: std::sync::atomic::AtomicBool::new(false),
            inhabited_time: std::sync::atomic::AtomicU64::new(0),
            custom_data: std::sync::Mutex::new(NbtCompound::new()),
            sky_light_height_cache: std::sync::atomic::AtomicU32::new(0),
            preserved_tags: std::sync::Mutex::new(NbtCompound::new()),
            structure_spawn_bounds: arc_swap::ArcSwapOption::empty(),
        }
    }

    #[must_use]
    pub fn empty_sync(x: i32, z: i32) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::empty(x, z))
    }

    /// Returns the replaced block state ID
    pub fn set_block_absolute_y(
        &self,
        relative_x: usize,
        y: i32,
        relative_z: usize,
        block_state_id: BlockStateId,
    ) -> BlockStateId {
        self.set_block_absolute_y_if(relative_x, y, relative_z, block_state_id, |_| true)
            .unwrap_or(Block::AIR.default_state.id)
    }

    /// Sets the block only when `condition` accepts the current state, atomically.
    /// Returns the replaced block state ID, or `None` when nothing was written.
    pub fn set_block_absolute_y_if(
        &self,
        relative_x: usize,
        y: i32,
        relative_z: usize,
        block_state_id: BlockStateId,
        condition: impl FnOnce(BlockStateId) -> bool,
    ) -> Option<BlockStateId> {
        let min_y = self.section.min_y;
        let y_rel = y - min_y;
        if y_rel < 0 {
            return None;
        }
        let relative_y = y_rel as usize;

        let old = self.section.set_block_if_no_heightmap_update(
            relative_x,
            relative_y,
            relative_z,
            block_state_id,
            condition,
        )?;
        if old != block_state_id {
            let state = BlockState::from_id(block_state_id);
            self.update_heightmap(relative_x, relative_y, relative_z, state);
        }
        Some(old)
    }

    /// Sets multiple blocks in the chunk at absolute Y coordinates in a single batch.
    ///
    /// This acquires section write locks and heightmap locks once across all updates,
    /// significantly speeding up bulk block modifications.
    ///
    /// Returns a list of `(relative_x, y, relative_z, replaced_block_state_id)`.
    pub fn set_blocks_batch(
        &self,
        updates: impl IntoIterator<Item = (usize, i32, usize, BlockStateId)>,
    ) -> Vec<(usize, i32, usize, BlockStateId)> {
        let min_y = self.section.min_y;
        let mut results = Vec::new();

        let mut sections = self
            .section
            .block_sections
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut random_tick_sections_guard = self
            .section
            .random_tick_sections
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let mut changed_columns = FxHashSet::default();
        let mut modified = false;

        for (rel_x, y, rel_z, new_state_id) in updates {
            let y_rel = y - min_y;
            if y_rel < 0 {
                continue;
            }
            let rel_y = y_rel as usize;
            let section_index = rel_y / BlockPalette::SIZE;
            let sub_y = rel_y % BlockPalette::SIZE;

            if let Some(section) = sections.get_mut(section_index) {
                let replaced_id = section.set(rel_x, sub_y, rel_z, new_state_id);
                if replaced_id != new_state_id {
                    modified = true;
                    changed_columns.insert((rel_x, rel_z));
                    if (has_random_ticks(new_state_id) || has_random_ticking_fluid(new_state_id))
                        && random_tick_sections_guard.is_none()
                    {
                        let new_cache = vec![RandomTickSectionCache::default(); self.section.count]
                            .into_boxed_slice();
                        *random_tick_sections_guard = Some(new_cache);
                    }

                    if let Some(random_tick_sections) = random_tick_sections_guard.as_mut() {
                        let random_tick_cache = &mut random_tick_sections[section_index];
                        if has_random_ticks(replaced_id) {
                            random_tick_cache.random_ticking_block_count = random_tick_cache
                                .random_ticking_block_count
                                .saturating_sub(1);
                        }
                        if has_random_ticking_fluid(replaced_id) {
                            random_tick_cache.random_ticking_fluid_count = random_tick_cache
                                .random_ticking_fluid_count
                                .saturating_sub(1);
                        }
                        if has_random_ticks(new_state_id) {
                            random_tick_cache.random_ticking_block_count = random_tick_cache
                                .random_ticking_block_count
                                .saturating_add(1);
                        }
                        if has_random_ticking_fluid(new_state_id) {
                            random_tick_cache.random_ticking_fluid_count = random_tick_cache
                                .random_ticking_fluid_count
                                .saturating_add(1);
                        }

                        self.section
                            .randomly_ticking_mask
                            .set(section_index, random_tick_cache.is_randomly_ticking());
                    }
                }
                results.push((rel_x, y, rel_z, replaced_id));
            }
        }

        if modified {
            self.dirty.store(true, std::sync::atomic::Ordering::Relaxed);
        }

        drop(sections);
        drop(random_tick_sections_guard);

        if !changed_columns.is_empty() {
            let mut heightmap = self
                .heightmap
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.scan_heightmap_columns(&mut heightmap, changed_columns);
        }

        results
    }

    fn update_heightmap(
        &self,
        relative_x: usize,
        relative_y: usize,
        relative_z: usize,
        block_state: &BlockState,
    ) {
        let mut heightmap = self
            .heightmap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let min_y = self.section.min_y;
        let x = relative_x as i32;
        let y = relative_y as i32 + min_y;
        let z = relative_z as i32;

        // One sections guard for the walk, instead of one per block read.
        self.section.with_blocks(|sections| {
            heightmap.update_all(x, y, z, block_state, min_y, |y_at| {
                let local_y = (y_at - min_y) as usize;
                let id = sections
                    .get(local_y / BlockPalette::SIZE)
                    .map_or(BlockStateId::AIR, |section| {
                        section.get(relative_x, local_y % BlockPalette::SIZE, relative_z)
                    });
                BlockState::from_id(id)
            });
        });
    }

    /// Gets the given block in the chunk
    #[inline]
    #[must_use]
    pub fn get_relative_block(
        &self,
        relative_x: usize,
        relative_y: usize,
        relative_z: usize,
    ) -> Option<BlockStateId> {
        self.section
            .get_relative_block(relative_x, relative_y, relative_z)
    }

    /// Sets the given block in the chunk
    #[inline]
    pub fn set_relative_block(
        &mut self,
        relative_x: usize,
        relative_y: usize,
        relative_z: usize,
        block_state_id: BlockStateId,
    ) {
        let state = BlockState::from_id(block_state_id);
        self.update_heightmap(relative_x, relative_y, relative_z, state);
        self.section
            .set_relative_block(relative_x, relative_y, relative_z, block_state_id);
    }

    /// Sets the given block in the chunk, returning the old block
    /// Contrary to `set_block` this does not update the heightmap.
    ///
    /// Only use this if you know you don't need to update the heightmap
    /// or if you manually set the heightmap in `empty_with_heightmap`
    #[inline]
    pub fn set_block_no_heightmap_update(
        &mut self,
        relative_x: usize,
        relative_y: usize,
        relative_z: usize,
        block_state_id: BlockStateId,
    ) {
        self.section
            .set_relative_block(relative_x, relative_y, relative_z, block_state_id);
    }

    /// Rebuilds every heightmap from the blocks.
    pub fn calculate_heightmap(&self) -> ChunkHeightmaps {
        let mut heightmaps = ChunkHeightmaps::default();
        self.scan_heightmap_columns(
            &mut heightmaps,
            (0..16).flat_map(|x| (0..16).map(move |z| (x, z))),
        );
        heightmaps
    }

    /// Sets every heightmap of the given columns from their highest matching block.
    fn scan_heightmap_columns(
        &self,
        heightmaps: &mut ChunkHeightmaps,
        columns: impl IntoIterator<Item = (usize, usize)>,
    ) {
        let min_y = self.section.min_y;
        self.section.with_blocks(|sections| {
            // Top down. An all-air section holds no column top, so it is never walked.
            let filled: Vec<(i32, &BlockPalette)> = sections
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, section)| !section.has_only_air())
                .map(|(index, section)| (min_y + (index * BlockPalette::SIZE) as i32, section))
                .collect();

            for (x, z) in columns {
                let mut found = [false; ChunkHeightmapType::ALL.len()];
                'column: for &(base_y, section) in &filled {
                    for y in (0..BlockPalette::SIZE).rev() {
                        let state_id = section.get(x, y, z);
                        if is_air(state_id) {
                            continue;
                        }
                        let state = BlockState::from_id(state_id);
                        for hm_type in ChunkHeightmapType::ALL {
                            let idx = hm_type as usize;
                            if !found[idx] && hm_type.is_opaque(state) {
                                heightmaps.set(
                                    hm_type,
                                    x as i32,
                                    z as i32,
                                    base_y + y as i32,
                                    min_y,
                                );
                                found[idx] = true;
                            }
                        }
                        if found.iter().all(|&f| f) {
                            break 'column;
                        }
                    }
                }
                for hm_type in ChunkHeightmapType::ALL {
                    if !found[hm_type as usize] {
                        heightmaps.set(hm_type, x as i32, z as i32, min_y - 1, min_y);
                    }
                }
            }
        });
    }
}

#[derive(Error, Debug)]
pub enum ChunkParsingError {
    #[error("Failed reading chunk status {0}")]
    FailedReadStatus(pumpkin_nbt::Error),
    #[error("The chunk isn't generated yet")]
    ChunkNotGenerated,
    #[error("Custom biome {0} is not registered")]
    MissingCustomBiome(Box<str>),
    #[error(
        "Unsupported chunk DataVersion {0} (expected {expected} for Minecraft {mc_version}); upgrade the world with Minecraft Optimize World or --forceUpgrade first",
        expected = crate::world_info::MAXIMUM_SUPPORTED_WORLD_DATA_VERSION,
        mc_version = crate::CURRENT_MC_VERSION
    )]
    UnsupportedDataVersion(i32),
    /// Written by a newer Pumpkin; loading must not regenerate and overwrite it.
    #[error(
        "Unsupported Pump chunk version {0} (this build reads up to {max}); it was saved by a newer Pumpkin",
        max = crate::chunk::format::PUMP_CHUNK_VERSION
    )]
    UnsupportedPumpVersion(u8),
    #[error("Error deserializing chunk: {0}")]
    ErrorDeserializingChunk(String),
}

#[derive(Error, Debug)]
pub enum ChunkSerializingError {
    #[error("Error serializing chunk: {0}")]
    ErrorSerializingChunk(#[from] pumpkin_nbt::Error),
    #[error("The name of biome raw ID {0} is too long for Pump")]
    BiomeNameTooLong(u8),
}

#[cfg(test)]
mod tests {
    use super::ChunkSections;
    use crate::chunk::palette::BlockPalette;
    use pumpkin_data::{Block, block_properties::has_random_ticks};

    #[test]
    fn random_tick_mask_covers_sections_past_32() {
        // 254 sections = vanilla's maximum dimension height of 4064 blocks.
        let mut sections = vec![BlockPalette::default(); 254];
        for index in [0, 31, 32, 33, 63, 64, 200, 253] {
            sections[index].set(0, 0, 0, Block::LAVA.default_state.id);
        }

        let (_cache, bits) = ChunkSections::build_random_tick_sections_cache(&sections);
        let ticking: Vec<usize> = super::iter_random_tick_sections(bits).collect();
        assert_eq!(ticking, vec![0, 31, 32, 33, 63, 64, 200, 253]);

        let mask = super::RandomTickMask::from_bits(bits);
        assert!(mask.contains(200));
        assert!(
            !mask.contains(8),
            "section 8 must not alias section 40 or 200"
        );
        mask.set(200, false);
        mask.set(100, true);
        assert!(!mask.contains(200));
        assert_eq!(
            super::iter_random_tick_sections(mask.load()).collect::<Vec<_>>(),
            vec![0, 31, 32, 33, 63, 64, 100, 253]
        );
    }

    #[test]
    fn random_tick_cache_initializes_from_palette_contents() {
        let mut sections = vec![BlockPalette::default(), BlockPalette::default()];
        sections[1].set(0, 0, 0, Block::LAVA.default_state.id);

        let (cache, _mask) = ChunkSections::build_random_tick_sections_cache(&sections);
        let cache = cache.unwrap();
        assert!(!cache[0].is_randomly_ticking());
        assert!(cache[1].random_ticking_fluid_count > 0);
        assert!(cache[1].is_randomly_ticking());
    }

    #[test]
    fn random_tick_cache_updates_on_block_mutation() {
        let min_y = -64;
        let sections = ChunkSections::new(1, min_y);

        assert!(
            sections
                .random_tick_sections
                .read()
                .unwrap()
                .as_ref()
                .is_none_or(|c| !c[0].is_randomly_ticking()),
            "fresh sections should not be randomly ticking"
        );

        let random_block_state = Block::WHEAT.default_state.id;
        assert!(
            has_random_ticks(random_block_state),
            "test requires a known randomly ticking block state"
        );

        sections.set_block_absolute_y(0, min_y, 0, random_block_state);
        {
            let cache = sections.random_tick_sections.read().unwrap();
            let cache = cache.as_ref().unwrap();
            assert_eq!(cache[0].random_ticking_block_count, 1);
            assert_eq!(cache[0].random_ticking_fluid_count, 0);
            assert!(cache[0].is_randomly_ticking());
        };

        sections.set_block_absolute_y(0, min_y, 0, Block::STONE.default_state.id);
        {
            let cache = sections.random_tick_sections.read().unwrap();
            let cache = cache.as_ref().unwrap();
            assert_eq!(cache[0].random_ticking_block_count, 0);
            assert_eq!(cache[0].random_ticking_fluid_count, 0);
            assert!(!cache[0].is_randomly_ticking());
        };

        sections.set_block_absolute_y(0, min_y, 0, Block::LAVA.default_state.id);
        {
            let cache = sections.random_tick_sections.read().unwrap();
            let cache = cache.as_ref().unwrap();
            assert!(cache[0].random_ticking_fluid_count > 0);
            assert!(cache[0].is_randomly_ticking());
        }
    }

    #[test]
    fn placed_blocks_update_only_their_heightmap_column() {
        use super::{ChunkData, ChunkHeightmapType};

        let chunk = ChunkData::empty(0, 0);
        let min_y = chunk.section.min_y;
        let heightmap_types = [
            ChunkHeightmapType::WorldSurface,
            ChunkHeightmapType::MotionBlocking,
            ChunkHeightmapType::MotionBlockingNoLeaves,
        ];

        for (block, y, expected_height) in [
            (&Block::STONE, 64, 64),
            (&Block::STONE, 200, 200),
            (&Block::AIR, 200, 64),
            (&Block::AIR, 64, min_y - 1),
        ] {
            chunk.set_block_absolute_y(3, y, 7, block.default_state.id);
            let heightmap = chunk.heightmap.lock().unwrap();
            for kind in heightmap_types {
                assert_eq!(heightmap.get(kind, 3, 7, min_y), expected_height);
                assert_eq!(heightmap.get(kind, 3, y & 15, min_y), min_y - 1);
            }
        }
    }

    #[test]
    fn heightmap_is_opaque() {
        use crate::chunk::ChunkHeightmapType;

        let air = Block::AIR.default_state;
        let stone = Block::STONE.default_state;
        let leaves = Block::OAK_LEAVES.default_state;
        let water = Block::WATER.default_state;

        // WORLD_SURFACE: Everything except air
        assert!(!ChunkHeightmapType::WorldSurface.is_opaque(air));
        assert!(ChunkHeightmapType::WorldSurface.is_opaque(stone));
        assert!(ChunkHeightmapType::WorldSurface.is_opaque(leaves));
        assert!(ChunkHeightmapType::WorldSurface.is_opaque(water));

        // MOTION_BLOCKING: Blocks movement OR is liquid
        assert!(!ChunkHeightmapType::MotionBlocking.is_opaque(air));
        assert!(ChunkHeightmapType::MotionBlocking.is_opaque(stone));
        assert!(ChunkHeightmapType::MotionBlocking.is_opaque(leaves)); // Leaves block movement
        assert!(ChunkHeightmapType::MotionBlocking.is_opaque(water)); // Water is liquid

        // MOTION_BLOCKING_NO_LEAVES: Blocks movement OR is liquid, but NOT leaves
        assert!(!ChunkHeightmapType::MotionBlockingNoLeaves.is_opaque(air));
        assert!(ChunkHeightmapType::MotionBlockingNoLeaves.is_opaque(stone));
        assert!(!ChunkHeightmapType::MotionBlockingNoLeaves.is_opaque(leaves)); // Excludes leaves
        assert!(ChunkHeightmapType::MotionBlockingNoLeaves.is_opaque(water)); // Water is liquid
    }

    /// An empty column has nothing opaque to find, so every searching map bottoms out.
    #[test]
    fn a_column_with_nothing_below_bottoms_out() {
        use crate::chunk::{ChunkData, ChunkHeightmapType};

        let chunk = ChunkData::empty(0, 0);
        let (x, z) = (1usize, 2usize);
        let min_y = chunk.section.min_y;

        chunk.set_block_absolute_y(x, 40, z, Block::STONE.default_state.id);
        chunk.set_block_absolute_y(x, 40, z, Block::AIR.default_state.id);

        for kind in ChunkHeightmapType::ALL {
            assert_eq!(
                chunk
                    .heightmap
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(kind, x as i32, z as i32, min_y),
                min_y - 1,
                "{kind:?} should report an empty column"
            );
        }
    }

    #[test]
    fn chunk_custom_data() {
        use pumpkin_nbt::tag::NbtTag;

        let chunk = super::ChunkData::empty(0, 0);
        assert!(!chunk.has_custom_data("my_plugin", "test_key"));
        assert_eq!(chunk.get_custom_data("my_plugin", "test_key"), None);

        chunk.set_custom_data(
            "my_plugin",
            "test_key",
            NbtTag::String("hello_pumpkin".into()),
        );
        assert!(chunk.has_custom_data("my_plugin", "test_key"));
        assert_eq!(
            chunk.get_custom_data("my_plugin", "test_key"),
            Some(NbtTag::String("hello_pumpkin".into()))
        );

        chunk.set_custom_data("my_plugin", "number_key", NbtTag::Int(42));
        assert_eq!(
            chunk.get_custom_data("my_plugin", "number_key"),
            Some(NbtTag::Int(42))
        );

        chunk.remove_custom_data("my_plugin", "test_key");
        assert!(!chunk.has_custom_data("my_plugin", "test_key"));
        assert!(chunk.has_custom_data("my_plugin", "number_key"));
    }

    #[test]
    fn get_noise_biome_quart_clamps_y_and_wraps_negative_xz() {
        let chunk = super::ChunkData::empty(-1, -1);
        let min_quart = chunk.section.min_y >> 2;
        let max_quart = min_quart + (chunk.section.count as i32) * 4 - 1;
        {
            let mut biomes = chunk
                .section
                .biome_sections
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            biomes[0].set(3, 0, 3, 7);
            biomes[chunk.section.count - 1].set(3, 3, 3, 19)
        };

        // Negative world quart (-1, _, -1) masks to local quart (3, _, 3) and clamps Y.
        assert_eq!(
            chunk.section.get_noise_biome_quart(-1, min_quart - 10, -1),
            Some(7)
        );
        assert_eq!(
            chunk.section.get_noise_biome_quart(-1, min_quart, -1),
            Some(7)
        );
        assert_eq!(
            chunk.section.get_noise_biome_quart(-1, max_quart, -1),
            Some(19)
        );
        assert_eq!(
            chunk.section.get_noise_biome_quart(-1, max_quart + 10, -1),
            Some(19)
        );
    }
}
