use pumpkin_data::BlockState;
use pumpkin_data::chunk::Biome;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::material_rule::MaterialRule;
use pumpkin_data::noise_router::BaseNoiseRouters;
use pumpkin_data::noise_settings::NoiseSettings;

use super::noise::router::proto_noise_router::ProtoNoiseRouters;
use crate::biome::BiomeSupplier;
use crate::generation::proto_chunk::TerrainCache;
use crate::generation::structure::height_sampler::NoiseHeightSampler;
use crate::generation::structure::placement::StructureStartCache;
use crate::generation::structure::structures::HeightSampler;
use crate::generation::{GlobalRandomConfig, Seed};

mod base_structure_terrain;
pub mod biome_finder;
pub mod structure_finder;

use base_structure_terrain::{BaseBiomeSupplier, BaseHeightSampler};

pub trait GeneratorInit {
    fn new(seed: Seed, dimension: Dimension) -> Self;
}

use pumpkin_data::structures::{
    GenerationStep, StructureKeys, StructurePlacementCalculator, StructureSet,
};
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

#[derive(Debug, PartialEq, Eq)]
pub struct StructureQueryFailed;

/// The decoration steps whose placed features run. Bit `n` is the step with ordinal `n` (see
/// [`GenerationStep`]); structures are placed in every step regardless.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureSteps(u16);

impl FeatureSteps {
    pub const ALL: Self = Self((1 << Self::COUNT) - 1);
    pub const COUNT: usize = GenerationStep::TopLayerModification.ordinal() + 1;

    /// `None` when `bits` names a step that doesn't exist.
    #[must_use]
    pub const fn from_bits(bits: u32) -> Option<Self> {
        if bits & !(Self::ALL.0 as u32) != 0 {
            return None;
        }
        Some(Self(bits as u16))
    }

    #[must_use]
    pub const fn contains(self, step: usize) -> bool {
        step < Self::COUNT && self.0 & (1 << step) != 0
    }
}

/// Runs vanilla decoration of the selected steps on a region.
pub type VanillaFeatures<'a> =
    dyn Fn(&mut crate::chunk_system::generation_cache::Cache, FeatureSteps) + 'a;

pub trait CustomChunkGenerator: Send + Sync {
    fn dimension(&self) -> &Dimension;
    fn seed(&self) -> u64;
    /// Drop spare instances when the generation queue has stayed idle.
    fn trim_idle_workers(&self) {}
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
    ) -> bool {
        self.step_to_noise(chunk);
        true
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
        _run_vanilla: Option<&VanillaFeatures<'_>>,
    ) {
        self.step_to_features(cache, block_registry);
    }

    fn set_structure_starts(&self, _chunk: &mut ProtoChunk) {}
    fn set_structure_references(&self, _chunk: &mut ProtoChunk) {}

    fn find_spawn_position(&self) -> Option<pumpkin_util::math::position::BlockPos> {
        None
    }

    /// Top solid block this generator makes at `(x, z)`, so vanilla structures are placed on its
    /// terrain. `None` keeps vanilla's estimate.
    fn structure_surface(&self, _x: i32, _z: i32) -> Result<Option<i32>, StructureQueryFailed> {
        Ok(None)
    }

    /// Biome this generator gives the block at `(x, y, z)`, for vanilla structure biome checks.
    /// `None` keeps the vanilla biome source.
    fn structure_biome(
        &self,
        _x: i32,
        _y: i32,
        _z: i32,
    ) -> Result<Option<&'static Biome>, StructureQueryFailed> {
        Ok(None)
    }

    /// Workers with no biome query export can skip probing individual samples.
    fn supports_biome_query(&self) -> bool {
        true
    }

    /// Raw ID of the biome this generator puts at block `(x, y, z)`, for biome searches.
    /// Return `None` to delegate this sample to the vanilla source, if present.
    fn biome_id_at(&self, _x: i32, _y: i32, _z: i32) -> Result<Option<u8>, StructureQueryFailed> {
        Err(StructureQueryFailed)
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

/// Phases an overlay runs in. Overlays always run after the base generator of the phase.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OverlayPhases {
    pub biomes: bool,
    pub noise: bool,
    pub surface: bool,
    pub carvers: bool,
    pub features: bool,
}

/// A custom generator layered on top of a world's base generator.
#[derive(Clone)]
pub struct WorldgenOverlay {
    pub id: u32,
    pub priority: i32,
    /// Plugin that added the overlay, so its overlays can be dropped when it unloads.
    pub owner: Option<Arc<str>>,
    pub generator: Arc<dyn CustomChunkGenerator>,
    pub phases: OverlayPhases,
}

