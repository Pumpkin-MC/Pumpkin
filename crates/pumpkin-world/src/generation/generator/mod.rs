use pumpkin_data::BlockState;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::material_rule::MaterialRule;
use pumpkin_data::noise_router::BaseNoiseRouters;
use pumpkin_data::noise_settings::NoiseSettings;

use super::noise::router::proto_noise_router::ProtoNoiseRouters;
use crate::generation::proto_chunk::TerrainCache;
use crate::generation::{GlobalRandomConfig, Seed};

pub mod biome_finder;
pub mod structure_finder;

pub trait GeneratorInit {
    fn new(seed: Seed, dimension: Dimension) -> Self;
}

use pumpkin_data::structures::{StructureKeys, StructurePlacementCalculator, StructureSet};
use rustc_hash::{FxHashMap, FxHashSet};

use std::sync::Arc;

use crate::chunk_system::StagedChunkEnum;
use crate::generation::proto_chunk::ProtoChunk;

pub mod flat;

#[derive(Clone, Debug)]
pub struct FlatLayer {
    pub block: String,
    pub height: i32,
}

pub trait CustomChunkGenerator: Send + Sync {
    fn dimension(&self) -> &Dimension;
    fn seed(&self) -> u64;
    fn default_block(&self) -> &'static BlockState {
        pumpkin_data::Block::AIR.default_state
    }
    fn biome_mixer_seed(&self) -> i64 {
        0
    }
    fn global_structure_cache(
        &self,
    ) -> Option<&crate::generation::structure::placement::GlobalStructureCache> {
        None
    }

    fn step_to_biomes(&self, chunk: &mut ProtoChunk) {
        chunk.stage = StagedChunkEnum::Biomes;
    }

    fn step_to_noise(&self, chunk: &mut ProtoChunk) {
        chunk.stage = StagedChunkEnum::Noise;
    }

    fn step_to_surface(&self, chunk: &mut ProtoChunk) {
        chunk.stage = StagedChunkEnum::Surface;
    }

    fn step_to_carvers(&self, chunk: &mut ProtoChunk) {
        chunk.prime_heightmaps();
        chunk.snapshot_wg_heightmaps();
        chunk.stage = StagedChunkEnum::Carvers;
    }

    fn step_to_features(
        &self,
        cache: &mut crate::chunk_system::generation_cache::Cache,
        _block_registry: &dyn crate::world::WorldPortalExt,
    ) {
        let mid = ((cache.size * cache.size) >> 1) as usize;
        cache.chunks[mid].get_proto_chunk_mut().stage = StagedChunkEnum::Features;
    }

    fn step_to_biomes_with_vanilla(
        &self,
        chunk: &mut ProtoChunk,
        _vanilla: Option<&VanillaGenerator>,
        _run_vanilla: Option<&dyn Fn(&mut ProtoChunk)>,
    ) {
        self.step_to_biomes(chunk);
    }

    fn step_to_noise_with_vanilla(
        &self,
        chunk: &mut ProtoChunk,
        _vanilla: Option<&VanillaGenerator>,
        _run_vanilla: Option<&dyn Fn(&mut ProtoChunk)>,
    ) {
        self.step_to_noise(chunk);
    }

    fn step_to_surface_with_vanilla(
        &self,
        chunk: &mut ProtoChunk,
        _vanilla: Option<&VanillaGenerator>,
        _run_vanilla: Option<&dyn Fn(&mut ProtoChunk)>,
    ) {
        self.step_to_surface(chunk);
    }

    fn step_to_carvers_with_vanilla(
        &self,
        chunk: &mut ProtoChunk,
        _vanilla: Option<&VanillaGenerator>,
        _run_vanilla: Option<&dyn Fn(&mut ProtoChunk)>,
    ) {
        self.step_to_carvers(chunk);
    }

    fn step_to_features_with_vanilla(
        &self,
        cache: &mut crate::chunk_system::generation_cache::Cache,
        block_registry: &dyn crate::world::WorldPortalExt,
        _vanilla: Option<&VanillaGenerator>,
        _run_vanilla: Option<&dyn Fn(&mut crate::chunk_system::generation_cache::Cache)>,
    ) {
        self.step_to_features(cache, block_registry);
    }

    fn set_structure_starts(&self, _chunk: &mut ProtoChunk) {}
    fn set_structure_references(&self, _chunk: &mut ProtoChunk) {}

    fn find_spawn_position(&self) -> Option<pumpkin_util::math::position::BlockPos> {
        None
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PhaseMode {
    /// Run vanilla generation directly without invoking the custom generator.
    #[default]
    Vanilla,
    /// Delegate to the custom generator, which may optionally invoke `run_vanilla()`.
    Custom,
    /// Skip this stage completely.
    Skip,
}

impl PhaseMode {
    #[must_use]
    pub const fn is_vanilla(self) -> bool {
        matches!(self, Self::Vanilla)
    }

    #[must_use]
    pub const fn is_custom(self) -> bool {
        matches!(self, Self::Custom)
    }

    #[must_use]
    pub const fn is_skip(self) -> bool {
        matches!(self, Self::Skip)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GeneratorPhases {
    pub biomes: PhaseMode,
    pub noise: PhaseMode,
    pub surface: PhaseMode,
    pub carvers: PhaseMode,
    pub features: PhaseMode,
    pub vanilla_structures: bool,
}

impl Default for GeneratorPhases {
    fn default() -> Self {
        Self {
            biomes: PhaseMode::Vanilla,
            noise: PhaseMode::Vanilla,
            surface: PhaseMode::Vanilla,
            carvers: PhaseMode::Vanilla,
            features: PhaseMode::Vanilla,
            vanilla_structures: true,
        }
    }
}

impl GeneratorPhases {
    /// Whether any stage may invoke vanilla generation (either directly or via `run_vanilla()`).
    #[must_use]
    pub const fn uses_vanilla(self) -> bool {
        !self.biomes.is_skip()
            || !self.noise.is_skip()
            || !self.surface.is_skip()
            || !self.carvers.is_skip()
            || !self.features.is_skip()
            || self.vanilla_structures
    }
}

pub struct HybridChunkGenerator {
    pub vanilla: Option<Box<VanillaGenerator>>,
    pub custom: Arc<dyn CustomChunkGenerator>,
    pub phases: GeneratorPhases,
}

pub enum WorldGenerator {
    Noise(Box<VanillaGenerator>),
    Flat(Box<flat::FlatGenerator>),
    Custom(Arc<dyn CustomChunkGenerator>),
    Hybrid(Box<HybridChunkGenerator>),
}

impl WorldGenerator {
    #[must_use]
    pub fn dimension(&self) -> &Dimension {
        match self {
            Self::Noise(noise_gen) => &noise_gen.dimension,
            Self::Flat(flat_gen) => &flat_gen.dimension,
            Self::Custom(custom_gen) => custom_gen.dimension(),
            Self::Hybrid(hybrid) => hybrid.custom.dimension(),
        }
    }

    #[must_use]
    pub fn seed(&self) -> u64 {
        match self {
            Self::Noise(noise_gen) => noise_gen.random_config.seed,
            Self::Flat(flat_gen) => flat_gen.seed,
            Self::Custom(custom_gen) => custom_gen.seed(),
            Self::Hybrid(hybrid) => hybrid.custom.seed(),
        }
    }

    /// See [`VanillaGenerator::can_locate_structure`]. Other generators keep every structure.
    #[must_use]
    pub fn can_locate_structure(&self, set_index: usize, key: StructureKeys) -> bool {
        match self {
            Self::Noise(noise_gen) => noise_gen.can_locate_structure(set_index, key),
            Self::Hybrid(hybrid) if hybrid.phases.vanilla_structures => hybrid
                .vanilla
                .as_deref()
                .is_none_or(|v| v.can_locate_structure(set_index, key)),
            Self::Flat(_) | Self::Custom(_) | Self::Hybrid(_) => true,
        }
    }

    /// Whether a piece of one of the `wanted` structures covers `pos`. Only noise worlds
    /// generate structures.
    #[must_use]
    pub fn has_structure_piece_at(
        &self,
        pos: pumpkin_util::math::position::BlockPos,
        wanted: &[StructureKeys],
    ) -> bool {
        match self {
            Self::Noise(noise_gen) => noise_gen.has_structure_piece_at(pos, wanted),
            Self::Hybrid(hybrid) if hybrid.phases.vanilla_structures => hybrid
                .vanilla
                .as_deref()
                .is_some_and(|v| v.has_structure_piece_at(pos, wanted)),
            Self::Flat(_) | Self::Custom(_) | Self::Hybrid(_) => false,
        }
    }

    #[must_use]
    pub fn global_structure_cache(
        &self,
    ) -> Option<&crate::generation::structure::placement::GlobalStructureCache> {
        match self {
            Self::Noise(noise_gen) => Some(&noise_gen.global_structure_cache),
            Self::Flat(_) => None,
            Self::Custom(custom_gen) => custom_gen.global_structure_cache(),
            Self::Hybrid(hybrid) => hybrid
                .vanilla
                .as_deref()
                .filter(|_| hybrid.phases.vanilla_structures)
                .map(|v| &v.global_structure_cache)
                .or_else(|| hybrid.custom.global_structure_cache()),
        }
    }

    #[must_use]
    pub fn find_spawn_position(&self) -> pumpkin_util::math::position::BlockPos {
        match self {
            Self::Noise(noise_gen) => noise_gen.find_spawn_position(),
            Self::Custom(custom_gen) => custom_gen
                .find_spawn_position()
                .unwrap_or(pumpkin_util::math::position::BlockPos::ZERO),
            Self::Hybrid(hybrid) => hybrid
                .custom
                .find_spawn_position()
                .or_else(|| {
                    hybrid
                        .vanilla
                        .as_deref()
                        .map(VanillaGenerator::find_spawn_position)
                })
                .unwrap_or(pumpkin_util::math::position::BlockPos::ZERO),
            Self::Flat(_) => pumpkin_util::math::position::BlockPos::ZERO,
        }
    }
}

pub struct VanillaGenerator {
    pub random_config: GlobalRandomConfig,
    pub base_router: ProtoNoiseRouters,
    pub dimension: Dimension,
    pub settings: &'static NoiseSettings,
    pub surface_rule: &'static MaterialRule,
    pub biome_supplier: crate::biome::ActiveBiomeSupplier,
    pub biome_mixer_seed: i64,

    pub terrain_cache: TerrainCache,

    pub default_block: &'static BlockState,

    pub global_structure_cache: crate::generation::structure::placement::GlobalStructureCache,
    pub structure_calculator: StructurePlacementCalculator,
    pub structure_allowed_biomes: FxHashMap<usize, Vec<u16>>,
    pub enabled_structure_sets: FxHashSet<usize>,
    pub uniform_carvers: Option<&'static [&'static pumpkin_data::carver::CarverConfig]>,
    pub possible_biomes: FxHashSet<u16>,
}

impl VanillaGenerator {
    /// Whether `/locate` may look for `key` through the set at `set_index`, like vanilla
    /// `ChunkGeneratorStructureState.getPlacementsForStructure`: the set has to generate in
    /// this dimension and one of the structure's own biomes has to be possible here.
    #[must_use]
    pub fn can_locate_structure(&self, set_index: usize, key: StructureKeys) -> bool {
        self.enabled_structure_sets.contains(&set_index)
            && ProtoChunk::structure_biomes(key)
                .iter()
                .any(|biome| self.possible_biomes.contains(biome))
    }

    /// Whether a piece of one of the `wanted` structures covers `pos`.
    #[must_use]
    pub fn has_structure_piece_at(
        &self,
        pos: pumpkin_util::math::position::BlockPos,
        wanted: &[StructureKeys],
    ) -> bool {
        let dimension = &self.dimension;
        let bottom_y = dimension.min_y as i8;
        let shape = self
            .settings
            .shape
            .trim_height(bottom_y, (dimension.min_y + dimension.height) as u16);
        let min_y = i32::from(shape.min_y.max(bottom_y));
        let height = shape.height.min(dimension.height as u16);
        ProtoChunk::structure_references_in_chunk(
            self,
            pos.0.x >> 4,
            pos.0.z >> 4,
            min_y,
            height,
            |key| wanted.contains(&key),
        )
        .iter()
        .any(|(_, collector)| {
            collector
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pieces
                .iter()
                .any(|piece| piece.bounding_box().contains_pos(&pos.0))
        })
    }

    #[must_use]
    pub fn sample_biome_id(&self, block_x: i32, block_y: i32, block_z: i32) -> u8 {
        use crate::biome::BiomeSupplier;

        let mut sampler =
            crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler::generate(
                &self.base_router.multi_noise,
            );
        self.biome_supplier
            .biome(block_x >> 2, block_y >> 2, block_z >> 2, &mut sampler)
            .id
    }

    #[must_use]
    pub fn sample_surface_height(&self, block_x: i32, block_z: i32) -> i32 {
        use crate::generation::noise::router::surface_height_sampler::{
            SurfaceHeightEstimateSampler, SurfaceHeightSamplerBuilderOptions,
        };

        let shape = &self.settings.shape;
        let mut estimator = SurfaceHeightEstimateSampler::generate(
            &self.base_router.surface_estimator,
            &SurfaceHeightSamplerBuilderOptions::new(
                i32::from(shape.min_y),
                i32::from(shape.max_y()),
                shape.vertical_cell_block_count() as usize,
            ),
        );
        estimator.estimate_height(block_x, block_z)
    }

    #[must_use]
    pub fn find_spawn_position(&self) -> pumpkin_util::math::position::BlockPos {
        if self.settings.spawn_target.is_empty() {
            return pumpkin_util::math::position::BlockPos::ZERO;
        }
        let mut sampler =
            crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler::generate(
                &self.base_router.multi_noise,
            );
        crate::biome::position_finder::SpawnFinder::find_spawn_position(
            self.settings.spawn_target,
            &mut sampler,
        )
    }

    #[must_use]
    pub fn new_with_settings(
        seed: Seed,
        dimension: Dimension,
        settings_name: Option<&str>,
    ) -> Self {
        Self::new_with_all_settings(seed, dimension, settings_name, None, None)
    }

    #[must_use]
    pub fn new_with_all_settings(
        seed: Seed,
        dimension: Dimension,
        settings_name: Option<&str>,
        biome_source: Option<&crate::world_info::BiomeSource>,
        structure_overrides: Option<&[String]>,
    ) -> Self {
        let settings = settings_name
            .and_then(NoiseSettings::from_name)
            .unwrap_or_else(|| NoiseSettings::from_dimension(&dimension));
        let surface_rule = settings_name
            .and_then(MaterialRule::from_name)
            .unwrap_or_else(|| MaterialRule::from_dimension(&dimension));
        let biome_supplier =
            crate::biome::ActiveBiomeSupplier::from_biome_source(biome_source, &dimension);
        let random_config = GlobalRandomConfig::new(seed.0, settings.legacy_random_source);

        let base = settings_name
            .and_then(BaseNoiseRouters::from_name)
            .unwrap_or_else(|| BaseNoiseRouters::from_dimension(&dimension));
        let terrain_cache = TerrainCache::from_random(&random_config);

        let default_block = settings.default_block;
        let base_router = ProtoNoiseRouters::generate(base, &random_config);
        let biome_mixer_seed = crate::biome::hash_seed(seed.0);

        let mut structure_allowed_biomes = FxHashMap::default();
        for (i, set) in StructureSet::ALL.iter().enumerate() {
            structure_allowed_biomes.insert(
                i,
                crate::generation::proto_chunk::ProtoChunk::get_allowed_biomes(set),
            );
        }

        let possible_biomes = biome_supplier.possible_biomes();
        let uniform_carvers = {
            let mut iter = possible_biomes
                .iter()
                .filter_map(|&id| pumpkin_data::chunk::Biome::from_id(id as u8).map(|b| b.carvers));
            iter.next().map_or(Some(&[][..]), |first| {
                iter.all(|carvers| {
                    std::ptr::eq(first, carvers)
                        || (first.len() == carvers.len()
                            && first
                                .iter()
                                .zip(carvers.iter())
                                .all(|(&a, &b)| std::ptr::eq(a, b)))
                })
                .then_some(first)
            })
        };
        let enabled_structure_sets = StructureSet::NAMES
            .iter()
            .enumerate()
            .filter_map(|(index, &name)| {
                let has_biomes = structure_allowed_biomes[&index]
                    .iter()
                    .any(|biome| possible_biomes.contains(biome));
                let selected = structure_overrides.is_none_or(|overrides| {
                    overrides
                        .iter()
                        .any(|value| value.strip_prefix("minecraft:").unwrap_or(value) == name)
                });
                (has_biomes && selected).then_some(index)
            })
            .collect();

        let global_structure_cache = if dimension == Dimension::OVERWORLD {
            let pumpkin_data::structures::StructurePlacementType::ConcentricRings(rings) =
                &StructureSet::STRONGHOLDS.placement.placement_type
            else {
                unreachable!()
            };
            crate::generation::structure::placement::GlobalStructureCache::with_background_strongholds(
                seed.0 as i64,
                rings,
                &base_router.multi_noise,
            )
        } else {
            crate::generation::structure::placement::GlobalStructureCache::new()
        };

        Self {
            random_config,
            base_router,
            dimension,
            settings,
            surface_rule,
            biome_supplier,
            biome_mixer_seed,
            terrain_cache,
            default_block,
            global_structure_cache,
            structure_calculator: StructurePlacementCalculator::new(seed.0 as i64),
            structure_allowed_biomes,
            enabled_structure_sets,
            uniform_carvers,
            possible_biomes,
        }
    }
}

impl GeneratorInit for VanillaGenerator {
    fn new(seed: Seed, dimension: Dimension) -> Self {
        Self::new_with_settings(seed, dimension, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanilla_generator_settings() {
        let seed = Seed(42);

        // Default overworld
        let default_gen = VanillaGenerator::new_with_settings(seed, Dimension::OVERWORLD, None);
        assert_eq!(*default_gen.settings, NoiseSettings::OVERWORLD);

        // Amplified preset
        let amplified_gen = VanillaGenerator::new_with_settings(
            seed,
            Dimension::OVERWORLD,
            Some("minecraft:amplified"),
        );
        assert_eq!(*amplified_gen.settings, NoiseSettings::AMPLIFIED);

        // Large biomes preset
        let large_biomes_gen = VanillaGenerator::new_with_settings(
            seed,
            Dimension::OVERWORLD,
            Some("minecraft:large_biomes"),
        );
        assert_eq!(*large_biomes_gen.settings, NoiseSettings::LARGE_BIOMES);

        // Nether
        let nether_gen = VanillaGenerator::new_with_settings(
            seed,
            Dimension::THE_NETHER,
            Some("minecraft:nether"),
        );
        assert_eq!(*nether_gen.settings, NoiseSettings::NETHER);

        // End
        let end_gen =
            VanillaGenerator::new_with_settings(seed, Dimension::THE_END, Some("minecraft:end"));
        assert_eq!(*end_gen.settings, NoiseSettings::END);
    }

    #[test]
    fn vanilla_generator_structure_overrides() {
        let seed = Seed(42);

        // Default biome source keeps only compatible structure sets.
        let all_gen =
            VanillaGenerator::new_with_all_settings(seed, Dimension::OVERWORLD, None, None, None);
        assert!(!all_gen.enabled_structure_sets.is_empty());

        // Overrides with villages only
        let village_overrides = vec!["minecraft:villages".to_string()];
        let filtered_gen = VanillaGenerator::new_with_all_settings(
            seed,
            Dimension::OVERWORLD,
            None,
            None,
            Some(&village_overrides),
        );
        let enabled = filtered_gen.enabled_structure_sets;
        let village_idx = StructureSet::NAMES
            .iter()
            .position(|&n| n == "villages")
            .unwrap();
        let mineshaft_idx = StructureSet::NAMES
            .iter()
            .position(|&n| n == "mineshafts")
            .unwrap();
        assert!(enabled.contains(&village_idx));
        assert!(!enabled.contains(&mineshaft_idx));

        let void_source = crate::world_info::BiomeSource::Fixed {
            biome: "minecraft:the_void".to_string(),
            biome_type: "minecraft:fixed".to_string(),
        };
        let void_gen = VanillaGenerator::new_with_all_settings(
            seed,
            Dimension::OVERWORLD,
            None,
            Some(&void_source),
            Some(&village_overrides),
        );
        assert!(void_gen.enabled_structure_sets.is_empty());
    }

    #[test]
    fn other_dimensions_do_not_calculate_overworld_strongholds() {
        for dimension in [Dimension::THE_NETHER, Dimension::THE_END] {
            let generator = VanillaGenerator::new(Seed(42), dimension);
            let world_gen = WorldGenerator::Noise(Box::new(generator));
            let mut chunk = ProtoChunk::new(0, 0, &world_gen);
            let WorldGenerator::Noise(generator) = &world_gen else {
                unreachable!()
            };
            chunk.step_to_biomes(generator);
            chunk.set_structure_starts(generator);
            chunk.set_structure_references(generator);
            assert!(
                generator
                    .global_structure_cache
                    .get_stronghold_chunks()
                    .is_empty()
            );
        }
    }

    #[test]
    fn vanilla_generator_fixed_biome_source() {
        use crate::biome::BiomeSupplier;

        let seed = Seed(42);
        let biome_source = crate::world_info::BiomeSource::Fixed {
            biome: "minecraft:desert".to_string(),
            biome_type: "minecraft:fixed".to_string(),
        };

        let desert_gen = VanillaGenerator::new_with_all_settings(
            seed,
            Dimension::OVERWORLD,
            None,
            Some(&biome_source),
            None,
        );

        let mut sampler =
            crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler::generate(
                &desert_gen.base_router.multi_noise,
            );
        let sampled_biome = desert_gen.biome_supplier.biome(0, 64, 0, &mut sampler);
        assert_eq!(sampled_biome.registry_id, "desert");
    }

    #[test]
    fn hybrid_generator_phase_routing() {
        let all_skip = GeneratorPhases {
            biomes: PhaseMode::Skip,
            noise: PhaseMode::Skip,
            surface: PhaseMode::Skip,
            carvers: PhaseMode::Skip,
            features: PhaseMode::Skip,
            vanilla_structures: false,
        };
        assert!(!all_skip.uses_vanilla());

        let mixed = GeneratorPhases {
            surface: PhaseMode::Custom,
            carvers: PhaseMode::Skip,
            features: PhaseMode::Custom,
            ..GeneratorPhases::default()
        };
        assert!(mixed.uses_vanilla());
        assert!(mixed.biomes.is_vanilla());
        assert!(mixed.surface.is_custom());
        assert!(mixed.carvers.is_skip());
        assert!(mixed.features.is_custom());
        assert!(mixed.vanilla_structures);
    }

    #[test]
    fn custom_carvers_step_updates_wg_heightmaps_after_carving_surface() {
        struct NoopGenerator {
            dimension: Dimension,
        }

        impl CustomChunkGenerator for NoopGenerator {
            fn dimension(&self) -> &Dimension {
                &self.dimension
            }

            fn seed(&self) -> u64 {
                0
            }
        }

        let custom = Arc::new(NoopGenerator {
            dimension: Dimension::OVERWORLD,
        });
        let generator = WorldGenerator::Custom(custom.clone());
        let mut chunk = ProtoChunk::new(0, 0, &generator);
        let stone = pumpkin_data::Block::STONE.default_state;
        let air = pumpkin_data::Block::AIR.default_state;

        // Setting air doesn't lower the heightmaps, only `step_to_carvers` re-primes them.
        for y in 0..=80 {
            chunk.set_block_state(4, y, 4, stone);
        }
        for y in 65..=80 {
            chunk.set_block_state(4, y, 4, air);
        }

        custom.step_to_carvers(&mut chunk);

        assert_eq!(chunk.top_block_wg_height_exclusive(4, 4), 65);
        assert_eq!(chunk.ocean_floor_wg_height_exclusive(4, 4), 65);
    }
}
