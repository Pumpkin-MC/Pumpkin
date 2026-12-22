use crate::chunk::format::LightContainer;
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

use std::sync::RwLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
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
    pub block_entity_snapshot_revision: AtomicU64,
    pub pending_block_entities: std::sync::Mutex<FxHashMap<BlockPos, NbtCompound>>,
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

pub struct ChunkEntityData {
    /// Chunk X
    pub x: i32,
    /// Chunk Z
    pub z: i32,
    pub data: std::sync::Mutex<Vec<NbtCompound>>,
    /// Whether the live entity list is authoritative. Activation consumes `data`, and
    /// unloading restores the saved records and clears this flag.
    pub live: AtomicBool,

    pub dirty: AtomicBool,
}
/// Bitmask tracking which chunk sections contain randomly ticking blocks or fluids.
/// Supports up to 256 sections (4096 blocks tall, covering the 4064-block Minecraft height limit).
#[derive(Default)]
pub struct RandomlyTickingMask([std::sync::atomic::AtomicU64; 4]);

impl RandomlyTickingMask {
    #[must_use]
    pub const fn new(bits: [u64; 4]) -> Self {
        Self([
            std::sync::atomic::AtomicU64::new(bits[0]),
            std::sync::atomic::AtomicU64::new(bits[1]),
            std::sync::atomic::AtomicU64::new(bits[2]),
            std::sync::atomic::AtomicU64::new(bits[3]),
        ])
    }

