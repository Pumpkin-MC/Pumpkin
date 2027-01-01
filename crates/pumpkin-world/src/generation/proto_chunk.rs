use crate::generation::structure::placement::StructureStartLookup;
use std::sync::{Arc, LazyLock, Mutex};

use pumpkin_data::block_properties::is_air;
use pumpkin_data::chunk::DoublePerlinNoiseParameters;
use pumpkin_data::fluid::{Fluid, FluidState};
use pumpkin_data::structures::{
    Structure, StructureKeys, StructurePlacementType, StructureSet, WeightedEntry,
};
use pumpkin_data::tag::RegistryKey;
use pumpkin_data::{Block, BlockState, block_properties::blocks_movement, chunk::Biome};
use pumpkin_data::{BlockId, BlockStateId, tag};
use pumpkin_util::random::xoroshiro128::XoroshiroSplitter;
use pumpkin_util::random::{RandomImpl, get_large_feature_seed, legacy_rand::LegacyRand};
use pumpkin_util::{
    HeightMap,
    math::{block_box::BlockBox, position::BlockPos, vector3::Vector3},
    random::{RandomGenerator, get_decorator_seed, worldgen_random::WorldgenRandom},
};
use rustc_hash::{FxHashMap, FxHashSet};

use super::{
    GlobalRandomConfig, biome_coords,
    blender::{Blender, BlenderImpl},
    feature::placed_features::PLACED_FEATURES,
    feature_order::select_features,
    noise::router::{
        multi_noise_sampler::MultiNoiseSampler, proto_noise_router::DoublePerlinNoiseBuilder,
        surface_height_sampler::SurfaceHeightEstimateSampler,
    },
    positions::chunk_pos::{start_block_x, start_block_z},
    section_coords,
    surface::{
        MaterialRuleContext, VeinContext, estimate_surface_height, terrain::SurfaceTerrainBuilder,
    },
};
use crate::biome::BiomeSupplier;
use crate::chunk::format::LightContainer;
use crate::chunk::palette::BlockPalette;
use crate::chunk::{ChunkData, ChunkHeightmapType, ChunkHeightmaps, ChunkLight, ChunkSections};
use crate::chunk_system::{StagedChunkEnum, generation_cache::SurfaceBiomeNeighborhood};
use crate::generation::generator::StructureContext;
use crate::generation::height_limit::HeightLimitView;
use crate::generation::noise::aquifer_sampler::{FluidLevel, FluidLevelSamplerImpl};
use crate::generation::noise::perlin::DoublePerlinNoiseSampler;
use crate::generation::noise::router::{
    chunk_noise_router::ChunkVeinRouter,
    density_volume::{DensityBuffer, DensityVolume},
    surface_height_sampler::SurfaceHeightSamplerBuilderOptions,
};
use crate::generation::noise::{CHUNK_DIM, ChunkNoiseGenerator, LAVA_BLOCK, WATER_BLOCK};
use crate::generation::section_coords::section_to_block;
use crate::generation::structure::height_sampler::NoiseHeightSampler;
use crate::generation::structure::lazily_generate_structure;
use crate::generation::structure::placement::should_generate_structure;
use crate::generation::structure::structures::{
    HeightSampler, StructureGeneratorContext, StructureInstance, StructurePiecesCollector,
    create_chunk_random,
};
use crate::generation::surface::rule::CompiledMaterialRule;
use crate::lighting::engine::{BlockLightProvider, SkyLightProvider, proto_light};
use crate::lighting::section_flags::SectionMask;
use crate::{
    chunk::CHUNK_AREA,
    generation::{biome, positions::chunk_pos},
    world::{BlockAccessor, WorldPortalExt},
};
use pumpkin_data::loaded_tags::Ids;
use pumpkin_data::tag::get_tag_ids;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;

use crate::generation::structure::template::BlockPlacer;
use crate::tick::{ScheduledTick, TickPriority};

pub trait GenerationCache: HeightLimitView + BlockAccessor {
    /// A single proto chunk masks world coordinates into its local block array.
    /// Regional caches already route accesses to the owning chunk.
    fn contains_feature_position(&self, _pos: BlockPos) -> bool {
        true
    }

    fn get_center_chunk_mut(&mut self) -> &mut ProtoChunk;
    fn get_center_chunk(&self) -> &ProtoChunk;

    fn get_chunk_mut(&mut self, chunk_x: i32, chunk_z: i32) -> Option<&mut ProtoChunk>;
    fn get_chunk(&self, chunk_x: i32, chunk_z: i32) -> Option<&ProtoChunk>;

    fn try_get_proto_chunk(&self, chunk_x: i32, chunk_z: i32) -> Option<&ProtoChunk>;