/// What vanilla structures are placed with: the generator, the starts found so far, and the
/// terrain and biomes they are checked against.
pub struct StructureContext<'a> {
    pub generator: &'a VanillaGenerator,
    pub(crate) starts: super::structure::placement::StructureStartLookup<'a>,
    pub(crate) enabled_sets: &'a FxHashSet<usize>,
    pub height_sampler: &'a mut dyn HeightSampler,
    pub biome_supplier: &'a dyn BiomeSupplier,
}

impl StructureContext<'_> {
    /// Whether a piece of one of the `wanted` structures covers `pos`.
    #[must_use]
    pub fn has_structure_piece_at(
        self,
        pos: pumpkin_util::math::position::BlockPos,
        wanted: &[StructureKeys],
    ) -> bool {
        let dimension = &self.generator.dimension;
        let bottom_y = dimension.min_y as i8;
        let shape = self
            .generator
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
}

/// A world generator made of an optional vanilla generator, a base generator that decides how
/// every phase runs, and overlays that add to the result.
///
/// Only the base can skip a phase or run vanilla. Overlays run after it in priority order
/// (lower first, ties in the order they were added) and get no `run_vanilla`.
#[derive(Clone)]
pub struct HybridChunkGenerator {
    pub vanilla: Option<Arc<VanillaGenerator>>,
    pub base: Option<Arc<dyn CustomChunkGenerator>>,
    pub phases: GeneratorPhases,
    pub overlays: Vec<WorldgenOverlay>,
    next_overlay_id: u32,
    /// Starts found on this base's terrain and biomes. A new base gets an empty cache.
    structure_starts: Arc<StructureStartCache>,
}

impl HybridChunkGenerator {
    #[must_use]
    pub fn new(
        vanilla: Option<Arc<VanillaGenerator>>,
        base: Option<Arc<dyn CustomChunkGenerator>>,
        phases: GeneratorPhases,
    ) -> Self {
        Self {
            vanilla,
            base,
            phases,
            overlays: Vec::new(),
            next_overlay_id: 0,
            structure_starts: Arc::default(),
        }
    }

    /// Wraps an existing world generator so overlays can be added to it. Returns `None` for flat
    /// worlds, which have no phases to layer on.
    #[must_use]
    pub fn from_world_generator(generator: &WorldGenerator) -> Option<Self> {
        match generator {
            WorldGenerator::Noise(vanilla) => Some(Self::new(
                Some(vanilla.clone()),
                None,
                GeneratorPhases::default(),
            )),
            WorldGenerator::Custom(custom) => Some(Self::new(
                None,
                Some(custom.clone()),
                GeneratorPhases {
                    biomes: PhaseMode::Custom,
                    noise: PhaseMode::Custom,
                    surface: PhaseMode::Custom,
                    carvers: PhaseMode::Custom,
                    features: PhaseMode::Custom,
                    vanilla_structures: false,
                },
            )),
            WorldGenerator::Hybrid(hybrid) => Some((**hybrid).clone()),
            WorldGenerator::Flat(_) => None,
        }
    }

    /// Replaces the vanilla and base generators and keeps the overlays.
    #[must_use]
    pub fn with_base(
        &self,
        vanilla: Option<Arc<VanillaGenerator>>,
        base: Option<Arc<dyn CustomChunkGenerator>>,
        phases: GeneratorPhases,
    ) -> Self {
        Self {
            vanilla,
            base,
            phases,
            overlays: self.overlays.clone(),
            next_overlay_id: self.next_overlay_id,
            structure_starts: Arc::default(),
        }
    }

    /// Adds an overlay and returns the new generator with the overlay's ID.
    #[must_use]
    pub fn with_overlay(
        &self,
        priority: i32,
        owner: Option<Arc<str>>,
        generator: Arc<dyn CustomChunkGenerator>,
        phases: OverlayPhases,
    ) -> (Self, u32) {
        let id = self.next_overlay_id;
        let mut next = self.clone();
        next.next_overlay_id = id.wrapping_add(1);
        next.overlays.push(WorldgenOverlay {
            id,
            priority,
            owner,
            generator,
            phases,
        });
        // Stable, so equal priorities keep the order they were added in.
        next.overlays.sort_by_key(|overlay| overlay.priority);
        (next, id)
    }

    /// Removes the overlays matching `remove`, or returns `None` if none match.
    #[must_use]
    pub fn without_overlays(&self, remove: impl Fn(&WorldgenOverlay) -> bool) -> Option<Self> {
        if !self.overlays.iter().any(&remove) {
            return None;
        }
        let mut next = self.clone();
        next.overlays.retain(|overlay| !remove(overlay));
        Some(next)
    }

    #[must_use]
    pub const fn uses_vanilla_structures(&self) -> bool {
        self.phases.vanilla_structures
    }