    #[inline]
    #[must_use]
    pub fn any(&self) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        (self.0[0].load(Relaxed)
            | self.0[1].load(Relaxed)
            | self.0[2].load(Relaxed)
            | self.0[3].load(Relaxed))
            != 0
    }

    #[inline]
    #[must_use]
    pub fn get(&self, section_index: usize) -> bool {
        let word = section_index >> 6;
        let bit = section_index & 63;
        word < 4 && (self.0[word].load(std::sync::atomic::Ordering::Relaxed) & (1u64 << bit)) != 0
    }

    #[inline]
    pub fn set(&self, section_index: usize, active: bool) {
        let word = section_index >> 6;
        let bit = section_index & 63;
        if word < 4 {
            let mask = 1u64 << bit;
            if active {
                self.0[word].fetch_or(mask, std::sync::atomic::Ordering::Relaxed);
            } else {
                self.0[word].fetch_and(!mask, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
}

impl ChunkEntityData {
    /// Activation publishes entities under the data lock before setting the live flag.
    #[must_use]
    pub fn is_live_for_save(&self) -> bool {
        if self.live.load(std::sync::atomic::Ordering::Acquire) {
            return true;
        }
        let _data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.live.load(std::sync::atomic::Ordering::Acquire)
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

    pub fn with_blocks<T>(&self, f: impl FnOnce(&[BlockPalette]) -> T) -> T {
        let sections = self
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(sections.as_ref())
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
    /// Longs a vanilla heightmap occupies in a 384-block dimension: 256 columns of 9 bits, 7 columns per long.
    pub const LONGS: usize = 37;

    /// Bits per heightmap entry. Vanilla uses `ceil(log2(height + 1))`, which equals the bit width of
    /// a height that is a multiple of 16. A 128-block dimension therefore packs 8 bits per entry in
    /// 32 longs, and a client discards a heightmap whose length differs from that.
    #[must_use]
    pub const fn bits_per_entry(dimension_height: u32) -> usize {
        let bits = dimension_height.bit_width() as usize;
        // Dimension heights are at least 16, so this only guards the division in `longs_for_height`.
        if bits == 0 { 1 } else { bits }
    }

    #[must_use]
    pub const fn longs_for_height(dimension_height: u32) -> usize {
        let values_per_long = 64 / Self::bits_per_entry(dimension_height);
        256usize.div_ceil(values_per_long)
    }

    pub fn set(&mut self, heightmap: ChunkHeightmapType, x: i32, z: i32, height: i32, min_y: i32) {
        self.set_with_height(heightmap, x, z, height, min_y, 384);
    }

    pub fn set_with_height(
        &mut self,
        heightmap: ChunkHeightmapType,
        x: i32,
        z: i32,
        height: i32,
        min_y: i32,
        dimension_height: u32,
    ) {
        let data = match heightmap {
            ChunkHeightmapType::WorldSurface => &mut self.world_surface,
            ChunkHeightmapType::MotionBlocking => &mut self.motion_blocking,
            ChunkHeightmapType::MotionBlockingNoLeaves => &mut self.motion_blocking_no_leaves,
        };
        let bits = Self::bits_per_entry(dimension_height);
        let required_longs = Self::longs_for_height(dimension_height);
        let data = data.get_or_insert_with(|| vec![0; required_longs].into_boxed_slice());
        let values_per_long = 64 / bits;
        let entry_mask = (1u64 << bits) - 1;
        let column_idx = ((z & 15) as usize) * 16 + ((x & 15) as usize);
        let val = (height - min_y + 1).max(0) as u64;
        let array_idx = column_idx / values_per_long;
        let shift = (column_idx % values_per_long) * bits;
        let current =
            (data[array_idx] as u64 & !(entry_mask << shift)) | ((val & entry_mask) << shift);
        data[array_idx] = current as i64;
    }

    #[must_use]
    pub fn get(&self, heightmap: ChunkHeightmapType, x: i32, z: i32, min_y: i32) -> i32 {
        self.get_with_height(heightmap, x, z, min_y, 384)
    }

    #[must_use]
    pub fn get_with_height(
        &self,
        heightmap: ChunkHeightmapType,
        x: i32,
        z: i32,
        min_y: i32,
        dimension_height: u32,
    ) -> i32 {
        let data = match heightmap {
            ChunkHeightmapType::WorldSurface => &self.world_surface,
            ChunkHeightmapType::MotionBlocking => &self.motion_blocking,
            ChunkHeightmapType::MotionBlockingNoLeaves => &self.motion_blocking_no_leaves,
        };
        let Some(data) = data else {
            return min_y - 1;
        };
        let bits = Self::bits_per_entry(dimension_height);
        let values_per_long = 64 / bits;
        let entry_mask = (1u64 << bits) - 1;
        let column_idx = ((z & 15) as usize) * 16 + ((x & 15) as usize);
        let array_idx = column_idx / values_per_long;
        let shift = (column_idx % values_per_long) * bits;
        (((data[array_idx] as u64 >> shift) & entry_mask) as i32) + min_y - 1
    }

    #[expect(clippy::too_many_arguments)]
    pub fn update<F>(
        &mut self,
        heightmap_type: ChunkHeightmapType,
        local_x: i32,
        local_y: i32,
        local_z: i32,
        block_state: &BlockState,
        min_y: i32,
        dimension_height: u32,
        get_block: F,
    ) -> bool
    where
        F: Fn(i32) -> &'static BlockState,
    {
        let first_available =
            self.get_with_height(heightmap_type, local_x, local_z, min_y, dimension_height) + 1;
        if local_y <= first_available - 2 {
            return false;
        }

        if heightmap_type.is_opaque(block_state) {
            if local_y >= first_available {
                self.set_with_height(
                    heightmap_type,
                    local_x,
                    local_z,
                    local_y,
                    min_y,
                    dimension_height,
                );
                return true;
            }
        } else if first_available - 1 == local_y {
            for y in (min_y..local_y).rev() {
                let state = get_block(y);
                if heightmap_type.is_opaque(state) {
                    self.set_with_height(
                        heightmap_type,
                        local_x,
                        local_z,
                        y,
                        min_y,
                        dimension_height,
                    );
                    return true;
                }
            }
            self.set_with_height(
                heightmap_type,
                local_x,
                local_z,
                min_y - 1,
                min_y,
                dimension_height,
            );
            return true;
        }

        false
    }

    #[must_use]
    pub fn same_columns(&self, other: &Self, min_y: i32, dimension_height: u32) -> bool {
        for heightmap in [
            ChunkHeightmapType::WorldSurface,
            ChunkHeightmapType::MotionBlocking,
            ChunkHeightmapType::MotionBlockingNoLeaves,
        ] {
            for x in 0..16i32 {
                for z in 0..16i32 {
                    if self.get_with_height(heightmap, x, z, min_y, dimension_height)
                        != other.get_with_height(heightmap, x, z, min_y, dimension_height)
                    {
                        return false;
                    }
                }
            }
        }
        true
    }

    #[expect(clippy::too_many_arguments)]
    pub fn update_all<F>(
        &mut self,
        local_x: i32,
        local_y: i32,
        local_z: i32,
        block_state: &BlockState,
        min_y: i32,
        dimension_height: u32,
        get_block: F,
    ) -> bool
    where
        F: Fn(i32) -> &'static BlockState,
    {
        let mut changed = false;
        for heightmap in [
            ChunkHeightmapType::WorldSurface,
            ChunkHeightmapType::MotionBlocking,
            ChunkHeightmapType::MotionBlockingNoLeaves,
        ] {
            changed |= self.update(
                heightmap,
                local_x,
                local_y,
                local_z,
                block_state,
                min_y,
                dimension_height,
                &get_block,
            );
        }
        changed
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
        }
    }

    #[must_use]
    pub(crate) fn from_palettes(
        block_sections: Box<[BlockPalette]>,
        biome_sections: Box<[BiomePalette]>,
        min_y: i32,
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
        }
    }

    #[must_use]
    pub fn get_block_absolute_y(
        &self,
        relative_x: usize,
        y: i32,
        relative_z: usize,
    ) -> Option<BlockStateId> {
        let y = y - self.min_y;
        if y < 0 {
            None
        } else {
            let relative_y = y as usize;
            self.get_relative_block(relative_x, relative_y, relative_z)
        }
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

    /// Gets the given block in the chunk
    fn get_relative_block(
        &self,
        relative_x: usize,
        relative_y: usize,
        relative_z: usize,
    ) -> Option<BlockStateId> {
        debug_assert!(relative_x < BlockPalette::SIZE);
        debug_assert!(relative_z < BlockPalette::SIZE);

        let section_index = relative_y / BlockPalette::SIZE;
        let relative_y = relative_y % BlockPalette::SIZE;
        self.block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(section_index)
            .map(|section| section.get(relative_x, relative_y, relative_z))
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

    #[must_use]
    pub fn get_noise_biome_quart(&self, x: i32, y: i32, z: i32) -> Option<u8> {
        let section_count = self
            .biome_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        if section_count == 0 {
            return None;
        }

        let min_quart_y = self.min_y.div_euclid(4);
        let max_quart_y = (self.min_y + section_count as i32 * 16 - 1).div_euclid(4);
        let y = y.clamp(min_quart_y, max_quart_y);
        let relative_y = y - min_quart_y;
        self.get_noise_biome(
            (relative_y.div_euclid(4)) as usize,
            x.rem_euclid(4) as usize,
            relative_y.rem_euclid(4) as usize,
            z.rem_euclid(4) as usize,
        )
    }
}

impl ChunkData {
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
            let highest_non_empty_subchunk = self.get_highest_non_empty_subchunk();
            for (x, z) in changed_columns {
                self.populate_heightmaps(&mut heightmap, highest_non_empty_subchunk, x, z);
            }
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
        let dimension_height = (self.section.count * 16) as u32;
        let x = relative_x as i32;
        let y = relative_y as i32 + min_y;
        let z = relative_z as i32;

        // Hold one section read guard for the shared downward scan across all heightmaps.
        self.section.with_blocks(|sections| {
            heightmap.update_all(x, y, z, block_state, min_y, dimension_height, |y_at| {
                let rel_y = y_at - min_y;
                let id = if rel_y < 0 {
                    BlockStateId::AIR
                } else {
                    let relative_y = rel_y as usize;
                    let section_index = relative_y / BlockPalette::SIZE;
                    let sub_y = relative_y % BlockPalette::SIZE;
                    sections
                        .get(section_index)
                        .map_or(BlockStateId::AIR, |section| {
                            section.get(relative_x, sub_y, relative_z)
                        })
                };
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

    //TODO: Tracking heightmaps update.
    pub fn calculate_heightmap(&self) -> ChunkHeightmaps {
        let highest_non_empty_subchunk = self.get_highest_non_empty_subchunk();
        let mut heightmaps = ChunkHeightmaps::default();

        for x in 0..16 {
            for z in 0..16 {
                self.populate_heightmaps(&mut heightmaps, highest_non_empty_subchunk, x, z);
            }
        }

        // log::info!("WorldSurface:");
        // heightmaps.log_heightmap(ChunkHeightmapType::WorldSurface, self.section.min_y);
        // log::info!("MotionBlocking:");
        // heightmaps.log_heightmap(ChunkHeightmapType::MotionBlocking, self.section.min_y);
        // log::info!("min_y: {}", self.section.min_y);
        heightmaps
    }

    #[inline]
    fn populate_heightmaps(
        &self,
        heightmaps: &mut ChunkHeightmaps,
        start_sub_chunk: usize,
        x: usize,
        z: usize,
    ) {
        let mut has_found = [false, false, false];
        let sections = self
            .section
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        for section_index in (0..=start_sub_chunk).rev() {
            let Some(section) = sections.get(section_index) else {
                continue;
            };
            if section.has_only_air() {
                continue;
            }

            for sub_y in (0..BlockPalette::SIZE).rev() {
                let y = self.section.min_y + section_index as i32 * 16 + sub_y as i32;
                let state_id = section.get(x, sub_y, z);
                let block_state = BlockState::from_id(state_id);

                for hm_type in [
                    ChunkHeightmapType::WorldSurface,
                    ChunkHeightmapType::MotionBlocking,
                    ChunkHeightmapType::MotionBlockingNoLeaves,
                ] {
                    let idx = hm_type as usize;
                    if !has_found[idx] && hm_type.is_opaque(block_state) {
                        heightmaps.set_with_height(
                            hm_type,
                            x as i32,
                            z as i32,
                            y,
                            self.section.min_y,
                            (self.section.count * 16) as u32,
                        );
                        has_found[idx] = true;
                    }
                }

                if has_found.iter().all(|&found| found) {
                    return;
                }
            }
        }

        for (idx, is_set) in has_found.iter().enumerate() {
            if !(*is_set) && let Ok(hm_type) = idx.try_into() {
                heightmaps.set_with_height(
                    hm_type,
                    x as i32,
                    z as i32,
                    self.section.min_y - 1,
                    self.section.min_y,
                    (self.section.count * 16) as u32,
                );
            }
        }
    }

    #[must_use]
    pub fn get_highest_non_empty_subchunk(&self) -> usize {
        self.section
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .enumerate()
            .rev()
            .find(|(_, sub)| !sub.has_only_air())
            .map_or(0, |(idx, _)| idx)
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
    ErrorSerializingChunk(pumpkin_nbt::Error),
    #[error("The name of biome raw ID {0} is too long for Pump")]
    BiomeNameTooLong(u8),
}

impl ChunkReadingError {
    #[must_use]
    pub const fn is_unsupported_data_version(&self) -> bool {
        matches!(
            self,
            Self::ParsingError(ChunkParsingError::UnsupportedDataVersion(_))
        )
    }

    #[must_use]
    pub const fn is_unsupported_chunk_version(&self) -> bool {
        matches!(
            self,
            Self::ParsingError(
                ChunkParsingError::UnsupportedDataVersion(_)
                    | ChunkParsingError::UnsupportedPumpChunkVersion(_)
            )
        )
    }
}

impl ChunkParsingError {
    #[must_use]
    pub const fn is_unsupported_chunk_version(&self) -> bool {
        matches!(
            self,
            Self::UnsupportedDataVersion(_) | Self::UnsupportedPumpChunkVersion(_)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::ChunkSections;
    use crate::chunk::palette::BlockPalette;
    use pumpkin_data::{Block, block_properties::has_random_ticks};

    #[test]
    fn heightmap_packing_matches_vanilla_for_every_dimension_height() {
        // Vanilla packs ceil(log2(height + 1)) bits per entry, 256 columns per map.
        for (height, bits, longs) in [
            (16, 5, 22),
            (128, 8, 32),
            (256, 9, 37),
            (384, 9, 37),
            (512, 10, 43),
            (4064, 12, 52),
        ] {
            assert_eq!(super::ChunkHeightmaps::bits_per_entry(height), bits);
            assert_eq!(super::ChunkHeightmaps::longs_for_height(height), longs);
        }
        assert_eq!(
            super::ChunkHeightmaps::longs_for_height(384),
            super::ChunkHeightmaps::LONGS
        );
    }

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
                assert_eq!(
                    heightmap.get_with_height(kind, 3, 7, min_y, 384),
                    expected_height
                );
                assert_eq!(
                    heightmap.get_with_height(kind, 3, y & 15, min_y, 384),
                    min_y - 1
                );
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
}