    fn get_block_state(&self, pos: &Vector3<i32>) -> BlockStateId;
    fn get_fluid_and_fluid_state(&self, position: &Vector3<i32>) -> (&'static Fluid, FluidState);
    fn get_sky_light_level(&self, pos: &BlockPos) -> u8;
    fn get_block_light_level(&self, pos: &BlockPos) -> u8;
    fn set_block_state(&mut self, pos: &Vector3<i32>, block_state: &BlockState);
    fn schedule_block_tick(&mut self, pos: BlockPos, block: &'static Block) {
        if let Some(chunk) = self.get_chunk_mut(pos.0.x >> 4, pos.0.z >> 4)
            && chunk.contains_feature_position(pos)
        {
            chunk.schedule_block_tick(pos, block);
        }
    }

    fn mark_above_for_post_processing(&mut self, mut pos: BlockPos) {
        let Some(chunk) = self.get_chunk_mut(pos.0.x >> 4, pos.0.z >> 4) else {
            return;
        };
        for _ in 0..2 {
            pos = pos.up();
            if chunk.is_air(&pos.0) {
                break;
            }
            chunk.post_processing.push(pos.as_long());
        }
    }

    fn set_feature_block(&mut self, pos: BlockPos, state: &BlockState) {
        if self.contains_feature_position(pos) {
            GenerationCache::set_block_state(self, &pos.0, state);
            if state.has_block_entity()
                && let Some(chunk) = self.get_chunk_mut(pos.0.x >> 4, pos.0.z >> 4)
                && chunk.get_block_state(&pos.0) == state.id
            {
                chunk.ensure_block_entity(pos, state);
            }
        }
    }

    fn add_block_entity(&mut self, pos: &Vector3<i32>, nbt: NbtCompound);
    fn top_motion_blocking_block_height_exclusive(&self, x: i32, z: i32) -> i32;
    fn top_motion_blocking_block_no_leaves_height_exclusive(&self, x: i32, z: i32) -> i32;
    fn get_top_y(&self, heightmap: &HeightMap, x: i32, z: i32) -> i32;
    fn top_block_height_exclusive(&self, x: i32, z: i32) -> i32;
    fn ocean_floor_height_exclusive(&self, x: i32, z: i32) -> i32;
    fn top_block_wg_height_exclusive(&self, x: i32, z: i32) -> i32 {
        self.get_top_y(&HeightMap::WorldSurfaceWg, x, z)
    }
    fn ocean_floor_wg_height_exclusive(&self, x: i32, z: i32) -> i32 {
        self.get_top_y(&HeightMap::OceanFloorWg, x, z)
    }
    fn is_air(&self, local_pos: &Vector3<i32>) -> bool;
    fn get_biome_for_terrain_gen(&self, x: i32, y: i32, z: i32) -> &'static Biome;
    fn get_blending_data(
        &self,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Option<&crate::generation::blender::blending_data::BlendingData>;
    fn get_sea_level(&self) -> i32 {
        self.get_center_chunk().get_sea_level()
    }
}

const AIR_BLOCK: Block = Block::AIR;

#[derive(Clone)]
pub struct StandardChunkFluidLevelSampler {
    top_fluid: FluidLevel,
    bottom_fluid: FluidLevel,
    bottom_y: i32,
}

impl StandardChunkFluidLevelSampler {
    #[must_use]
    pub fn new(top_fluid: FluidLevel, bottom_fluid: FluidLevel) -> Self {
        let bottom_y = top_fluid
            .max_y_exclusive()
            .min(bottom_fluid.max_y_exclusive());
        Self {
            top_fluid,
            bottom_fluid,
            bottom_y,
        }
    }

    /// Any `y > air_above_y()` is guaranteed to sample `&Block::AIR`.
    #[inline]
    #[must_use]
    pub const fn air_above_y(&self) -> i32 {
        self.top_fluid.max_y_exclusive().saturating_sub(1)
    }
}

impl FluidLevelSamplerImpl for StandardChunkFluidLevelSampler {
    fn get_fluid_level(&self, _x: i32, y: i32, _z: i32) -> &FluidLevel {
        if y < self.bottom_y {
            &self.bottom_fluid
        } else {
            &self.top_fluid
        }
    }
}

const DIMENSION_MIN_Y: i32 = -2032;
const WAY_BELOW_MIN_Y: i32 = DIMENSION_MIN_Y << 4;

pub struct ProtoChunk {
    pub x: i32,
    pub z: i32,
    pub default_block: &'static BlockState,
    pub(crate) world_seed: u64,
    biome_mixer_seed: i64,
    pub(crate) flat_block_map: Vec<BlockStateId>,
    /// Sections holding a light emitting block. Set as blocks are written and never cleared, so
    /// it can name a section that no longer emits, but never miss one that does.
    pub(crate) emitter_sections: SectionMask,
    feature_writes: Option<VanillaFeatureWrites>,
    pub flat_biome_map: Box<[u8]>,
    pub flat_surface_height_map: [i16; CHUNK_AREA],
    pub flat_ocean_floor_height_map: [i16; CHUNK_AREA],
    pub flat_surface_wg_height_map: [i16; CHUNK_AREA],
    pub flat_ocean_floor_wg_height_map: [i16; CHUNK_AREA],
    pub flat_motion_blocking_height_map: [i16; CHUNK_AREA],
    pub flat_motion_blocking_no_leaves_height_map: [i16; CHUNK_AREA],
    pub(crate) structure_starts: FxHashMap<StructureKeys, StructureInstance>,
    pub(crate) structure_references: Vec<(StructureKeys, Arc<Mutex<StructurePiecesCollector>>)>,

    height: u16,
    bottom_y: i8,
    generation_height: u16,
    generation_bottom_y: i8,
    sea_level: i32,
    pub stage: StagedChunkEnum,
    pub light: ChunkLight,
    pub blending_data: Option<crate::generation::blender::blending_data::BlendingData>,
    pub pending_block_entities: Vec<NbtCompound>,
    pending_structure_entities: Vec<NbtCompound>,
    pending_template_entities: Vec<(NbtCompound, bool)>,
    pub block_ticks: Vec<ScheduledTick<&'static Block>>,
    pub(super) post_processing: Vec<i64>,
    pub(crate) entities_generated: bool,
    // Relighting shares this batch with the loaded chunk so consumed spawns cannot be replayed.
    pub(crate) generation_entities: Arc<Mutex<super::entity::GenerationBatch>>,
    pub fluid_ticks: Vec<ScheduledTick<&'static Fluid>>,
    pub sky_light_height: u32,
    /// `PumpkinCustomData` carried through generation so a chunk that is loaded, demoted
    /// to a proto chunk and rebuilt does not silently lose it. Plugins own most of what
    /// lives in here; dropping it is data loss, not a recomputable cache miss.
    pub custom_data: NbtCompound,
    /// Root tags Pumpkin does not model, carried for the same reason as `custom_data`.
    pub preserved_tags: NbtCompound,
    pub(crate) unload_generator: Option<Arc<crate::coordination::GeneratorSnapshot>>,
    pub(crate) surface_height_cache: FxHashMap<u64, i32>,
    pub(crate) aquifer_sampler:
        Option<Box<crate::generation::noise::aquifer_sampler::WorldAquiferSampler>>,
}

/// The chunk state a Wasm phase can change, including any vanilla work it delegates to.
pub struct WorldgenPhaseSnapshot {
    pub(super) sections: Vec<Option<Box<[BlockStateId]>>>,
    biomes: Box<[u8]>,
    heightmaps: [[i16; CHUNK_AREA]; 6],
    stage: StagedChunkEnum,
    block_entity_count: usize,
    entity_count: usize,
    block_tick_count: usize,
    post_processing_count: usize,
    fluid_tick_count: usize,
    vanilla_cache: Option<VanillaPhaseCache>,
}

struct VanillaPhaseCache {
    surface_height_cache: FxHashMap<u64, i32>,
    aquifer_sampler: Option<Box<crate::generation::noise::aquifer_sampler::WorldAquiferSampler>>,
}

/// The effects of completed vanilla decoration on a chunk the guest had already edited.
pub struct VanillaFeatureEdits {
    blocks: Vec<((i32, i32, i32), BlockStateId)>,
    block_entities: Vec<NbtCompound>,
    entities: Vec<NbtCompound>,
    block_ticks: Vec<ScheduledTick<&'static Block>>,
    post_processing: Vec<i64>,
    fluid_ticks: Vec<ScheduledTick<&'static Fluid>>,
    stage: StagedChunkEnum,
}

impl WorldgenPhaseSnapshot {
    /// Makes a checkpoint before a guest first writes to a chunk.
    #[must_use]
    pub fn new(chunk: &ProtoChunk) -> Self {
        Self {
            sections: vec![None; chunk.flat_block_map.len() / BlockPalette::VOLUME],
            biomes: chunk.flat_biome_map.clone(),
            heightmaps: [
                chunk.flat_surface_height_map,
                chunk.flat_ocean_floor_height_map,
                chunk.flat_surface_wg_height_map,
                chunk.flat_ocean_floor_wg_height_map,
                chunk.flat_motion_blocking_height_map,
                chunk.flat_motion_blocking_no_leaves_height_map,
            ],
            stage: chunk.stage,
            block_entity_count: chunk.pending_block_entities.len(),
            entity_count: chunk.pending_structure_entities.len(),
            block_tick_count: chunk.block_ticks.len(),
            post_processing_count: chunk.post_processing.len(),
            fluid_tick_count: chunk.fluid_ticks.len(),
            vanilla_cache: None,
        }
    }

    // New sections only need truncating. Copy existing sections once, on their first edit.
    fn save_section(&mut self, chunk: &ProtoChunk, index: usize) {
        if let Some(saved) = self.sections.get_mut(index)
            && saved.is_none()
        {
            let start = index * BlockPalette::VOLUME;
            *saved = Some(chunk.flat_block_map[start..start + BlockPalette::VOLUME].into());
        }
    }

    pub fn set_block_state(
        &mut self,
        chunk: &mut ProtoChunk,
        x: i32,
        y: i32,
        z: i32,
        state: &BlockState,
    ) {
        let local_y = y - i32::from(chunk.bottom_y());
        self.save_section(chunk, (local_y >> 4) as usize);
        chunk.set_block_state(x, y, z, state);
    }

    /// A delegated vanilla phase can edit any section and consumes the generation caches.
    pub fn before_vanilla(&mut self, chunk: &ProtoChunk) {
        for index in 0..self.sections.len() {
            self.save_section(chunk, index);
        }
        self.vanilla_cache = Some(VanillaPhaseCache {
            surface_height_cache: chunk.surface_height_cache.clone(),
            aquifer_sampler: chunk.aquifer_sampler.clone(),
        });
    }

    /// Records vanilla writes so a trap can discard guest edits without repeating decoration.
    #[must_use]
    pub fn begin_vanilla_features(&self, chunk: &mut ProtoChunk) -> VanillaFeatureCheckpoint {
        let block_entity_count = chunk.pending_block_entities.len();
        chunk.feature_writes = Some(VanillaFeatureWrites {
            guest_block_entities: self.block_entity_count..block_entity_count,
            ..VanillaFeatureWrites::default()
        });
        VanillaFeatureCheckpoint {
            block_entities: block_entity_count,
            entities: chunk.pending_structure_entities.len(),
            block_ticks: chunk.block_ticks.len(),
            post_processing: chunk.post_processing.len(),
            fluid_ticks: chunk.fluid_ticks.len(),
        }
    }

    /// Restores the checkpoint and retains any already completed vanilla decoration.
    pub fn restore(self, chunk: &mut ProtoChunk, vanilla: Option<VanillaFeatureEdits>) {
        chunk
            .flat_block_map
            .truncate(self.sections.len() * BlockPalette::VOLUME);
        for (dest, saved) in chunk
            .flat_block_map
            .as_chunks_mut::<{ BlockPalette::VOLUME }>()
            .0
            .iter_mut()
            .zip(self.sections)
        {
            if let Some(blocks) = saved {
                dest.copy_from_slice(&blocks);
            }
        }
        chunk.flat_biome_map = self.biomes;
        [
            chunk.flat_surface_height_map,
            chunk.flat_ocean_floor_height_map,
            chunk.flat_surface_wg_height_map,
            chunk.flat_ocean_floor_wg_height_map,
            chunk.flat_motion_blocking_height_map,
            chunk.flat_motion_blocking_no_leaves_height_map,
        ] = self.heightmaps;
        chunk.stage = self.stage;
        chunk
            .pending_block_entities
            .truncate(self.block_entity_count);
        chunk.pending_structure_entities.truncate(self.entity_count);
        chunk.block_ticks.truncate(self.block_tick_count);
        chunk.post_processing.truncate(self.post_processing_count);
        chunk.fluid_ticks.truncate(self.fluid_tick_count);
        if let Some(cache) = self.vanilla_cache {
            chunk.surface_height_cache = cache.surface_height_cache;
            chunk.aquifer_sampler = cache.aquifer_sampler;
        }

        if let Some(vanilla) = vanilla {
            if chunk.flat_surface_wg_height_map[0] == i16::MIN {
                chunk.prime_heightmaps();
                chunk.snapshot_wg_heightmaps();
            }
            for ((x, y, z), state) in vanilla.blocks {
                chunk.set_block_state(x, y, z, state.to_state());
            }
            chunk.pending_block_entities.extend(vanilla.block_entities);
            chunk.pending_structure_entities.extend(vanilla.entities);
            chunk.block_ticks.extend(vanilla.block_ticks);
            chunk.post_processing.extend(vanilla.post_processing);
            chunk.fluid_ticks.extend(vanilla.fluid_ticks);
            chunk.stage = vanilla.stage;
        }
    }
}

#[derive(Default)]
struct VanillaFeatureWrites {
    blocks: FxHashSet<(i32, i32, i32)>,
    guest_block_entities: std::ops::Range<usize>,
    // A loot marker can update a block entity the guest had queued before vanilla ran.
    loot_nbt: Vec<(usize, NbtCompound)>,
}

/// Marks the start of vanilla decoration on a chunk that already has uncommitted guest edits.
pub struct VanillaFeatureCheckpoint {
    block_entities: usize,
    entities: usize,
    block_ticks: usize,
    post_processing: usize,
    fluid_ticks: usize,
}

impl VanillaFeatureCheckpoint {
    /// Retains writes made by vanilla, including writes equal to a preceding guest write.
    #[must_use]
    pub fn finish(self, chunk: &mut ProtoChunk) -> VanillaFeatureEdits {
        let writes = chunk.feature_writes.take().unwrap_or_default();
        let mut block_entities = chunk.pending_block_entities[self.block_entities..].to_vec();
        for (offset, (index, nbt)) in writes.loot_nbt.into_iter().enumerate() {
            block_entities.insert(index - self.block_entities + offset, nbt);
        }
        VanillaFeatureEdits {
            blocks: writes
                .blocks
                .into_iter()
                .map(|(x, y, z)| {
                    let state = chunk.get_block_state_raw(x, y - chunk.bottom_y() as i32, z);
                    ((x, y, z), state)
                })
                .collect(),
            block_entities,
            entities: chunk.pending_structure_entities[self.entities..].to_vec(),
            block_ticks: chunk.block_ticks[self.block_ticks..].to_vec(),
            post_processing: chunk.post_processing[self.post_processing..].to_vec(),
            fluid_ticks: chunk.fluid_ticks[self.fluid_ticks..].to_vec(),
            stage: chunk.stage,
        }
    }
}

pub struct TerrainCache {
    pub terrain_builder: SurfaceTerrainBuilder,
    pub surface_noise: DoublePerlinNoiseSampler,
    pub secondary_noise: DoublePerlinNoiseSampler,
}

impl TerrainCache {
    #[must_use]
    pub fn from_random(random_config: &GlobalRandomConfig) -> Self {
        let random = &random_config.base_random_deriver;
        let terrain_builder = SurfaceTerrainBuilder::new(random);
        let surface_noise = DoublePerlinNoiseBuilder::get_noise_sampler(
            &random_config.base_random_deriver,
            random_config.legacy_random_source,
            random_config.seed,
            &DoublePerlinNoiseParameters::SURFACE,
        );
        let secondary_noise = DoublePerlinNoiseBuilder::get_noise_sampler(
            &random_config.base_random_deriver,
            random_config.legacy_random_source,
            random_config.seed,
            &DoublePerlinNoiseParameters::SURFACE_SECONDARY,
        );
        Self {
            terrain_builder,
            surface_noise,
            secondary_noise,
        }
    }
}

impl ProtoChunk {
    #[must_use]
    pub const fn get_sea_level(&self) -> i32 {
        self.sea_level
    }

    #[cfg(test)]
    pub(crate) fn has_structure(&self, key: StructureKeys) -> bool {
        self.structure_starts.contains_key(&key)
            || self.structure_references.iter().any(|(k, _)| *k == key)
    }

    #[must_use]
    pub fn new(x: i32, z: i32, generator: &super::generator::WorldGenerator) -> Self {
        let dimension = generator.dimension();
        let height = dimension.height as u16;
        let bottom_y = dimension.min_y as i8;
        let section_count = (height as usize) / 16;

        let top_y = (dimension.min_y + dimension.height) as u16;
        let (generation_height, generation_bottom_y, sea_level) = match generator {
            super::generator::WorldGenerator::Noise(noise_gen) => {
                let shape = noise_gen.settings.shape.trim_height(bottom_y, top_y);
                (shape.height, shape.min_y, noise_gen.settings.sea_level)
            }
            super::generator::WorldGenerator::Hybrid(hybrid) => {
                hybrid.vanilla.as_deref().map_or_else(
                    || {
                        let sea_level =
                            pumpkin_data::noise_settings::NoiseSettings::from_dimension(dimension)
                                .sea_level;
                        (height, bottom_y, sea_level)
                    },
                    |noise_gen| {
                        let shape = noise_gen.settings.shape.trim_height(bottom_y, top_y);
                        (shape.height, shape.min_y, noise_gen.settings.sea_level)
                    },
                )
            }
            super::generator::WorldGenerator::Flat(_)
            | super::generator::WorldGenerator::Custom(_) => (height, bottom_y, 63),
        };

        let default_block = match generator {
            super::generator::WorldGenerator::Noise(noise_gen) => noise_gen.default_block,
            super::generator::WorldGenerator::Flat(_) => Block::AIR.default_state,
            super::generator::WorldGenerator::Custom(custom_gen) => custom_gen.default_block(),
            super::generator::WorldGenerator::Hybrid(hybrid) => hybrid.default_block(),
        };
        let biome_mixer_seed = match generator {
            super::generator::WorldGenerator::Noise(noise_gen) => noise_gen.biome_mixer_seed,
            super::generator::WorldGenerator::Flat(flat_gen) => {
                crate::biome::hash_seed(flat_gen.seed)
            }
            super::generator::WorldGenerator::Custom(custom_gen) => custom_gen.biome_mixer_seed(),
            super::generator::WorldGenerator::Hybrid(hybrid) => hybrid.biome_mixer_seed(),
        };

        let default_heightmap = [(bottom_y as i16) - 1; CHUNK_AREA];
        let unprimed_wg_heightmap = [i16::MIN; CHUNK_AREA];
        Self {
            x,
            z,
            default_block,
            world_seed: generator.seed(),
            biome_mixer_seed,
            flat_block_map: Vec::new(),
            emitter_sections: SectionMask::default(),
            feature_writes: None,
            flat_biome_map: vec![
                Biome::PLAINS.id;
                biome_coords::from_block(CHUNK_DIM as i32) as usize
                    * biome_coords::from_block(CHUNK_DIM as i32) as usize
                    * biome_coords::from_block(height as i32) as usize
            ]
            .into_boxed_slice(),
            flat_surface_height_map: default_heightmap,
            flat_ocean_floor_height_map: default_heightmap,
            flat_surface_wg_height_map: unprimed_wg_heightmap,
            flat_ocean_floor_wg_height_map: unprimed_wg_heightmap,
            flat_motion_blocking_height_map: default_heightmap,
            flat_motion_blocking_no_leaves_height_map: default_heightmap,
            structure_starts: FxHashMap::default(),
            structure_references: Vec::new(),
            height,
            bottom_y,
            generation_height,
            generation_bottom_y,
            sea_level,
            stage: StagedChunkEnum::Empty,
            light: ChunkLight {
                sky_light: (0..section_count)
                    .map(|_| LightContainer::new_empty(0))
                    .collect(),
                block_light: (0..section_count)
                    .map(|_| LightContainer::new_empty(0))
                    .collect(),
            },
            blending_data: None,
            pending_block_entities: Vec::new(),
            pending_structure_entities: Vec::new(),
            pending_template_entities: Vec::new(),
            block_ticks: Vec::new(),
            post_processing: Vec::new(),
            entities_generated: false,
            generation_entities: Arc::default(),
            fluid_ticks: Vec::new(),
            sky_light_height: 0,
            custom_data: NbtCompound::new(),
            preserved_tags: NbtCompound::new(),
            unload_generator: None,
            surface_height_cache: FxHashMap::default(),
            aquifer_sampler: None,
        }
    }

    pub(crate) const GENERATOR_ID: &str = "PumpkinGeneratorId";
    pub const POST_PROCESSING: &str = "pumpkin:post_processing";

    pub(crate) fn store_generation_metadata(&mut self) {
        if let Some(snapshot) = &self.unload_generator {
            self.preserved_tags
                .put_uuid(Self::GENERATOR_ID, snapshot.id);
        }
        if !self.post_processing.is_empty() {
            self.custom_data.put(
                Self::POST_PROCESSING,
                NbtTag::LongArray(std::mem::take(&mut self.post_processing)),
            );
        }
        // Relighting can lower the saved stage without undoing the spawn pass.
        if self.entities_generated && self.stage < StagedChunkEnum::Spawn {
            self.preserved_tags
                .put_bool("PumpkinEntitiesGenerated", true);
        }
        // Vanilla groups these stages under Terrain. Both disk formats retain extra root tags.
        let stage = match self.stage {
            StagedChunkEnum::Surface => Some("surface"),
            StagedChunkEnum::Carvers => Some("carvers"),
            _ => None,
        };
        if let Some(stage) = stage {
            self.preserved_tags
                .put_string("PumpkinTerrainStage", stage.into());
        }
        let entities = self.take_pending_structure_entities();
        if !entities.is_empty() {
            self.preserved_tags.put_list(
                "entities",
                entities.into_iter().map(NbtTag::Compound).collect(),
            );
        }
    }

    #[must_use]
    pub fn from_chunk_data(
        chunk_data: &ChunkData,
        generator: &super::generator::WorldGenerator,
    ) -> Self {
        let mut proto_chunk = Self::new(chunk_data.x, chunk_data.z, generator);

        proto_chunk.light = chunk_data
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        proto_chunk
            .blending_data
            .clone_from(&chunk_data.blending_data);
        let mut custom_data = chunk_data
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Same lock as the copy, so a quadrant flag cached but not yet persisted isn't lost.
        crate::lighting::SkyLightHeightMigration::persist_locked(chunk_data, &mut custom_data);
        proto_chunk.custom_data = custom_data.clone();
        drop(custom_data);
        proto_chunk.block_ticks = chunk_data.block_ticks.to_vec();
        if let Some(NbtTag::LongArray(positions)) = proto_chunk
            .custom_data
            .child_tags
            .remove(Self::POST_PROCESSING)
        {
            proto_chunk.post_processing = positions;
        }
        proto_chunk.generation_entities = chunk_data.generation_entities.clone();
        proto_chunk.preserved_tags = chunk_data
            .preserved_tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        // Chunks loaded from disk carry their block entities in the chunk data.
        // Keep them so the world can create the block entities when the chunk
        // becomes active, and so saving the chunk again does not drop them.
        proto_chunk.pending_block_entities = chunk_data
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();

        proto_chunk.copy_sections_from(&chunk_data.section);

        let mut saved_stage = StagedChunkEnum::from(chunk_data.status);
        if saved_stage == StagedChunkEnum::Noise {
            saved_stage = match proto_chunk.preserved_tags.get_string("PumpkinTerrainStage") {
                Some("surface") => StagedChunkEnum::Surface,
                Some("carvers") => StagedChunkEnum::Carvers,
                _ => saved_stage,
            };
            proto_chunk
                .preserved_tags
                .child_tags
                .remove("PumpkinTerrainStage");
        }
        if saved_stage < StagedChunkEnum::Spawn
            && let Some(NbtTag::List(entities)) =
                proto_chunk.preserved_tags.child_tags.remove("entities")
        {
            proto_chunk.pending_structure_entities = entities
                .into_iter()
                .filter_map(|tag| match tag {
                    NbtTag::Compound(entity) => Some(entity),
                    _ => None,
                })
                .collect();
        }
        proto_chunk.entities_generated = saved_stage >= StagedChunkEnum::Spawn
            || proto_chunk
                .preserved_tags
                .get_bool("PumpkinEntitiesGenerated")
                .unwrap_or(false);
        proto_chunk
            .preserved_tags
            .child_tags
            .remove("PumpkinEntitiesGenerated");
        // From the carvers on the heightmaps follow the blocks. Stored ones can be stale
        // (older builds wrote them transposed), and the light pass reads them as column tops.
        if saved_stage >= StagedChunkEnum::Carvers {
            proto_chunk.recompute_heightmaps_from_blocks();
        } else {
            proto_chunk.copy_heightmaps_from(&chunk_data.heightmap, chunk_data.section.min_y);
        }
        proto_chunk.stage = saved_stage;
        if (StagedChunkEnum::StructureStart..StagedChunkEnum::Features).contains(&saved_stage) {
            // Structure starts and references are currently transient proto-chunk data.
            // Rebuild them when resuming a partially generated chunk so structures that
            // cross chunk boundaries are not truncated at the unload boundary.
            proto_chunk.stage = StagedChunkEnum::Biomes;
            generator.with_structure_context(|ctx| proto_chunk.set_structure_starts_in(ctx));
            if saved_stage >= StagedChunkEnum::StructureReferences {
                generator
                    .with_structure_context(|ctx| proto_chunk.set_structure_references_in(ctx));
            }
            proto_chunk.stage = saved_stage;
        }
        proto_chunk
    }

    /// Copies block states and biomes of every section below `height`.
    fn copy_sections_from(&mut self, section_data: &ChunkSections) {
        let block_sections_guard = section_data
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let biome_sections_guard = section_data
            .biome_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let height = i32::from(self.height());
        let y_offset = section_data.min_y - i32::from(self.bottom_y());
        for (section_idx, block_palette) in block_sections_guard.iter().enumerate() {
            let section_base_y = section_idx as i32 * 16;

            if section_base_y >= height {
                continue;
            }

            // A new proto chunk is all air, so only other blocks need copying. The heightmaps
            // are restored from the saved ones instead of being updated block by block.
            if !matches!(block_palette, BlockPalette::Homogeneous(id) if *id == BlockStateId::AIR) {
                // Writes bypass set_block_state, so mark emitters here. Over-marking only costs
                // the light pass a scan.
                let emits = block_palette.max_luminance() > 0;
                for x in 0..16 {
                    for y in 0..16 {
                        let local_y = section_base_y + y as i32 + y_offset;
                        if !(0..height).contains(&local_y) {
                            continue;
                        }
                        if emits {
                            self.emitter_sections.set((local_y >> 4) as usize);
                        }
                        for z in 0..16 {
                            let block_state_id = block_palette.get(x, y, z);
                            if block_state_id != BlockStateId::AIR {
                                let index =
                                    Self::local_pos_to_block_index(x as i32, local_y, z as i32);
                                if index >= self.flat_block_map.len() {
                                    self.reserve_block_section(local_y);
                                }
                                self.flat_block_map[index] = block_state_id;
                            }
                        }
                    }
                }
            }

            if let Some(biome_palette) = biome_sections_guard.get(section_idx) {
                for x in 0..4 {
                    for y in 0..4 {
                        for z in 0..4 {
                            let biome_id = biome_palette.get(x, y, z);
                            let biome_y_idx = (section_idx * 4) + y;
                            let index = self.local_biome_pos_to_biome_index(
                                x as i32,
                                biome_y_idx as i32,
                                z as i32,
                            );
                            self.flat_biome_map[index] = biome_id;
                        }
                    }
                }
            }
        }
    }

    /// Copies the stored heightmaps into the flat maps.
    fn copy_heightmaps_from(&mut self, heightmaps: &std::sync::Mutex<ChunkHeightmaps>, min_y: i32) {
        let heightmap_data = heightmaps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let populated_height = (self.flat_block_map.len() / CHUNK_AREA) as i32;
        let bottom_y = i32::from(self.bottom_y());
        for z in 0..16 {
            for x in 0..16 {
                let index = Self::local_position_to_height_map_index(x, z);

                self.flat_motion_blocking_height_map[index] =
                    heightmap_data.get(ChunkHeightmapType::MotionBlocking, x, z, min_y) as i16;
                self.flat_motion_blocking_no_leaves_height_map[index] =
                    heightmap_data.get(ChunkHeightmapType::MotionBlockingNoLeaves, x, z, min_y)
                        as i16;
                let surface_height =
                    heightmap_data.get(ChunkHeightmapType::WorldSurface, x, z, min_y) as i16;
                self.flat_surface_height_map[index] = surface_height;
                self.flat_surface_wg_height_map[index] = surface_height;

                // The ocean floor heightmap is not saved, so take the highest block that
                // blocks movement.
                let ocean_floor = (0..populated_height).rev().find(|&local_y| {
                    let state_id =
                        self.flat_block_map[Self::local_pos_to_block_index(x, local_y, z)];
                    if state_id == BlockStateId::AIR {
                        return false;
                    }
                    let state = state_id.to_state();
                    !state.is_air() && blocks_movement(state, BlockId::from_state_id(state_id))
                });
                if let Some(local_y) = ocean_floor {
                    self.flat_ocean_floor_height_map[index] = (bottom_y + local_y) as i16;
                }
                self.flat_ocean_floor_wg_height_map[index] =
                    self.flat_ocean_floor_height_map[index];
            }
        }
    }

    #[inline]
    #[must_use]
    pub const fn stage_id(&self) -> u8 {
        self.stage as u8
    }

    #[must_use]
    pub const fn height(&self) -> u16 {
        self.height
    }

    #[must_use]
    pub const fn bottom_y(&self) -> i8 {
        self.bottom_y
    }

    #[must_use]
    pub const fn generation_height(&self) -> u16 {
        self.generation_height
    }

    #[must_use]
    pub const fn generation_bottom_y(&self) -> i8 {
        self.generation_bottom_y
    }

    pub fn add_block_entity(&mut self, nbt: NbtCompound) {
        self.pending_block_entities.push(nbt);
    }

    pub(super) fn ensure_block_entity(&mut self, pos: BlockPos, state: &BlockState) {
        let Some(id) =
            crate::generation::structure::template::get_block_entity_id(state.id.to_block().name)
        else {
            return;
        };
        let mut found = false;
        // Delegated decoration must append its own entry after the guest checkpoint.
        if self.feature_writes.is_none() {
            self.pending_block_entities.retain(|nbt| {
                if !Self::entity_at(nbt, pos) {
                    return true;
                }
                let keep = !found && nbt.get_string("id") == Some(id);
                found |= keep;
                keep
            });
        }
        if !found {
            let mut nbt = NbtCompound::new();
            nbt.put_string("id", id.to_owned());
            nbt.put_int("x", pos.0.x);
            nbt.put_int("y", pos.0.y);
            nbt.put_int("z", pos.0.z);
            self.add_block_entity(nbt);
        }
    }

    fn entity_at(nbt: &NbtCompound, pos: BlockPos) -> bool {
        nbt.get_int("x") == Some(pos.0.x)
            && nbt.get_int("y") == Some(pos.0.y)
            && nbt.get_int("z") == Some(pos.0.z)
    }

    /// Sets a generated chest's loot, retaining a vanilla-owned entry if a guest's NBT is undone.
    pub fn set_structure_chest_loot(&mut self, pos: Vector3<i32>, loot: &str, seed: i64) {
        let block_entity_count = self.pending_block_entities.len();
        let chest_nbt = || {
            let mut nbt = NbtCompound::new();
            nbt.put_string("id", "minecraft:chest".to_string());
            nbt.put_int("x", pos.x);
            nbt.put_int("y", pos.y);
            nbt.put_int("z", pos.z);
            nbt.put_string("LootTable", loot.to_string());
            nbt.put_long("LootTableSeed", seed);
            nbt
        };

        if let Some((index, existing)) =
            self.pending_block_entities
                .iter_mut()
                .enumerate()
                .find(|(_, nbt)| {
                    nbt.get_int("x") == Some(pos.x)
                        && nbt.get_int("y") == Some(pos.y)
                        && nbt.get_int("z") == Some(pos.z)
                })
        {
            existing.put_string("LootTable", loot.to_string());
            existing.put_long("LootTableSeed", seed);
            if let Some(writes) = self.feature_writes.as_mut()
                && writes.guest_block_entities.contains(&index)
            {
                writes.loot_nbt.push((block_entity_count, chest_nbt()));
            }
        } else {
            self.add_block_entity(chest_nbt());
        }
    }

    pub fn take_pending_block_entities(&mut self) -> Vec<NbtCompound> {
        // Wasm rollback relies on stable indices until decoration has finished.
        let mut pending = std::mem::take(&mut self.pending_block_entities);
        pending.retain(|nbt| {
            if nbt.get_string("id") != Some("minecraft:potent_sulfur") {
                return true;
            }
            let (Some(x), Some(y), Some(z)) =
                (nbt.get_int("x"), nbt.get_int("y"), nbt.get_int("z"))
            else {
                return false;
            };
            let pos = BlockPos::new(x, y, z);
            self.contains_feature_position(pos)
                && self.get_block_state(&pos.0).to_block_id() == BlockId::POTENT_SULFUR
        });
        pending
    }

    pub fn add_structure_entity(&mut self, nbt: NbtCompound) {
        self.pending_structure_entities.push(nbt);
    }

    pub fn add_template_entity(&mut self, nbt: NbtCompound, finalize: bool) {
        self.pending_template_entities.push((nbt, finalize));
    }

    pub fn take_pending_structure_entities(&mut self) -> Vec<NbtCompound> {
        std::mem::take(&mut self.pending_structure_entities)
    }

    pub fn take_pending_template_entities(&mut self) -> Vec<(NbtCompound, bool)> {
        std::mem::take(&mut self.pending_template_entities)
    }

    pub fn schedule_block_tick(&mut self, position: BlockPos, value: &'static Block) {
        self.block_ticks.push(ScheduledTick {
            delay: 0,
            priority: TickPriority::Normal,
            position,
            value,
        });
    }

    pub fn schedule_fluid_tick(&mut self, x: i32, y: i32, z: i32, fluid: &'static Fluid) {
        self.fluid_ticks.push(ScheduledTick {
            delay: 0,
            priority: TickPriority::Normal,
            position: BlockPos::new(x, y, z),
            value: fluid,
        });
    }

    fn update_height_map_column(
        &mut self,
        hm_index: usize,
        local_x: i32,
        local_y: i32,
        local_z: i32,
        y: i16,
        block_state: &BlockState,
    ) {
        if y < self.flat_ocean_floor_height_map[hm_index]
            .min(self.flat_motion_blocking_no_leaves_height_map[hm_index])
        {
            return;
        }
        let is_not_air = !block_state.is_air();
        let (is_ocean_floor, is_liquid, is_leaves) = if is_not_air {
            let block = BlockId::from_state_id(block_state.id);
            (
                blocks_movement(block_state, block),
                block_state.is_liquid(),
                block.has_tag(tag::Block::MINECRAFT_LEAVES),
            )
        } else {
            (false, false, false)
        };
        let motion_blocking = is_ocean_floor || is_liquid;
        let motion_blocking_no_leaves = motion_blocking && !is_leaves;

        if is_not_air && y > self.flat_surface_height_map[hm_index] {
            self.flat_surface_height_map[hm_index] = y;
        }
        if is_ocean_floor && y > self.flat_ocean_floor_height_map[hm_index] {
            self.flat_ocean_floor_height_map[hm_index] = y;
        }
        if motion_blocking && y > self.flat_motion_blocking_height_map[hm_index] {
            self.flat_motion_blocking_height_map[hm_index] = y;
        }
        if motion_blocking_no_leaves && y > self.flat_motion_blocking_no_leaves_height_map[hm_index]
        {
            self.flat_motion_blocking_no_leaves_height_map[hm_index] = y;
        }

        let mut lower_surface = !is_not_air && y == self.flat_surface_height_map[hm_index];
        let mut lower_ocean = !is_ocean_floor && y == self.flat_ocean_floor_height_map[hm_index];
        let mut lower_mb = !motion_blocking && y == self.flat_motion_blocking_height_map[hm_index];
        let mut lower_mb_no_leaves = !motion_blocking_no_leaves
            && y == self.flat_motion_blocking_no_leaves_height_map[hm_index];

        if lower_surface || lower_ocean || lower_mb || lower_mb_no_leaves {
            let bottom_y = self.bottom_y() as i32;
            let default_y = (bottom_y - 1) as i16;
            if lower_surface {
                self.flat_surface_height_map[hm_index] = default_y;
            }
            if lower_ocean {
                self.flat_ocean_floor_height_map[hm_index] = default_y;
            }
            if lower_mb {
                self.flat_motion_blocking_height_map[hm_index] = default_y;
            }
            if lower_mb_no_leaves {
                self.flat_motion_blocking_no_leaves_height_map[hm_index] = default_y;
            }

            for scan_local_y in (0..local_y).rev() {
                let idx = Self::local_pos_to_block_index(local_x, scan_local_y, local_z);
                let Some(&state_id) = self.flat_block_map.get(idx) else {
                    continue;
                };
                if state_id == BlockStateId::AIR {
                    continue;
                }
                let state = state_id.to_state();
                if state.is_air() {
                    continue;
                }
                let scan_y = (bottom_y + scan_local_y) as i16;
                if lower_surface {
                    self.flat_surface_height_map[hm_index] = scan_y;
                    lower_surface = false;
                }
                let block = BlockId::from_state_id(state_id);
                let bm = blocks_movement(state, block);
                if lower_ocean && bm {
                    self.flat_ocean_floor_height_map[hm_index] = scan_y;
                    lower_ocean = false;
                }
                let mb = bm || state.is_liquid();
                if lower_mb && mb {
                    self.flat_motion_blocking_height_map[hm_index] = scan_y;
                    lower_mb = false;
                }
                if lower_mb_no_leaves && mb && !block.has_tag(tag::Block::MINECRAFT_LEAVES) {
                    self.flat_motion_blocking_no_leaves_height_map[hm_index] = scan_y;
                    lower_mb_no_leaves = false;
                }
                if !(lower_surface || lower_ocean || lower_mb || lower_mb_no_leaves) {
                    break;
                }
            }
        }
    }

    #[must_use]
    pub const fn get_top_y(&self, heightmap: &HeightMap, x: i32, z: i32) -> i32 {
        match heightmap {
            HeightMap::WorldSurfaceWg => self.top_block_wg_height_exclusive(x, z),
            HeightMap::WorldSurface => self.top_block_height_exclusive(x, z),
            HeightMap::OceanFloorWg => self.ocean_floor_wg_height_exclusive(x, z),
            HeightMap::OceanFloor => self.ocean_floor_height_exclusive(x, z),
            HeightMap::MotionBlocking => self.top_motion_blocking_block_height_exclusive(x, z),
            HeightMap::MotionBlockingNoLeaves => {
                self.top_motion_blocking_block_no_leaves_height_exclusive(x, z)
            }
        }
    }

    pub fn prime_heightmaps(&mut self) {
        let bottom_y = self.bottom_y() as i32;
        let max_populated_y = bottom_y + (self.flat_block_map.len() / CHUNK_AREA) as i32 - 1;
        let top_y = (bottom_y + self.height() as i32 - 1).min(max_populated_y);

        for lx in 0..16 {
            for lz in 0..16 {
                let index = Self::local_position_to_height_map_index(lx, lz);
                let prev_surface = self.flat_surface_height_map[index];
                let col_top_y = if prev_surface == i16::MIN {
                    top_y
                } else {
                    (prev_surface as i32).min(top_y)
                };
                self.scan_heightmap_column(index, lx, lz, bottom_y, col_top_y);
            }
        }
    }

    /// Rebuilds every heightmap from the blocks, over the whole stored column. A chunk
    /// loaded from disk can carry stale heightmaps, and can hold blocks above the
    /// previous surface estimate used by `prime_heightmaps`.
    pub fn recompute_heightmaps_from_blocks(&mut self) {
        let bottom_y = self.bottom_y() as i32;
        let top_y = bottom_y + (self.flat_block_map.len() / CHUNK_AREA) as i32 - 1;
        for lx in 0..16 {
            for lz in 0..16 {
                let index = Self::local_position_to_height_map_index(lx, lz);
                self.scan_heightmap_column(index, lx, lz, bottom_y, top_y);
            }
        }
        self.snapshot_wg_heightmaps();
    }

    /// Sets the four heightmaps of one column from its highest matching block at or below
    /// `top_y`, or to below the world when there is none.
    fn scan_heightmap_column(&mut self, index: usize, lx: i32, lz: i32, bottom_y: i32, top_y: i32) {
        let default_y = (self.bottom_y() as i32 - 1) as i16;
        let mut surface_found = false;
        let mut ocean_floor_found = false;
        let mut motion_blocking_found = false;
        let mut motion_blocking_no_leaves_found = false;

        self.flat_surface_height_map[index] = default_y;
        self.flat_ocean_floor_height_map[index] = default_y;
        self.flat_motion_blocking_height_map[index] = default_y;
        self.flat_motion_blocking_no_leaves_height_map[index] = default_y;

        for y in (bottom_y..=top_y).rev() {
            let block_index = Self::local_pos_to_block_index(lx, y - bottom_y, lz);
            let Some(&state_id) = self.flat_block_map.get(block_index) else {
                continue;
            };
            if state_id == BlockStateId::AIR {
                continue;
            }
            let state = state_id.to_state();
            if !state.is_air() {
                if !surface_found {
                    self.flat_surface_height_map[index] = y as i16;
                    surface_found = true;
                }
                let block = BlockId::from_state_id(state_id);
                let blocks_movement = blocks_movement(state, block);
                if blocks_movement && !ocean_floor_found {
                    self.flat_ocean_floor_height_map[index] = y as i16;
                    ocean_floor_found = true;
                }
                let is_liquid = state.is_liquid();
                if (blocks_movement || is_liquid) && !motion_blocking_found {
                    self.flat_motion_blocking_height_map[index] = y as i16;
                    motion_blocking_found = true;
                }
                if (blocks_movement || is_liquid)
                    && !block.has_tag(tag::Block::MINECRAFT_LEAVES)
                    && !motion_blocking_no_leaves_found
                {
                    self.flat_motion_blocking_no_leaves_height_map[index] = y as i16;
                    motion_blocking_no_leaves_found = true;
                }
            }
            if surface_found
                && ocean_floor_found
                && motion_blocking_found
                && motion_blocking_no_leaves_found
            {
                break;
            }
        }
    }

    /// Whether `state` of `block` raises heightmap `kind` to its height.
    #[must_use]
    pub fn counts_for_heightmap(kind: HeightMap, state: &BlockState, block: BlockId) -> bool {
        if state.is_air() {
            return false;
        }
        match kind {
            HeightMap::WorldSurfaceWg | HeightMap::WorldSurface => true,
            HeightMap::OceanFloorWg | HeightMap::OceanFloor => blocks_movement(state, block),
            HeightMap::MotionBlocking => blocks_movement(state, block) || state.is_liquid(),
            HeightMap::MotionBlockingNoLeaves => {
                (blocks_movement(state, block) || state.is_liquid())
                    && !block.has_tag(tag::Block::MINECRAFT_LEAVES)
            }
        }
    }

    #[inline]
    pub const fn snapshot_wg_heightmaps(&mut self) {
        self.flat_surface_wg_height_map = self.flat_surface_height_map;
        self.flat_ocean_floor_wg_height_map = self.flat_ocean_floor_height_map;
    }

    #[must_use]
    pub const fn top_block_height_exclusive(&self, x: i32, z: i32) -> i32 {
        let index = Self::local_position_to_height_map_index(x & 15, z & 15);
        self.flat_surface_height_map[index] as i32 + 1
    }

    #[must_use]
    pub const fn top_block_wg_height_exclusive(&self, x: i32, z: i32) -> i32 {
        let index = Self::local_position_to_height_map_index(x & 15, z & 15);
        self.flat_surface_wg_height_map[index] as i32 + 1
    }

    #[must_use]
    pub const fn ocean_floor_height_exclusive(&self, x: i32, z: i32) -> i32 {
        let index = Self::local_position_to_height_map_index(x & 15, z & 15);
        self.flat_ocean_floor_height_map[index] as i32 + 1
    }

    #[must_use]
    pub const fn ocean_floor_wg_height_exclusive(&self, x: i32, z: i32) -> i32 {
        let index = Self::local_position_to_height_map_index(x & 15, z & 15);
        self.flat_ocean_floor_wg_height_map[index] as i32 + 1
    }

    #[must_use]
    pub const fn top_motion_blocking_block_height_exclusive(&self, x: i32, z: i32) -> i32 {
        let index = Self::local_position_to_height_map_index(x & 15, z & 15);
        self.flat_motion_blocking_height_map[index] as i32 + 1
    }

    #[must_use]
    pub const fn top_motion_blocking_block_no_leaves_height_exclusive(
        &self,
        x: i32,
        z: i32,
    ) -> i32 {
        let index = Self::local_position_to_height_map_index(x & 15, z & 15);
        self.flat_motion_blocking_no_leaves_height_map[index] as i32 + 1
    }

    #[inline]
    pub(crate) const fn local_position_to_height_map_index(x: i32, z: i32) -> usize {
        x as usize * CHUNK_DIM as usize + z as usize
    }

    #[inline]
    const fn local_pos_to_block_index(x: i32, y: i32, z: i32) -> usize {
        ((y as usize) >> 4) * BlockPalette::VOLUME
            + (x as usize) * CHUNK_AREA
            + ((y as usize) & 15) * CHUNK_DIM as usize
            + z as usize
    }

    #[inline]
    #[must_use]
    pub const fn local_biome_pos_to_biome_index(&self, x: i32, y: i32, z: i32) -> usize {
        let biome_height = self.height() as usize >> 2;
        biome_height * biome_coords::from_block(CHUNK_DIM as i32) as usize * x as usize
            + biome_coords::from_block(CHUNK_DIM as i32) as usize * y as usize
            + z as usize
    }

    #[inline]
    #[must_use]
    pub fn is_air(&self, local_pos: &Vector3<i32>) -> bool {
        is_air(self.get_block_state(local_pos))
    }

    #[inline]
    #[must_use]
    pub fn get_block_state_raw(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        debug_assert!((0..i32::from(self.height())).contains(&y));
        Self::block_in(&self.flat_block_map, x, y, z)
    }

    /// Reads a detached `flat_block_map`, so callers can hold other fields mutably meanwhile.
    #[inline]
    #[must_use]
    pub(crate) fn block_in(map: &[BlockStateId], x: i32, y: i32, z: i32) -> BlockStateId {
        map.get(Self::local_pos_to_block_index(x, y, z))
            .copied()
            .unwrap_or(BlockStateId::AIR)
    }

    #[inline]
    #[must_use]
    pub fn get_block_state(&self, local_pos: &Vector3<i32>) -> BlockStateId {
        let local_y = local_pos.y - self.bottom_y() as i32;
        if local_y < 0 || local_y >= self.height() as i32 {
            return Block::VOID_AIR.default_state.id;
        }
        self.get_block_state_raw(local_pos.x & 15, local_y, local_pos.z & 15)
    }

    /// Grows `flat_block_map` with air up to the end of the section holding `local_y`. This
    /// happens once per section, so keep it out of the per-block paths.
    #[cold]
    #[inline(never)]
    fn reserve_block_section(&mut self, local_y: i32) {
        let section_end = ((local_y as usize >> 4) + 1) * BlockPalette::VOLUME;
        if section_end > self.flat_block_map.len() {
            self.flat_block_map
                .reserve_exact(section_end - self.flat_block_map.len());
            self.flat_block_map.resize(section_end, BlockStateId::AIR);
        }
    }

    pub fn set_block_state(&mut self, x: i32, y: i32, z: i32, block_state: &BlockState) {
        let local_x = x & 15;
        let local_y = y - self.bottom_y() as i32;
        let local_z = z & 15;

        if local_y < 0 || local_y >= self.height() as i32 {
            return;
        }

        if block_state.luminance > 0 {
            self.emitter_sections.set((local_y >> 4) as usize);
        }

        let index = Self::local_pos_to_block_index(local_x, local_y, local_z);
        if let Some(writes) = self.feature_writes.as_mut() {
            writes.blocks.insert((local_x, y, local_z));
        }
        if index >= self.flat_block_map.len() {
            if block_state.id == BlockStateId::AIR {
                return;
            }
            self.reserve_block_section(local_y);
        } else if self.flat_block_map[index] == block_state.id {
            return;
        }
        // A later feature or template can replace a generated sculk growth.
        if !self.pending_block_entities.is_empty() {
            let previous = self.flat_block_map[index].to_block_id();
            if matches!(
                previous,
                BlockId::SCULK_SENSOR | BlockId::SCULK_SHRIEKER | BlockId::SCULK_CATALYST
            ) && previous != block_state.id.to_block_id()
            {
                let pos = BlockPos::new((self.x << 4) + local_x, y, (self.z << 4) + local_z);
                self.pending_block_entities
                    .retain(|nbt| !Self::entity_at(nbt, pos));
            }
        }
        self.flat_block_map[index] = block_state.id;

        let hm_index = Self::local_position_to_height_map_index(local_x, local_z);
        self.update_height_map_column(hm_index, local_x, local_y, local_z, y as i16, block_state);
    }

    #[inline]
    #[must_use]
    pub fn get_biome(&self, x: i32, y: i32, z: i32) -> &'static Biome {
        Biome::from_id(self.get_biome_id(x, y, z)).unwrap_or(&Biome::PLAINS)
    }

    #[inline]
    #[must_use]
    pub fn get_biome_id(&self, x: i32, y: i32, z: i32) -> u8 {
        let index = self.local_biome_pos_to_biome_index(
            x & 3,
            y - biome_coords::from_block(self.bottom_y() as i32),
            z & 3,
        );
        self.flat_biome_map[index]
    }

    pub fn step_to_biomes(&mut self, generator: &super::generator::VanillaGenerator) {
        debug_assert_eq!(self.stage, StagedChunkEnum::Empty);
        let mut multi_noise_sampler =
            MultiNoiseSampler::generate(&generator.base_router.multi_noise);
        self.populate_biomes(generator, &mut multi_noise_sampler);
        self.stage = StagedChunkEnum::Biomes;
    }

    #[expect(clippy::too_many_lines)]
    pub fn step_to_noise(&mut self, generator: &super::generator::VanillaGenerator) {
        debug_assert_eq!(self.stage, StagedChunkEnum::StructureReferences);
        let settings = generator.settings;
        let generation_shape = &settings.shape;
        let start_x = start_block_x(self.x);
        let start_z = start_block_z(self.z);

        let sampler = StandardChunkFluidLevelSampler::new(
            FluidLevel::new(
                settings.sea_level,
                Block::from_state_id(settings.default_fluid.id),
            ),
            FluidLevel::new(-54, &Block::LAVA),
        );

        let mut beardifier_structures = Vec::new();
        let mut beardifier_junctions = Vec::new();
        let mut any_piece_bounding_box: Option<BlockBox> = None;

        let chunk_start_x = self.start_block_x();
        let chunk_start_z = self.start_block_z();
        let mut seen_collectors: Vec<&Arc<Mutex<StructurePiecesCollector>>> = Vec::new();

        for (key, collector) in self
            .structure_starts
            .iter()
            .map(|(k, inst)| {
                let col = match inst {
                    StructureInstance::Start(pos) => &pos.collector,
                    StructureInstance::Reference(collector) => collector,
                };
                (k, col)
            })
            .chain(self.structure_references.iter().map(|(k, col)| (k, col)))
        {
            if seen_collectors
                .iter()
                .any(|seen| Arc::ptr_eq(seen, collector))
            {
                continue;
            }
            seen_collectors.push(collector);
            let structure = pumpkin_data::structures::Structure::get(key);
            let terrain_adaptation = structure.terrain_adaptation;

            // Vanilla strictly skips filtering Beardifier parts if adaptation is None early-on
            if terrain_adaptation == pumpkin_data::structures::TerrainAdaptation::None {
                continue;
            }

            let collector = collector
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for piece in &collector.pieces {
                let bounding_box = piece.get_structure_piece().bounding_box;

                // Match `piece.isCloseToChunk(chunkPos, 12)`
                // Validates if an expansion 12 blocks out covers the chunk borders
                if !bounding_box.intersects_raw_xz(
                    chunk_start_x - 12,
                    chunk_start_z - 12,
                    chunk_start_x + 15 + 12,
                    chunk_start_z + 15 + 12,
                ) {
                    continue;
                }

                let mut ground_level_delta = 0;

                if let Some(jigsaw_piece) = piece.as_any().downcast_ref::<crate::generation::structure::structures::jigsaw::PoolElementStructurePiece>() {
                    // Java only adds to rigids if projection is RIGID
                    if jigsaw_piece.projection == crate::generation::structure::structures::jigsaw::JigsawProjection::Rigid {
                        ground_level_delta = jigsaw_piece.ground_level_delta;
                        any_piece_bounding_box = any_piece_bounding_box.map_or(Some(bounding_box), |mut b| {
                            b.encompass(&bounding_box);
                            Some(b)
                        });

                        beardifier_structures.push(
                            crate::generation::noise::router::density_function::beardifier::BeardifierStructure {
                                bounding_box,
                                terrain_adaptation,
                                ground_level_delta,
                            },
                        );
                    }

                    for j in &jigsaw_piece.junctions {
                        let j_x = j.source_x;
                        let j_z = j.source_z;
                        // Junction bounds filter (match vanilla proximity checks)
                        if j_x > chunk_start_x - 12
                            && j_z > chunk_start_z - 12
                            && j_x < chunk_start_x + 15 + 12
                            && j_z < chunk_start_z + 15 + 12
                        {
                            beardifier_junctions.push(
                                crate::generation::noise::router::density_function::beardifier::BeardifierJunction {
                                    x: j_x,
                                    ground_y: j.source_ground_y,
                                    z: j_z,
                                },
                            );
                            let junction_box = BlockBox::from_pos(BlockPos::new(j_x, j.source_ground_y, j_z));
                            any_piece_bounding_box = any_piece_bounding_box.map_or(Some(junction_box), |mut b| {
                                b.encompass(&junction_box);
                                Some(b)
                            });
                        }
                    }
                } else {
                    any_piece_bounding_box = any_piece_bounding_box.map_or(Some(bounding_box), |mut b| {
                        b.encompass(&bounding_box);
                        Some(b)
                    });

                    beardifier_structures.push(
                        crate::generation::noise::router::density_function::beardifier::BeardifierStructure {
                            bounding_box,
                            terrain_adaptation,
                            ground_level_delta,
                        },
                    );
                }
            }
        }

        let affected_box = any_piece_bounding_box.map(|b| b.expand(24, 24, 24));

        // Passed the newly mapped beardifier structures & junctions arrays independently!
        let mut noise_sampler = ChunkNoiseGenerator::new(
            &generator.base_router.noise,
            &generator.random_config,
            DensityVolume::with_block_step(
                CHUNK_DIM as usize,
                generation_shape.height as usize,
                CHUNK_DIM as usize,
                start_x,
                i32::from(generation_shape.min_y),
                start_z,
            ),
            generation_shape,
            sampler,
            settings.aquifers_enabled,
            false,
            beardifier_structures,
            beardifier_junctions,
            affected_box,
        );

        let surface_config = SurfaceHeightSamplerBuilderOptions::new(
            generation_shape.min_y as i32,
            generation_shape.max_y() as i32,
            generation_shape.vertical_cell_block_count() as usize,
        );
        let mut surface_height_estimate_sampler = SurfaceHeightEstimateSampler::generate_with_cache(
            &generator.base_router.surface_estimator,
            &surface_config,
            std::mem::take(&mut self.surface_height_cache),
        );
        self.populate_noise(
            generator,
            &mut noise_sampler,
            &generator.random_config.ore_random_deriver,
            &mut surface_height_estimate_sampler,
        );
        self.surface_height_cache = surface_height_estimate_sampler.into_cache();
        self.aquifer_sampler = noise_sampler.into_aquifer();

        self.stage = StagedChunkEnum::Noise;
    }

    pub(crate) fn step_to_surface(
        &mut self,
        generator: &super::generator::VanillaGenerator,
        surface_biomes: &SurfaceBiomeNeighborhood,
    ) {
        debug_assert_eq!(self.stage, StagedChunkEnum::Noise);
        let generation_shape = &generator.settings.shape;
        let surface_config = SurfaceHeightSamplerBuilderOptions::new(
            generation_shape.min_y as i32,
            generation_shape.max_y() as i32,
            generation_shape.vertical_cell_block_count() as usize,
        );
        let mut surface_height_estimate_sampler = SurfaceHeightEstimateSampler::generate_with_cache(
            &generator.base_router.surface_estimator,
            &surface_config,
            std::mem::take(&mut self.surface_height_cache),
        );

        self.build_surface(
            generator,
            surface_biomes,
            &mut surface_height_estimate_sampler,
        );
        self.surface_height_cache = surface_height_estimate_sampler.into_cache();
        self.stage = StagedChunkEnum::Surface;
    }

    pub fn step_to_carvers(&mut self, generator: &super::generator::VanillaGenerator) {
        debug_assert_eq!(self.stage, StagedChunkEnum::Surface);
        super::carver::carve(self, generator);

        self.prime_heightmaps();
        self.snapshot_wg_heightmaps();
        self.stage = StagedChunkEnum::Carvers;
    }

    pub fn populate_biomes(
        &mut self,
        generator: &super::generator::VanillaGenerator,
        multi_noise_sampler: &mut MultiNoiseSampler,
    ) {
        crate::biome::reset_last_biome_leaf();
        let start_block_x = start_block_x(self.x);
        let start_block_z = start_block_z(self.z);

        let start_biome_x = biome_coords::from_block(start_block_x);
        let start_biome_z = biome_coords::from_block(start_block_z);

        match generator.biome_supplier {
            crate::biome::ActiveBiomeSupplier::Fixed(fixed) => {
                self.flat_biome_map.fill(fixed.biome.id);
            }
            crate::biome::ActiveBiomeSupplier::End(end) => {
                let biome = end.biome(start_biome_x, 0, start_biome_z, multi_noise_sampler);
                self.flat_biome_map.fill(biome.id);
            }
            crate::biome::ActiveBiomeSupplier::MultiNoise(multi) => {
                let min_y = self.bottom_y();
                let bottom_section = section_coords::block_to_section(min_y as i32);
                let top_section =
                    section_coords::block_to_section(min_y as i32 + self.height() as i32 - 1);
                let min_biome_y = biome_coords::from_block(min_y as i32);

                let biome_step = biome_coords::to_block(1);
                multi_noise_sampler.fill_volume(DensityVolume::new(
                    biome_coords::from_block(CHUNK_DIM as i32) as usize,
                    biome_coords::from_block(self.height() as i32) as usize,
                    biome_coords::from_block(CHUNK_DIM as i32) as usize,
                    start_block_x,
                    min_y as i32,
                    start_block_z,
                    biome_step,
                    biome_step,
                    biome_step,
                ));

                let biomes_per_section = biome_coords::from_block(CHUNK_DIM as i32);
                for i in bottom_section..=top_section {
                    let start_block_y = section_coords::section_to_block(i);
                    let start_biome_y = biome_coords::from_block(start_block_y);
                    for x in 0..biomes_per_section {
                        for y in 0..biomes_per_section {
                            for z in 0..biomes_per_section {
                                let biome = multi.biome(
                                    start_biome_x + x,
                                    start_biome_y + y,
                                    start_biome_z + z,
                                    multi_noise_sampler,
                                );
                                let index = self.local_biome_pos_to_biome_index(
                                    x,
                                    start_biome_y + y - min_biome_y,
                                    z,
                                );
                                self.flat_biome_map[index] = biome.id;
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn populate_noise(
        &mut self,
        generator: &super::generator::VanillaGenerator,
        noise_sampler: &mut ChunkNoiseGenerator,
        ore_random_deriver: &XoroshiroSplitter,
        surface_height_estimate_sampler: &mut SurfaceHeightEstimateSampler,
    ) {
        let volume = *noise_sampler.volume();
        let densities = noise_sampler.sample_density();
        let has_veins = densities.has_veins();
        let fast_air_above_y =
            noise_sampler.aquifer_fast_air_above_y(surface_height_estimate_sampler);
        let default_block = generator.default_block;
        let bottom_y = i32::from(self.bottom_y());
        let height = i32::from(self.height());
        let use_slow_write =
            self.feature_writes.is_some() || !self.pending_block_entities.is_empty();

        for z in 0..volume.size_z {
            let block_z = volume.block_z(z);
            let local_z = block_z & 15;
            for x in 0..volume.size_x {
                let block_x = volume.block_x(x);
                let local_x = block_x & 15;
                let hm_index = Self::local_position_to_height_map_index(local_x, local_z);
                let mut column_reserved = false;

                for y in (0..volume.size_y).rev() {
                    let block_y = volume.block_y(y);
                    let index = volume.index_unchecked(x, y, z);
                    let density = densities.density[index];

                    let block_state = if density <= 0.0 && block_y > fast_air_above_y {
                        continue;
                    } else if density > 0.0 && !has_veins {
                        default_block
                    } else {
                        let vein = if has_veins {
                            densities.vein_sample_at(block_x, block_y, block_z)
                        } else {
                            None
                        };
                        if density > 0.0 && vein.is_none() {
                            default_block
                        } else {
                            noise_sampler
                                .sample_block_state(
                                    ore_random_deriver,
                                    &Vector3::new(block_x, block_y, block_z),
                                    density,
                                    vein.as_ref(),
                                    surface_height_estimate_sampler,
                                )
                                .unwrap_or(default_block)
                        }
                    };

                    // Noise is the first stage to place blocks, so air is already there.
                    if block_state.id == BlockStateId::AIR {
                        continue;
                    }

                    let local_y = block_y - bottom_y;
                    if local_y < 0 || local_y >= height {
                        continue;
                    }
                    if use_slow_write {
                        self.set_block_state(block_x, block_y, block_z, block_state);
                        continue;
                    }
                    if block_state.luminance > 0 {
                        self.emitter_sections.set((local_y >> 4) as usize);
                    }
                    let block_idx = Self::local_pos_to_block_index(local_x, local_y, local_z);
                    if !column_reserved {
                        if block_idx >= self.flat_block_map.len() {
                            self.reserve_block_section(local_y);
                        }
                        column_reserved = true;
                    }
                    self.flat_block_map[block_idx] = block_state.id;
                    let y_i16 = block_y as i16;
                    if y_i16
                        >= self.flat_ocean_floor_height_map[hm_index]
                            .min(self.flat_motion_blocking_no_leaves_height_map[hm_index])
                    {
                        self.update_height_map_column(
                            hm_index,
                            local_x,
                            local_y,
                            local_z,
                            y_i16,
                            block_state,
                        );
                    }
                }
            }
        }
    }

    pub fn spawn_mobs<T: GenerationCache>(
        cache: &mut T,
        block_registry: &dyn WorldPortalExt,
        spawn_original_mobs: bool,
    ) {
        let chunk = cache.get_center_chunk();
        if chunk.stage >= StagedChunkEnum::Spawn {
            return;
        }
        debug_assert_eq!(chunk.stage, StagedChunkEnum::Lighting);
        // Relighting a populated chunk must not generate a second spawn batch.
        if chunk.entities_generated {
            cache.get_center_chunk_mut().stage = StagedChunkEnum::Spawn;
            return;
        }

        let biome = cache.get_biome_for_terrain_gen(
            section_to_block(chunk.x),
            chunk.bottom_y() as i32 + chunk.height() as i32 - 1,
            section_to_block(chunk.z),
        );
        let x = chunk.x;
        let z = chunk.z;

        let mut entities = if spawn_original_mobs {
            block_registry.generate_mob_spawns(cache, biome, x, z)
        } else {
            Vec::new()
        };

        let center = cache.get_center_chunk_mut();
        let piece_entities = center
            .take_pending_structure_entities()
            .into_iter()
            .map(|nbt| (nbt, true));
        let template_entities = center.take_pending_template_entities().into_iter();
        entities.extend(
            piece_entities
                .chain(template_entities)
                .map(|(nbt, finalize)| {
                    let entity_biome = structure_entity_position(&nbt)
                        .map_or(biome, |(x, y, z)| center.get_terrain_gen_biome(x, y, z));
                    super::entity::GeneratedEntity {
                        nbt,
                        biome: entity_biome,
                        spawn: super::entity::GenerationSpawn::Structure { finalize },
                    }
                }),
        );
        let center = cache.get_center_chunk_mut();
        *center
            .generation_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            super::entity::GenerationBatch::new(center.world_seed, x, z, entities);
        center.entities_generated = true;
        center.stage = StagedChunkEnum::Spawn;
    }

    #[must_use]
    pub fn get_terrain_gen_biome_id(&self, x: i32, y: i32, z: i32) -> u8 {
        let biome_pos = self.get_terrain_gen_biome_pos(x, y, z);

        self.get_biome_id(biome_pos.x, biome_pos.y, biome_pos.z)
    }

    #[must_use]
    pub(crate) fn get_terrain_gen_biome_pos(&self, x: i32, y: i32, z: i32) -> Vector3<i32> {
        biome::get_biome_blend(
            self.bottom_y(),
            self.height(),
            self.biome_mixer_seed,
            x,
            y,
            z,
        )
    }

    pub(crate) fn get_terrain_gen_biome_id_from_neighborhood(
        &self,
        surface_biomes: &SurfaceBiomeNeighborhood,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<u8> {
        let biome_pos = self.get_terrain_gen_biome_pos(x, y, z);

        if biome_pos.x >> 2 == self.x && biome_pos.z >> 2 == self.z {
            return Some(self.get_biome_id(biome_pos.x, biome_pos.y, biome_pos.z));
        }

        surface_biomes.get_biome_id(biome_pos.x, biome_pos.y, biome_pos.z)
    }

    #[must_use]
    pub fn get_terrain_gen_biome(&self, x: i32, y: i32, z: i32) -> &'static Biome {
        Biome::from_id(self.get_terrain_gen_biome_id(x, y, z)).unwrap_or(&Biome::PLAINS)
    }

    #[expect(clippy::too_many_lines)]
    #[expect(
        clippy::panic,
        reason = "surface scheduling guarantees a complete 3x3 biome neighborhood"
    )]
    pub(crate) fn build_surface(
        &mut self,
        generator: &super::generator::VanillaGenerator,
        surface_biomes: &SurfaceBiomeNeighborhood,
        surface_height_estimate_sampler: &mut SurfaceHeightEstimateSampler,
    ) {
        let start_x = chunk_pos::start_block_x(self.x);
        let start_z = chunk_pos::start_block_z(self.z);
        let min_y = self.bottom_y();

        let settings = generator.settings;
        let random_config = &generator.random_config;
        let terrain_cache = &generator.terrain_cache;

        let random = &random_config.base_random_deriver;
        let mut context = MaterialRuleContext::new(
            self.generation_bottom_y(),
            self.generation_height(),
            random,
            random_config.legacy_random_source,
            random_config.seed,
            &terrain_cache.terrain_builder,
            &terrain_cache.surface_noise,
            &terrain_cache.secondary_noise,
            settings.sea_level,
        );
        context.surface_biomes = Some(surface_biomes);
        let mut vein_context = settings.ore_veins_enabled.then(|| {
            let chunk_min_y = i32::from(min_y);
            let chunk_max_y = chunk_min_y + i32::from(self.height());
            let vein_min_y = (-60).max(chunk_min_y);
            let vein_max_y = 52.min(chunk_max_y);
            let vein_height = (vein_max_y - vein_min_y).max(0) as usize;
            let volume =
                DensityVolume::with_block_step(16, vein_height, 16, start_x, vein_min_y, start_z);
            let mut router = ChunkVeinRouter::generate(&generator.base_router.vein);
            let mut vein_toggle = DensityBuffer::acquire(&volume);
            router.vein_toggle_volume(&mut vein_toggle, &volume);
            VeinContext {
                volume,
                vein_toggle,
                vein_ridged: None,
                router,
                ore_random_deriver: &random_config.ore_random_deriver,
            }
        });
        context.vein_context = vein_context.as_mut();
        let compiled_surface_rule = CompiledMaterialRule::compile(
            generator.surface_rule,
            surface_biomes,
            i16::from(context.min_y),
            context.height,
        );
        let has_eroded_badlands = surface_biomes.contains_biome(Biome::ERODED_BADLANDS.id);
        let has_frozen_ocean = surface_biomes.contains_biome(Biome::FROZEN_OCEAN.id)
            || surface_biomes.contains_biome(Biome::DEEP_FROZEN_OCEAN.id);
        let check_column_biome = has_eroded_badlands || has_frozen_ocean;

        for local_x in 0..16 {
            for local_z in 0..16 {
                let x = start_x + local_x;
                let z = start_z + local_z;

                let top_block = self.top_block_height_exclusive(local_x, local_z);

                let biome_y = if settings.legacy_random_source {
                    0
                } else {
                    top_block
                };

                let this_biome = check_column_biome.then(|| {
                    let Some(id) = self.get_terrain_gen_biome_id_from_neighborhood(
                        surface_biomes,
                        x,
                        biome_y,
                        z,
                    ) else {
                        panic!("surface biome neighborhood must cover fuzzy biome lookup");
                    };
                    if id == Biome::ERODED_BADLANDS {
                        terrain_cache
                            .terrain_builder
                            .place_badlands_pillar(self, x, z, top_block);
                    }
                    id
                });

                let top_block = self.top_block_height_exclusive(local_x, local_z);

                context.init_horizontal(x, z);

                let mut stone_depth_above = 0;
                let mut min = i32::MAX;
                let mut fluid_height = i32::MIN;
                for y in (min_y as i32..=top_block).rev() {
                    let pos = Vector3::new(x, y, z);
                    let state_id = self.get_block_state(&pos);
                    if state_id == BlockStateId::AIR {
                        stone_depth_above = 0;
                        fluid_height = i32::MIN;
                        continue;
                    }
                    let state = state_id.to_state();
                    if state.is_air() {
                        stone_depth_above = 0;
                        fluid_height = i32::MIN;
                        continue;
                    }
                    if state.is_liquid() {
                        if fluid_height == i32::MIN {
                            fluid_height = y + 1;
                        }
                        continue;
                    }
                    if min >= y {
                        min = WAY_BELOW_MIN_Y;

                        for search_y in (min_y as i32..y).rev() {
                            let block_id = self
                                .get_block_state(&Vector3::new(local_x, search_y, local_z))
                                .to_block_id();

                            if !(block_id != AIR_BLOCK
                                && block_id != WATER_BLOCK
                                && block_id != LAVA_BLOCK)
                            {
                                min = search_y + 1;
                                break;
                            }
                        }
                    }

                    stone_depth_above += 1;
                    let stone_depth_below = y - min + 1;
                    context.init_vertical(stone_depth_above, stone_depth_below, y, fluid_height);

                    let new_state = compiled_surface_rule.as_ref().and_then(|rule| {
                        rule.try_apply(self, &mut context, surface_height_estimate_sampler)
                    });

                    if let Some(state) = new_state {
                        self.set_block_state(x, y, z, state);
                    }
                }
                if let Some(this_biome) = this_biome
                    && (this_biome == Biome::FROZEN_OCEAN || this_biome == Biome::DEEP_FROZEN_OCEAN)
                {
                    let surface_estimate =
                        estimate_surface_height(&mut context, surface_height_estimate_sampler);

                    terrain_cache.terrain_builder.place_iceberg(
                        self,
                        Biome::from_id(this_biome).unwrap_or(&Biome::PLAINS),
                        x,
                        z,
                        surface_estimate,
                        top_block,
                        settings.sea_level,
                        &random_config.base_random_deriver,
                    );
                }
            }
        }
    }

    /// Places the structure pieces that reach into the center chunk, without decorating it.
    pub fn generate_structures<T: GenerationCache>(
        cache: &mut T,
        block_registry: &dyn WorldPortalExt,
        random_config: &GlobalRandomConfig,
    ) {
        let (center_x, center_z) = {
            let chunk = cache.get_center_chunk();
            (chunk.x, chunk.z)
        };
        let start_block_x = chunk_pos::start_block_x(center_x);
        let start_block_z = chunk_pos::start_block_z(center_z);
        let population_seed =
            WorldgenRandom::get_population_seed(random_config.seed, start_block_x, start_block_z);
        for step in 0..11 {
            Self::generate_structure_step(
                cache,
                block_registry,
                step,
                population_seed,
                random_config.seed as i64,
            );
        }
    }

    pub fn generate_features_and_structure<T: GenerationCache>(
        cache: &mut T,
        block_registry: &dyn WorldPortalExt,
        random_config: &GlobalRandomConfig,
    ) {
        let (center_x, center_z, min_y, generation_min_y, generation_height) = {
            let chunk = cache.get_center_chunk();
            (
                chunk.x,
                chunk.z,
                chunk.bottom_y() as i32,
                chunk.generation_bottom_y(),
                chunk.generation_height(),
            )
        };

        // Vanilla gathers every biome stored in the 3x3 chunk neighborhood before selecting the
        // globally ordered feature set.
        let mut possible_biomes = Vec::new();
        for chunk_x in center_x - 1..=center_x + 1 {
            for chunk_z in center_z - 1..=center_z + 1 {
                if let Some(chunk) = cache.get_chunk(chunk_x, chunk_z) {
                    for &biome_id in &chunk.flat_biome_map {
                        if !possible_biomes.contains(&biome_id) {
                            possible_biomes.push(biome_id);
                        }
                    }
                }
            }
        }

        let start_block_x = chunk_pos::start_block_x(center_x);
        let start_block_z = chunk_pos::start_block_z(center_z);
        let origin_pos = BlockPos::new(start_block_x, min_y, start_block_z);

        let population_seed =
            WorldgenRandom::get_population_seed(random_config.seed, start_block_x, start_block_z);

        for chunk_x in center_x - 1..=center_x + 1 {
            for chunk_z in center_z - 1..=center_z + 1 {
                if let Some(chunk) = cache.get_chunk_mut(chunk_x, chunk_z)
                    && chunk.flat_surface_wg_height_map[0] == i16::MIN
                {
                    chunk.prime_heightmaps();
                    chunk.snapshot_wg_heightmaps();
                }
            }
        }

        for step in 0..11 {
            Self::generate_structure_step(
                cache,
                block_registry,
                step,
                population_seed,
                random_config.seed as i64,
            );

            let selected = select_features(&possible_biomes, step);

            for (global_index, feature_enum) in selected {
                if let Some(feature) = PLACED_FEATURES.get(&feature_enum) {
                    let decorator_seed =
                        get_decorator_seed(population_seed, global_index as u64, step as u64);
                    let mut random =
                        RandomGenerator::Worldgen(WorldgenRandom::from_seed(decorator_seed));

                    feature.generate(
                        cache,
                        block_registry,
                        generation_min_y,
                        generation_height,
                        feature_enum,
                        &mut random,
                        origin_pos,
                    );
                }
            }
        }

        cache.get_center_chunk_mut().stage = StagedChunkEnum::Features;
    }

    fn generate_structure_step<T: GenerationCache>(
        cache: &mut T,
        block_registry: &dyn WorldPortalExt,
        step: usize,
        population_seed: u64,
        world_seed: i64,
    ) {
        static STRUCTURES_PER_STEP: LazyLock<[Vec<StructureKeys>; 11]> = LazyLock::new(|| {
            let mut steps: [Vec<StructureKeys>; 11] = Default::default();
            for name in StructureKeys::all_names() {
                if let Some(key) = StructureKeys::from_name(name) {
                    let s = Structure::get(&key);
                    steps[s.step.ordinal()].push(key);
                }
            }
            steps
        });

        let (center_x, center_z) = {
            let center_chunk = cache.get_center_chunk();
            (center_chunk.x, center_chunk.z)
        };

        let structures = &STRUCTURES_PER_STEP[step];
        for (index, &structure_key) in structures.iter().enumerate() {
            let mut tasks = Vec::new();
            {
                let center_chunk = cache.get_center_chunk();

                for (id, instance) in &center_chunk.structure_starts {
                    if *id == structure_key {
                        match instance {
                            StructureInstance::Start(pos) => tasks.push(pos.collector.clone()),
                            StructureInstance::Reference(collector) => {
                                let collector_arc = collector.clone();
                                if !tasks.iter().any(|t| Arc::ptr_eq(t, &collector_arc)) {
                                    tasks.push(collector_arc);
                                }
                            }
                        }
                    }
                }

                for (id, collector_arc) in &center_chunk.structure_references {
                    if *id == structure_key && !tasks.iter().any(|t| Arc::ptr_eq(t, collector_arc))
                    {
                        tasks.push(collector_arc.clone());
                    }
                }

                let start_x = chunk_pos::start_block_x(center_x);
                let start_z = chunk_pos::start_block_z(center_z);
                let end_x = start_x + 15;
                let end_z = start_z + 15;

                let radius = 8;
                for dx in -radius..=radius {
                    for dz in -radius..=radius {
                        if dx == 0 && dz == 0 {
                            continue;
                        }

                        let neighbor_x = center_x + dx;
                        let neighbor_z = center_z + dz;

                        if let Some(neighbor) = cache.try_get_proto_chunk(neighbor_x, neighbor_z) {
                            for (id, instance) in &neighbor.structure_starts {
                                if *id == structure_key
                                    && let StructureInstance::Start(pos) = instance
                                    && pos
                                        .get_bounding_box()
                                        .intersects_raw_xz(start_x, start_z, end_x, end_z)
                                {
                                    let collector_arc = pos.collector.clone();
                                    if !tasks.iter().any(|t| Arc::ptr_eq(t, &collector_arc)) {
                                        tasks.push(collector_arc);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if tasks.is_empty() {
                continue;
            }

            let decorator_seed = get_decorator_seed(population_seed, index as u64, step as u64);
            let mut random = RandomGenerator::Worldgen(WorldgenRandom::from_seed(decorator_seed));

            for collector_arc in tasks {
                let mut collector = collector_arc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                collector.generate_in_chunk(cache, block_registry, &mut random, world_seed);
            }
        }
    }

    /// Returns every biome allowed by at least one structure in the set.
    #[must_use]
    pub fn get_allowed_biomes(set: &StructureSet) -> Vec<u16> {
        let mut allowed_biomes = Vec::new();
        for entry in set.structures {
            allowed_biomes.extend_from_slice(&Self::structure_biomes(entry.structure));
        }
        allowed_biomes
    }

    /// The biomes a structure may start in (vanilla `Structure.biomes()`).
    #[must_use]
    pub fn structure_biomes(key: StructureKeys) -> Ids {
        let structure = Structure::get(&key);
        get_tag_ids(
            RegistryKey::WorldgenBiome,
            structure
                .biomes
                .strip_prefix('#')
                .unwrap_or(structure.biomes),
        )
        .unwrap_or_default()
    }

    /// Returns the deterministic weighted fallback order for structures in a set.
    pub(crate) fn weighted_structure_order(
        entries: &[WeightedEntry],
        seed: u64,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Vec<WeightedEntry> {
        let mut candidates = entries.to_vec();
        let large_feature_seed = get_large_feature_seed(seed, chunk_x, chunk_z);
        let mut random = LegacyRand::from_seed(large_feature_seed);
        let mut total_weight: u32 = candidates.iter().map(|entry| entry.weight).sum();
        let mut ordered = Vec::with_capacity(candidates.len());

        while !candidates.is_empty() {
            let mut roll = random.next_bounded_i32(total_weight as i32);
            let mut selected_idx = 0;

            for (index, entry) in candidates.iter().enumerate() {
                roll -= entry.weight as i32;
                if roll < 0 {
                    selected_idx = index;
                    break;
                }
            }

            let selected = candidates.remove(selected_idx);
            total_weight -= selected.weight;
            ordered.push(selected);
        }

        ordered
    }

    /// Creates the structure starts owned by this chunk.
    pub fn set_structure_starts(&mut self, generator: &super::generator::VanillaGenerator) {
        self.set_structure_starts_in(StructureContext {
            generator,
            starts: generator
                .global_structure_cache
                .structure_starts()
                .lookup(&std::cell::Cell::new(false)),
            enabled_sets: &generator.enabled_structure_sets,
            height_sampler: &mut NoiseHeightSampler::new(generator),
            biome_supplier: &generator.biome_supplier,
        });
    }

    /// Creates the structure starts owned by this chunk in `ctx`'s terrain and biomes.
    pub fn set_structure_starts_in(&mut self, ctx: StructureContext<'_>) {
        debug_assert_eq!(self.stage, StagedChunkEnum::Biomes);
        let StructureContext {
            generator,
            starts,
            enabled_sets,
            height_sampler,
            biome_supplier,
        } = ctx;
        let random_config = &generator.random_config;
        let global_cache = &generator.global_structure_cache;
        let calculator = &generator.structure_calculator;

        let seed = random_config.seed;

        let mut multi_noise_sampler: Option<MultiNoiseSampler<'_>> = None;

        for (i, set) in StructureSet::ALL.iter().enumerate() {
            if !enabled_sets.contains(&i) {
                continue;
            }

            if !should_generate_structure(&set.placement, calculator, self.x, self.z, global_cache)
            {
                continue;
            }

            if set.structures.len() == 1 {
                if let Some(entry) = set.structures.first() {
                    self.try_set_structure_start(
                        starts,
                        entry,
                        generator,
                        height_sampler,
                        biome_supplier,
                        &mut multi_noise_sampler,
                    );
                }
                continue;
            }

            for entry in Self::weighted_structure_order(set.structures, seed, self.x, self.z) {
                if self.try_set_structure_start(
                    starts,
                    &entry,
                    generator,
                    height_sampler,
                    biome_supplier,
                    &mut multi_noise_sampler,
                ) {
                    break;
                }
            }
        }
        self.stage = StagedChunkEnum::StructureStart;
    }

    /// Attempts to create and store the selected structure start in this chunk.
    fn try_set_structure_start<'a>(
        &mut self,
        starts: StructureStartLookup<'_>,
        entry: &WeightedEntry,
        generator: &'a super::generator::VanillaGenerator,
        height_sampler: &mut dyn HeightSampler,
        biome_supplier: &dyn BiomeSupplier,
        multi_noise_sampler: &mut Option<MultiNoiseSampler<'a>>,
    ) -> bool {
        let chunk_x = self.x;
        let chunk_z = self.z;
        let min_y = (self.generation_bottom_y() as i32).max(self.bottom_y() as i32);
        let height = self.generation_height().min(self.height());
        let position = starts.get_or_compute(entry.structure, chunk_x, chunk_z, || {
            let mns = multi_noise_sampler.get_or_insert_with(|| {
                MultiNoiseSampler::generate(&generator.base_router.multi_noise)
            });
            let structure = Structure::get(&entry.structure);
            let context = StructureGeneratorContext {
                seed: generator.random_config.seed as i64,
                chunk_x,
                chunk_z,
                random: create_chunk_random(generator.random_config.seed as i64, chunk_x, chunk_z),
                sea_level: generator.settings.sea_level,
                min_y,
                height,
                height_sampler: Some(height_sampler),
                structure_key: Some(entry.structure),
            };
            lazily_generate_structure(&entry.structure, structure, context, biome_supplier, mns)
        });

        if let Some(pos) = position {
            self.structure_starts
                .insert(entry.structure, StructureInstance::Start(pos));
            return true;
        }
        false
    }

    /// Every `wanted` structure start, from this chunk or up to 8 chunks away, that reaches
    /// into the chunk at `chunk_x`, `chunk_z`.
    #[expect(clippy::too_many_lines)]
    pub(crate) fn structure_references_in_chunk(
        ctx: StructureContext<'_>,
        chunk_x: i32,
        chunk_z: i32,
        chunk_min_y: i32,
        chunk_height: u16,
        wanted: impl Fn(StructureKeys) -> bool,
    ) -> Vec<(StructureKeys, Arc<Mutex<StructurePiecesCollector>>)> {
        let StructureContext {
            generator,
            starts,
            enabled_sets,
            height_sampler,
            biome_supplier,
        } = ctx;
        let random_config = &generator.random_config;
        let settings = generator.settings;
        let noise_router = &generator.base_router;
        let global_cache = &generator.global_structure_cache;
        let calculator = &generator.structure_calculator;

        let start_x = chunk_pos::start_block_x(chunk_x);
        let start_z = chunk_pos::start_block_z(chunk_z);
        let end_x = start_x + 15;
        let end_z = start_z + 15;

        let seed = random_config.seed as i64;

        let blender = Blender::empty();
        let biome_supplier = blender.get_biome_supplier(biome_supplier);
        let mut multi_noise_sampler = None;

        let mut references = Vec::new();
        let mut candidate_chunks = Vec::with_capacity(4);

        for (set_index, set) in StructureSet::ALL.iter().enumerate() {
            if !enabled_sets.contains(&set_index)
                || !set.structures.iter().any(|entry| wanted(entry.structure))
            {
                continue;
            }

            candidate_chunks.clear();

            match &set.placement.placement_type {
                StructurePlacementType::RandomSpread(spread) => {
                    let min_rx = pumpkin_util::math::floor_div(chunk_x - 8, spread.spacing);
                    let max_rx = pumpkin_util::math::floor_div(chunk_x + 8, spread.spacing);
                    let min_rz = pumpkin_util::math::floor_div(chunk_z - 8, spread.spacing);
                    let max_rz = pumpkin_util::math::floor_div(chunk_z + 8, spread.spacing);

                    for rx in min_rx..=max_rx {
                        for rz in min_rz..=max_rz {
                            let (cx, cz) =
                                crate::generation::structure::placement::get_structure_chunk_in_region(
                                    spread,
                                    seed,
                                    rx,
                                    rz,
                                    set.placement.salt,
                                );
                            if (cx - chunk_x).abs() <= 8 && (cz - chunk_z).abs() <= 8 {
                                candidate_chunks.push((cx, cz));
                            }
                        }
                    }
                }
                StructurePlacementType::ConcentricRings(placement) => {
                    global_cache.collect_strongholds_in_range(
                        seed,
                        placement,
                        chunk_x,
                        chunk_z,
                        8,
                        &mut candidate_chunks,
                    );
                }
            }

            for &(candidate_chunk_x, candidate_chunk_z) in &candidate_chunks {
                if !should_generate_structure(
                    &set.placement,
                    calculator,
                    candidate_chunk_x,
                    candidate_chunk_z,
                    global_cache,
                ) {
                    continue;
                }

                let entries = if set.structures.len() == 1 {
                    set.structures.to_vec()
                } else {
                    Self::weighted_structure_order(
                        set.structures,
                        random_config.seed,
                        candidate_chunk_x,
                        candidate_chunk_z,
                    )
                };

                for entry in entries {
                    let structure = Structure::get(&entry.structure);

                    // A structure's placement depends only on its start chunk and the
                    // world seed, so cache it: otherwise every surrounding chunk whose
                    // references overlap it would re-run the (expensive) jigsaw
                    // expansion. `context` is only built on a cache miss.
                    let start_data = starts.get_or_compute(
                        entry.structure,
                        candidate_chunk_x,
                        candidate_chunk_z,
                        || {
                            let mns = multi_noise_sampler.get_or_insert_with(|| {
                                MultiNoiseSampler::generate(&noise_router.multi_noise)
                            });
                            let context = StructureGeneratorContext {
                                seed,
                                chunk_x: candidate_chunk_x,
                                chunk_z: candidate_chunk_z,
                                random: create_chunk_random(
                                    seed,
                                    candidate_chunk_x,
                                    candidate_chunk_z,
                                ),
                                sea_level: settings.sea_level,
                                min_y: chunk_min_y,
                                height: chunk_height,
                                height_sampler: Some(&mut *height_sampler),
                                structure_key: Some(entry.structure),
                            };
                            lazily_generate_structure(
                                &entry.structure,
                                structure,
                                context,
                                &biome_supplier,
                                mns,
                            )
                        },
                    );

                    if let Some(start_data) = start_data {
                        if wanted(entry.structure)
                            && start_data
                                .get_adjusted_bounding_box(&entry.structure)
                                .intersects_raw_xz(start_x, start_z, end_x, end_z)
                        {
                            references.push((entry.structure, start_data.collector));
                        }
                        break;
                    }
                }
            }
        }

        references
    }

    /// Adds references to nearby structure starts that intersect this chunk.
    pub fn set_structure_references(&mut self, generator: &super::generator::VanillaGenerator) {
        self.set_structure_references_in(StructureContext {
            generator,
            starts: generator
                .global_structure_cache
                .structure_starts()
                .lookup(&std::cell::Cell::new(false)),
            enabled_sets: &generator.enabled_structure_sets,
            height_sampler: &mut NoiseHeightSampler::new(generator),
            biome_supplier: &generator.biome_supplier,
        });
    }

    /// Adds references to nearby structure starts in `ctx` that intersect this chunk.
    pub fn set_structure_references_in(&mut self, ctx: StructureContext<'_>) {
        debug_assert_eq!(self.stage, StagedChunkEnum::StructureStart);
        // Matches vanilla WorldGenerationContext:
        // minY = Math.max(heightAccessor.getMinY(), generator.getMinY())
        // height = Math.min(heightAccessor.getHeight(), generator.getGenDepth())
        let chunk_min_y = (self.generation_bottom_y() as i32).max(self.bottom_y() as i32);
        let chunk_height = self.generation_height().min(self.height());
        let references = Self::structure_references_in_chunk(
            ctx,
            self.x,
            self.z,
            chunk_min_y,
            chunk_height,
            |_| true,
        );

        for (key, pos) in references {
            self.structure_starts
                .entry(key)
                .or_insert_with(|| StructureInstance::Reference(pos.clone()));
            self.structure_references.push((key, pos));
        }

        self.stage = StagedChunkEnum::StructureReferences;
    }

    const fn start_cell_x(&self, horizontal_cell_block_count: i32) -> i32 {
        self.start_block_x() / horizontal_cell_block_count
    }

    const fn start_cell_z(&self, horizontal_cell_block_count: i32) -> i32 {
        self.start_block_z() / horizontal_cell_block_count
    }

    const fn start_block_x(&self) -> i32 {
        start_block_x(self.x)
    }

    const fn start_block_z(&self) -> i32 {
        start_block_z(self.z)
    }
}

impl BlockAccessor for ProtoChunk {
    fn get_block(&self, position: &BlockPos) -> &'static Block {
        self.get_block_state(&position.0).to_block()
    }

    fn get_block_state(&self, position: &BlockPos) -> &'static BlockState {
        self.get_block_state(&position.0).to_state()
    }

    fn get_block_state_id(&self, position: &BlockPos) -> BlockStateId {
        self.get_block_state(&position.0)
    }

    fn get_block_and_state(&self, position: &BlockPos) -> (&'static Block, &'static BlockState) {
        let id = self.get_block_state(&position.0);
        BlockState::from_id_with_block(id)
    }
}

impl BlockPlacer for ProtoChunk {
    fn get_block_state(&self, pos: &Vector3<i32>) -> BlockStateId {
        self.get_block_state(pos)
    }

    fn set_block_state(&mut self, pos: &Vector3<i32>, state: &BlockState) {
        Self::set_block_state(self, pos.x, pos.y, pos.z, state);
    }

    fn add_block_entity(&mut self, nbt: NbtCompound) {
        self.add_block_entity(nbt);
    }

    fn add_template_entity(&mut self, nbt: NbtCompound, finalize: bool) {
        self.add_template_entity(nbt, finalize);
    }

    fn get_height(&self, heightmap: HeightMap, x: i32, z: i32) -> Option<i32> {
        Some(self.get_top_y(&heightmap, x, z))
    }
}

impl GenerationCache for ProtoChunk {
    fn contains_feature_position(&self, pos: BlockPos) -> bool {
        let bottom = i32::from(self.bottom_y());
        pos.0.x >> 4 == self.x
            && pos.0.z >> 4 == self.z
            && (bottom..bottom + i32::from(self.height())).contains(&pos.0.y)
    }

    fn get_center_chunk_mut(&mut self) -> &mut ProtoChunk {
        self
    }
    fn get_center_chunk(&self) -> &ProtoChunk {
        self
    }
    fn get_chunk_mut(&mut self, cx: i32, cz: i32) -> Option<&mut ProtoChunk> {
        (cx == self.x && cz == self.z).then_some(self)
    }
    fn get_chunk(&self, cx: i32, cz: i32) -> Option<&ProtoChunk> {
        (cx == self.x && cz == self.z).then_some(self)
    }
    fn try_get_proto_chunk(&self, cx: i32, cz: i32) -> Option<&ProtoChunk> {
        self.get_chunk(cx, cz)
    }
    fn get_block_state(&self, pos: &Vector3<i32>) -> BlockStateId {
        Self::get_block_state(self, pos)
    }
    fn get_fluid_and_fluid_state(&self, pos: &Vector3<i32>) -> (&'static Fluid, FluidState) {
        Fluid::fluid_state_of(GenerationCache::get_block_state(self, pos))
    }
    fn set_block_state(&mut self, pos: &Vector3<i32>, block_state: &BlockState) {
        Self::set_block_state(self, pos.x, pos.y, pos.z, block_state);
    }
    fn add_block_entity(&mut self, _pos: &Vector3<i32>, nbt: NbtCompound) {
        self.add_block_entity(nbt);
    }
    fn top_motion_blocking_block_height_exclusive(&self, x: i32, z: i32) -> i32 {
        Self::top_motion_blocking_block_height_exclusive(self, x, z)
    }
    fn top_motion_blocking_block_no_leaves_height_exclusive(&self, x: i32, z: i32) -> i32 {
        Self::top_motion_blocking_block_no_leaves_height_exclusive(self, x, z)
    }
    fn get_top_y(&self, heightmap: &HeightMap, x: i32, z: i32) -> i32 {
        Self::get_top_y(self, heightmap, x, z)
    }
    fn top_block_height_exclusive(&self, x: i32, z: i32) -> i32 {
        Self::top_block_height_exclusive(self, x, z)
    }
    fn top_block_wg_height_exclusive(&self, x: i32, z: i32) -> i32 {
        Self::top_block_wg_height_exclusive(self, x, z)
    }
    fn ocean_floor_height_exclusive(&self, x: i32, z: i32) -> i32 {
        Self::ocean_floor_height_exclusive(self, x, z)
    }
    fn ocean_floor_wg_height_exclusive(&self, x: i32, z: i32) -> i32 {
        Self::ocean_floor_wg_height_exclusive(self, x, z)
    }
    fn is_air(&self, local_pos: &Vector3<i32>) -> bool {
        self.is_air(local_pos)
    }
    fn get_sky_light_level(&self, pos: &BlockPos) -> u8 {
        proto_light::<SkyLightProvider>(self, pos)
    }
    fn get_block_light_level(&self, pos: &BlockPos) -> u8 {
        proto_light::<BlockLightProvider>(self, pos)
    }
    fn get_biome_for_terrain_gen(&self, x: i32, y: i32, z: i32) -> &'static Biome {
        let biome_pos = self.get_terrain_gen_biome_pos(x, y, z);
        Self::get_biome(self, biome_pos.x, biome_pos.y, biome_pos.z)
    }
    fn get_blending_data(
        &self,
        _cx: i32,
        _cz: i32,
    ) -> Option<&crate::generation::blender::blending_data::BlendingData> {
        None
    }
    fn get_sea_level(&self) -> i32 {
        Self::get_sea_level(self)
    }
}

fn structure_entity_position(nbt: &NbtCompound) -> Option<(i32, i32, i32)> {
    let pos = nbt.get_list("Pos")?;
    let coordinate = |index: usize| {
        pos.get(index)?
            .extract_double()
            .map(|value| value.floor() as i32)
    };
    Some((coordinate(0)?, coordinate(1)?, coordinate(2)?))
}