    #[must_use]
    pub fn uses_vanilla_biomes_only(&self) -> bool {
        self.phases.biomes.is_vanilla() && !self.has_biome_overlay()
    }

    fn has_biome_overlay(&self) -> bool {
        self.overlays.iter().any(|o| o.phases.biomes)
    }

    #[must_use]
    pub fn dimension(&self) -> &Dimension {
        match (&self.vanilla, &self.base) {
            (Some(vanilla), _) => &vanilla.dimension,
            (None, Some(base)) => base.dimension(),
            (None, None) => self
                .overlays
                .first()
                .map_or(&Dimension::OVERWORLD, |o| o.generator.dimension()),
        }
    }

    #[must_use]
    pub fn seed(&self) -> u64 {
        match (&self.vanilla, &self.base) {
            (Some(vanilla), _) => vanilla.random_config.seed,
            (None, Some(base)) => base.seed(),
            (None, None) => self.overlays.first().map_or(0, |o| o.generator.seed()),
        }
    }

    #[must_use]
    pub fn default_block(&self) -> &'static BlockState {
        match (&self.vanilla, &self.base) {
            (Some(vanilla), _) => vanilla.default_block,
            (None, Some(base)) => base.default_block(),
            (None, None) => pumpkin_data::Block::AIR.default_state,
        }
    }

    #[must_use]
    pub fn biome_mixer_seed(&self) -> i64 {
        match (&self.vanilla, &self.base) {
            (Some(vanilla), _) => vanilla.biome_mixer_seed,
            (None, Some(base)) => base.biome_mixer_seed(),
            (None, None) => 0,
        }
    }

    #[must_use]
    pub fn find_spawn_position(&self) -> Option<pumpkin_util::math::position::BlockPos> {
        self.base
            .as_ref()
            .and_then(|base| base.find_spawn_position())
            .or_else(|| {
                self.vanilla
                    .as_deref()
                    .map(VanillaGenerator::find_spawn_position)
            })
    }

    /// Runs one single-chunk phase: the base as `mode` says, then every overlay in `overlay_on`.
    fn run_chunk_stage(
        &self,
        chunk: &mut ProtoChunk,
        mode: PhaseMode,
        overlay_on: impl Fn(OverlayPhases) -> bool,
        run_vanilla_fn: impl Fn(&VanillaGenerator, &mut ProtoChunk),
        run_custom_fn: impl Fn(
            &(dyn CustomChunkGenerator + 'static),
            &mut ProtoChunk,
            Option<&VanillaGenerator>,
            Option<&dyn Fn(&mut ProtoChunk)>,
        ) -> bool,
    ) -> bool {
        let vanilla = self.vanilla.as_deref();
        let completed = match (mode, vanilla, &self.base) {
            (PhaseMode::Vanilla, Some(vanilla), _) => {
                run_vanilla_fn(vanilla, chunk);
                true
            }
            (PhaseMode::Custom, Some(vanilla), Some(base)) => {
                let run_vanilla = |c: &mut ProtoChunk| run_vanilla_fn(vanilla, c);
                run_custom_fn(base.as_ref(), chunk, Some(vanilla), Some(&run_vanilla))
            }
            (PhaseMode::Custom, None, Some(base)) => {
                run_custom_fn(base.as_ref(), chunk, None, None)
            }
            _ => true,
        };
        if !completed {
            return false;
        }
        for overlay in self.overlays.iter().filter(|o| overlay_on(o.phases)) {
            run_custom_fn(overlay.generator.as_ref(), chunk, vanilla, None);
        }
        true
    }

    /// The base generator, when it makes the terrain vanilla structures are placed on.
    fn terrain_base(&self) -> Option<&dyn CustomChunkGenerator> {
        self.phases
            .noise
            .is_custom()
            .then_some(self.base.as_deref())
            .flatten()
    }

    /// The base generator, when it picks the biomes vanilla structures check.
    fn biome_base(&self) -> Option<&dyn CustomChunkGenerator> {
        self.phases
            .biomes
            .is_custom()
            .then_some(self.base.as_deref())
            .flatten()
    }

    /// Starts checked against another terrain or biome source can't be reused here.
    fn structure_starts<'a>(&'a self, vanilla: &'a VanillaGenerator) -> &'a StructureStartCache {
        if self.terrain_base().is_some() || self.biome_base().is_some() {
            &self.structure_starts
        } else {
            vanilla.global_structure_cache.structure_starts()
        }
    }

    /// Runs `f` with what vanilla structures are placed with in this world, or returns `None`
    /// when it places none.
    fn with_structure_context<R>(&self, f: impl FnOnce(StructureContext<'_>) -> R) -> Option<R> {
        let vanilla = self
            .vanilla
            .as_deref()
            .filter(|_| self.uses_vanilla_structures())?;
        let failed = std::cell::Cell::new(false);
        Some(f(StructureContext {
            generator: vanilla,
            enabled_sets: if self.biome_base().is_some() {
                &vanilla.configured_structure_sets
            } else {
                &vanilla.enabled_structure_sets
            },
            starts: self.structure_starts(vanilla).lookup(&failed),
            height_sampler: &mut BaseHeightSampler::new(vanilla, self.terrain_base(), &failed),
            biome_supplier: &BaseBiomeSupplier::new(vanilla, self.biome_base(), &failed),
        }))
    }

    pub(crate) fn run_structure_starts(&self, chunk: &mut ProtoChunk) {
        if self
            .with_structure_context(|ctx| chunk.set_structure_starts_in(ctx))
            .is_none()
        {
            if let Some(base) = &self.base {
                base.set_structure_starts(chunk);
            }
            chunk.stage = StagedChunkEnum::StructureStart;
        }
    }

    pub(crate) fn run_structure_references(&self, chunk: &mut ProtoChunk) {
        if self
            .with_structure_context(|ctx| chunk.set_structure_references_in(ctx))
            .is_none()
        {
            if let Some(base) = &self.base {
                base.set_structure_references(chunk);
            }
            chunk.stage = StagedChunkEnum::StructureReferences;
        }
    }

    pub(crate) fn run_biomes(&self, chunk: &mut ProtoChunk) {
        self.run_chunk_stage(
            chunk,
            self.phases.biomes,
            |p| p.biomes,
            |v, c| c.step_to_biomes(v),
            |base, chunk, vanilla, run| {
                base.step_to_biomes_with_vanilla(chunk, vanilla, run);
                true
            },
        );
        chunk.stage = StagedChunkEnum::Biomes;
    }

    pub(crate) fn run_noise(&self, chunk: &mut ProtoChunk) -> bool {
        if !self.run_chunk_stage(
            chunk,
            self.phases.noise,
            |p| p.noise,
            |v, c| c.step_to_noise(v),
            CustomChunkGenerator::step_to_noise_with_vanilla,
        ) {
            return false;
        }
        chunk.stage = StagedChunkEnum::Noise;
        true
    }

    pub(crate) fn run_surface(
        &self,
        chunk: &mut ProtoChunk,
        surface_biomes: &crate::chunk_system::generation_cache::SurfaceBiomeNeighborhood,
    ) {
        self.run_chunk_stage(
            chunk,
            self.phases.surface,
            |p| p.surface,
            |v, c| c.step_to_surface(v, surface_biomes),
            |base, chunk, vanilla, run| {
                base.step_to_surface_with_vanilla(chunk, vanilla, run);
                true
            },
        );
        chunk.stage = StagedChunkEnum::Surface;
    }

    pub(crate) fn run_carvers(&self, chunk: &mut ProtoChunk) {
        self.run_chunk_stage(
            chunk,
            self.phases.carvers,
            |p| p.carvers,
            |v, c| c.step_to_carvers(v),
            |base, chunk, vanilla, run| {
                base.step_to_carvers_with_vanilla(chunk, vanilla, run);
                true
            },
        );
        if self.phases.carvers.is_skip() || chunk.flat_surface_wg_height_map[0] == i16::MIN {
            chunk.prime_heightmaps();
            chunk.snapshot_wg_heightmaps();
        }
        chunk.stage = StagedChunkEnum::Carvers;
    }

    pub(crate) fn run_features(
        &self,
        cache: &mut crate::chunk_system::generation_cache::Cache,
        block_registry: &dyn crate::world::WorldPortalExt,
    ) {
        let vanilla = self.vanilla.as_deref();
        let run_vanilla_features = |cache: &mut crate::chunk_system::generation_cache::Cache,
                                    vanilla: &VanillaGenerator,
                                    steps: FeatureSteps| {
            ProtoChunk::generate_feature_steps(
                cache,
                block_registry,
                &vanilla.random_config,
                steps,
            );
        };
        match (self.phases.features, vanilla, &self.base) {
            (PhaseMode::Vanilla, Some(vanilla), _) => {
                run_vanilla_features(cache, vanilla, FeatureSteps::ALL);
            }
            (PhaseMode::Skip, Some(vanilla), _) if self.uses_vanilla_structures() => {
                ProtoChunk::generate_structures(cache, block_registry, &vanilla.random_config);
            }
            (PhaseMode::Custom, Some(vanilla), Some(base)) => {
                let vanilla_ran = std::cell::Cell::new(false);
                let run_vanilla = |c: &mut crate::chunk_system::generation_cache::Cache,
                                   steps: FeatureSteps| {
                    vanilla_ran.set(true);
                    run_vanilla_features(c, vanilla, steps);
                };
                base.step_to_features_with_vanilla(
                    cache,
                    block_registry,
                    Some(vanilla),
                    Some(&run_vanilla),
                );
                // Structures are their own setting, so they still go in when the worker skips
                // vanilla decoration.
                if !vanilla_ran.get() && self.uses_vanilla_structures() {
                    ProtoChunk::generate_structures(cache, block_registry, &vanilla.random_config);
                }
            }
            (PhaseMode::Custom, None, Some(base)) => {
                base.step_to_features_with_vanilla(cache, block_registry, None, None);
            }
            _ => {}
        }
        for overlay in self.overlays.iter().filter(|o| o.phases.features) {
            overlay
                .generator
                .step_to_features_with_vanilla(cache, block_registry, vanilla, None);
        }
        let mid = ((cache.size * cache.size) >> 1) as usize;
        cache.chunks[mid].get_proto_chunk_mut().stage = StagedChunkEnum::Features;
    }
}

pub enum WorldGenerator {
    Noise(Arc<VanillaGenerator>),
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
            Self::Hybrid(hybrid) => hybrid.dimension(),
        }
    }

    #[must_use]
    pub fn seed(&self) -> u64 {
        match self {
            Self::Noise(noise_gen) => noise_gen.random_config.seed,
            Self::Flat(flat_gen) => flat_gen.seed,
            Self::Custom(custom_gen) => custom_gen.seed(),
            Self::Hybrid(hybrid) => hybrid.seed(),
        }
    }

    /// See [`VanillaGenerator::can_locate_structure`]. Other generators keep every structure.
    #[must_use]
    pub fn can_locate_structure(&self, set_index: usize, key: StructureKeys) -> bool {
        match self {
            Self::Noise(noise_gen) => noise_gen.can_locate_structure(set_index, key),
            Self::Hybrid(hybrid) if hybrid.uses_vanilla_structures() => {
                hybrid.vanilla.as_deref().is_none_or(|v| {
                    if hybrid.biome_base().is_some() {
                        v.configured_structure_sets.contains(&set_index)
                    } else {
                        v.can_locate_structure(set_index, key)
                    }
                })
            }
            Self::Flat(_) | Self::Custom(_) | Self::Hybrid(_) => true,
        }
    }

    /// Samples a `width x width` grid of biome IDs at `(start_x + x) * step, y, (start_z + z) * step`.
    pub fn sample_biome_ids_grid(
        &self,
        start_x: i32,
        start_z: i32,
        step: i32,
        y: i32,
        width: usize,
        out: &mut [u8],
    ) {
        use crate::biome::BiomeSupplier;
        use pumpkin_data::chunk::Biome;

        let fill_vanilla = |noise_gen: &VanillaGenerator, out: &mut [u8]| {
            let mut sampler =
                crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler::generate(
                    &noise_gen.base_router.multi_noise,
                );
            let biome_y = y >> 2;
            for z in 0..width {
                let biome_z = ((start_z + z as i32) * step) >> 2;
                for x in 0..width {
                    let biome_x = ((start_x + x as i32) * step) >> 2;
                    out[z * width + x] = noise_gen
                        .biome_supplier
                        .biome(biome_x, biome_y, biome_z, &mut sampler)
                        .id;
                }
            }
        };

        match self {
            Self::Noise(noise_gen) => fill_vanilla(noise_gen, out),
            Self::Hybrid(hybrid) => {
                if let Some(vanilla) = hybrid.vanilla.as_deref() {
                    fill_vanilla(vanilla, out);
                } else {
                    out.fill(Biome::PLAINS.id);
                }
            }
            Self::Flat(flat_gen) => {
                let name = flat_gen
                    .biome
                    .strip_prefix("minecraft:")
                    .unwrap_or(&flat_gen.biome);
                let id = Biome::from_name(name).map_or(Biome::PLAINS.id, |b| b.id);
                out.fill(id);
            }
            Self::Custom(_) => out.fill(Biome::PLAINS.id),
        }
    }

    /// Runs `f` with what vanilla structures are placed with in this world, or returns `None`
    /// when it places none.
    pub fn with_structure_context<R>(
        &self,
        f: impl FnOnce(StructureContext<'_>) -> R,
    ) -> Option<R> {
        match self {
            Self::Noise(noise_gen) => Some(f(StructureContext {
                generator: noise_gen,
                starts: noise_gen
                    .global_structure_cache
                    .structure_starts()
                    .lookup(&std::cell::Cell::new(false)),
                enabled_sets: &noise_gen.enabled_structure_sets,
                height_sampler: &mut NoiseHeightSampler::new(noise_gen),
                biome_supplier: &noise_gen.biome_supplier,
            })),
            Self::Hybrid(hybrid) => hybrid.with_structure_context(f),
            Self::Flat(_) | Self::Custom(_) => None,
        }
    }

    /// Whether a piece of one of the `wanted` structures covers `pos`.
    #[must_use]
    pub fn has_structure_piece_at(
        &self,
        pos: pumpkin_util::math::position::BlockPos,
        wanted: &[StructureKeys],
    ) -> bool {
        self.with_structure_context(|ctx| ctx.has_structure_piece_at(pos, wanted))
            .unwrap_or(false)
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
                .filter(|_| hybrid.uses_vanilla_structures())
                .map(|v| &v.global_structure_cache)
                .or_else(|| {
                    hybrid
                        .base
                        .as_ref()
                        .and_then(|base| base.global_structure_cache())
                }),
        }
    }

    pub(crate) fn trim_idle_workers(&self) {
        match self {
            Self::Custom(worker) => worker.trim_idle_workers(),
            Self::Hybrid(hybrid) => {
                if let Some(base) = &hybrid.base {
                    base.trim_idle_workers();
                }
                for overlay in &hybrid.overlays {
                    overlay.generator.trim_idle_workers();
                }
            }
            _ => {}
        }
    }

    /// The vanilla generator of a noise or hybrid world, to share when the world gets a new one.
    #[must_use]
    pub fn vanilla(&self) -> Option<&Arc<VanillaGenerator>> {
        match self {
            Self::Noise(noise_gen) => Some(noise_gen),
            Self::Hybrid(hybrid) => hybrid.vanilla.as_ref(),
            Self::Flat(_) | Self::Custom(_) => None,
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
                .find_spawn_position()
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
    configured_structure_sets: FxHashSet<usize>,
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

    /// Vanilla's climate at every biome cell of a chunk, indexed like
    /// [`ProtoChunk::flat_biome_map`].
    #[must_use]
    pub fn sample_climate_cells(
        &self,
        chunk_x: i32,
        chunk_z: i32,
        bottom_y: i32,
        height: u16,
    ) -> Vec<crate::biome::multi_noise::NoiseValuePoint> {
        use crate::generation::biome_coords;

        let mut sampler =
            crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler::generate(
                &self.base_router.multi_noise,
            );
        let cells_xz = biome_coords::from_block(16);
        let cells_y = biome_coords::from_block(i32::from(height));
        let (x0, y0, z0) = (
            biome_coords::from_chunk(chunk_x),
            biome_coords::from_block(bottom_y),
            biome_coords::from_chunk(chunk_z),
        );
        let mut cells = Vec::with_capacity((cells_xz * cells_y * cells_xz) as usize);
        for x in 0..cells_xz {
            for y in 0..cells_y {
                for z in 0..cells_xz {
                    cells.push(sampler.sample(x0 + x, y0 + y, z0 + z));
                }
            }
        }
        cells
    }

    /// Vanilla's surface height estimate at `(block_x, block_z)`. `cache` keeps the estimates
    /// between calls, keyed by biome-aligned column.
    #[must_use]
    pub fn sample_surface_height(
        &self,
        block_x: i32,
        block_z: i32,
        cache: &mut rustc_hash::FxHashMap<u64, i32>,
    ) -> i32 {
        use crate::generation::noise::router::surface_height_sampler::{
            SurfaceHeightEstimateSampler, SurfaceHeightSamplerBuilderOptions,
        };

        let shape = &self.settings.shape;
        let mut estimator = SurfaceHeightEstimateSampler::generate_with_cache(
            &self.base_router.surface_estimator,
            &SurfaceHeightSamplerBuilderOptions::new(
                i32::from(shape.min_y),
                i32::from(shape.max_y()),
                shape.vertical_cell_block_count() as usize,
            ),
            std::mem::take(cache),
        );
        let height = estimator.estimate_height(block_x, block_z);
        *cache = estimator.into_cache();
        height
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
        let mut configured_structure_sets = FxHashSet::default();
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
                if selected {
                    configured_structure_sets.insert(index);
                }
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
            configured_structure_sets,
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
        struct Plains;
        impl CustomChunkGenerator for Plains {
            fn dimension(&self) -> &Dimension {
                &Dimension::OVERWORLD
            }
            fn seed(&self) -> u64 {
                0
            }
            fn structure_biome(
                &self,
                _: i32,
                _: i32,
                _: i32,
            ) -> Result<Option<&'static Biome>, StructureQueryFailed> {
                Ok(Some(&Biome::PLAINS))
            }
        }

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
        let hybrid = WorldGenerator::Hybrid(Box::new(HybridChunkGenerator::new(
            Some(Arc::new(void_gen)),
            Some(Arc::new(Plains)),
            GeneratorPhases {
                biomes: PhaseMode::Custom,
                ..GeneratorPhases::default()
            },
        )));
        assert!(hybrid.can_locate_structure(village_idx, StructureKeys::VillagePlains));
        assert!(!hybrid.can_locate_structure(mineshaft_idx, StructureKeys::Mineshaft));
    }

    #[test]
    fn other_dimensions_do_not_calculate_overworld_strongholds() {
        for dimension in [Dimension::THE_NETHER, Dimension::THE_END] {
            let generator = VanillaGenerator::new(Seed(42), dimension);
            let world_gen = WorldGenerator::Noise(std::sync::Arc::new(generator));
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
    fn worldgen_snapshot_only_copies_edited_sections() {
        use crate::generation::proto_chunk::WorldgenPhaseSnapshot;
        let generator = WorldGenerator::Noise(Arc::new(VanillaGenerator::new(
            Seed(0),
            Dimension::OVERWORLD,
        )));
        let mut chunk = ProtoChunk::new(0, 0, &generator);
        let stone = pumpkin_data::Block::STONE.default_state;
        let air = pumpkin_data::Block::AIR.default_state;
        chunk.set_block_state(0, 80, 0, stone);
        let mut snapshot = WorldgenPhaseSnapshot::new(&chunk);
        snapshot.set_block_state(&mut chunk, 0, 80, 0, air);
        snapshot.set_block_state(&mut chunk, 1, 80, 0, stone);
        snapshot.set_block_state(&mut chunk, 0, 160, 0, stone);
        assert_eq!(snapshot.sections.iter().flatten().count(), 1);
        snapshot.restore(&mut chunk, None);
        assert_eq!(chunk.top_block_height_exclusive(0, 0), 81);
        let bottom = i32::from(chunk.bottom_y());
        assert_eq!(chunk.get_block_state_raw(0, 80 - bottom, 0), stone.id);
        assert_eq!(chunk.get_block_state_raw(1, 80 - bottom, 0), air.id);
        assert_eq!(chunk.get_block_state_raw(0, 160 - bottom, 0), air.id);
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

        for y in 0..=64 {
            chunk.set_block_state(4, y, 4, stone);
        }
        // A carver that edits the block map directly leaves the live heightmaps stale.
        let index = ProtoChunk::local_position_to_height_map_index(4, 4);
        chunk.flat_surface_height_map[index] = 80;
        chunk.flat_ocean_floor_height_map[index] = 80;
        assert_eq!(chunk.top_block_height_exclusive(4, 4), 81);

        custom.step_to_carvers(&mut chunk);

        assert_eq!(chunk.top_block_wg_height_exclusive(4, 4), 65);
        assert_eq!(chunk.ocean_floor_wg_height_exclusive(4, 4), 65);
    }

    #[test]
    fn hybrid_base_runs_first_and_overlays_follow_in_priority_order() {
        use std::sync::{Mutex, PoisonError};

        struct Recorder {
            id: &'static str,
            log: Arc<Mutex<Vec<(&'static str, bool)>>>,
        }

        impl CustomChunkGenerator for Recorder {
            fn dimension(&self) -> &Dimension {
                &Dimension::OVERWORLD
            }

            fn seed(&self) -> u64 {
                0
            }

            fn step_to_noise_with_vanilla(
                &self,
                chunk: &mut ProtoChunk,
                _vanilla: Option<&VanillaGenerator>,
                run_vanilla: Option<&dyn Fn(&mut ProtoChunk)>,
            ) -> bool {
                if let Some(run_vanilla) = run_vanilla {
                    run_vanilla(chunk);
                }
                self.log
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((self.id, run_vanilla.is_some()));
                true
            }
        }

        let log = Arc::new(Mutex::new(Vec::new()));
        let recorder = |id| {
            Arc::new(Recorder {
                id,
                log: log.clone(),
            })
        };
        let noise_only = OverlayPhases {
            noise: true,
            ..OverlayPhases::default()
        };

        let base = HybridChunkGenerator::new(
            Some(Arc::new(VanillaGenerator::new(
                Seed(0),
                Dimension::OVERWORLD,
            ))),
            Some(recorder("base")),
            GeneratorPhases {
                noise: PhaseMode::Custom,
                ..GeneratorPhases::default()
            },
        );
        let (hybrid, _) = base.with_overlay(10, None, recorder("p10_first"), noise_only);
        let (hybrid, _) = hybrid.with_overlay(-5, None, recorder("p-5"), noise_only);
        let (hybrid, _) = hybrid.with_overlay(10, None, recorder("p10_second"), noise_only);
        let (hybrid, _) =
            hybrid.with_overlay(0, None, recorder("features_only"), OverlayPhases::default());

        let world_gen = WorldGenerator::Hybrid(Box::new(hybrid));
        let mut chunk = ProtoChunk::new(0, 0, &world_gen);
        let WorldGenerator::Hybrid(hybrid) = &world_gen else {
            unreachable!()
        };

        let vanilla_calls = std::cell::Cell::new(0u32);
        hybrid.run_chunk_stage(
            &mut chunk,
            hybrid.phases.noise,
            |p| p.noise,
            |_, _| vanilla_calls.set(vanilla_calls.get() + 1),
            CustomChunkGenerator::step_to_noise_with_vanilla,
        );

        // Only the base gets `run_vanilla`; overlays run after it, ties in the order added.
        assert_eq!(
            *log.lock().unwrap_or_else(PoisonError::into_inner),
            vec![
                ("base", true),
                ("p-5", false),
                ("p10_first", false),
                ("p10_second", false),
            ]
        );
        assert_eq!(vanilla_calls.get(), 1);
    }

    #[test]
    fn overlays_on_a_vanilla_world_keep_every_phase_vanilla() {
        let vanilla = WorldGenerator::Noise(Arc::new(VanillaGenerator::new(
            Seed(0),
            Dimension::OVERWORLD,
        )));
        let Some(hybrid) = HybridChunkGenerator::from_world_generator(&vanilla) else {
            panic!("a noise world can take overlays");
        };

        assert_eq!(hybrid.phases, GeneratorPhases::default());
        let (WorldGenerator::Noise(original), Some(shared)) = (&vanilla, &hybrid.vanilla) else {
            unreachable!()
        };
        assert!(Arc::ptr_eq(original, shared));
    }

    #[test]
    fn stronghold_lookup_rejects_rings_in_worker_void_biomes() {
        struct Void;
        impl CustomChunkGenerator for Void {
            fn dimension(&self) -> &Dimension {
                &Dimension::OVERWORLD
            }
            fn seed(&self) -> u64 {
                0
            }
            fn structure_biome(
                &self,
                _: i32,
                _: i32,
                _: i32,
            ) -> Result<Option<&'static Biome>, StructureQueryFailed> {
                Ok(Some(&Biome::THE_VOID))
            }
        }
        let vanilla = Arc::new(VanillaGenerator::new(Seed(0), Dimension::OVERWORLD));
        assert!(
            !vanilla
                .global_structure_cache
                .get_stronghold_chunks()
                .is_empty()
        );
        let generator = WorldGenerator::Hybrid(Box::new(HybridChunkGenerator::new(
            Some(vanilla),
            Some(Arc::new(Void)),
            GeneratorPhases {
                biomes: PhaseMode::Custom,
                ..GeneratorPhases::default()
            },
        )));
        let result = structure_finder::find_nearest_structure(
            pumpkin_util::math::position::BlockPos::new(0, 64, 0),
            &[&StructureSet::STRONGHOLDS.placement],
            100,
            &generator,
        );
        assert!(matches!(
            result,
            structure_finder::StructureSearch::NotFound
        ));
    }

    #[test]
    fn worker_biomes_do_not_reuse_vanilla_structure_starts() {
        struct Biomes;

        impl CustomChunkGenerator for Biomes {
            fn dimension(&self) -> &Dimension {
                &Dimension::OVERWORLD
            }

            fn seed(&self) -> u64 {
                0
            }
        }

        let vanilla = Arc::new(VanillaGenerator::new(Seed(0), Dimension::OVERWORLD));
        let key = StructureKeys::AncientCity;
        // A vanilla pass rejected this start before the worker was installed.
        vanilla
            .global_structure_cache
            .structure_starts()
            .get_or_compute(key, 3, 4, || None);

        let phases = GeneratorPhases {
            biomes: PhaseMode::Custom,
            ..GeneratorPhases::default()
        };
        let hybrid =
            HybridChunkGenerator::new(Some(vanilla.clone()), Some(Arc::new(Biomes)), phases);
        let checks = std::sync::atomic::AtomicUsize::new(0);
        let check = || {
            checks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            None
        };
        hybrid
            .structure_starts(&vanilla)
            .get_or_compute(key, 3, 4, check);
        assert_eq!(checks.load(std::sync::atomic::Ordering::Relaxed), 1);

        // Structures are placed on the base's terrain and biomes, so overlays share its starts.
        let (with_overlay, _) =
            hybrid.with_overlay(0, None, Arc::new(Biomes), OverlayPhases::default());
        with_overlay
            .structure_starts(&vanilla)
            .get_or_compute(key, 3, 4, check);
        assert_eq!(checks.load(std::sync::atomic::Ordering::Relaxed), 1);
    }
}
